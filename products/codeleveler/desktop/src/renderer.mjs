import {
  connectionDetails, connectionProblem, connectionUsable, runtimeOf, startupRecoveryProblem,
  snapshotFailureRetryable, deliveryUncertainRetryable, confirmUncertainDelivery,
  envelopeHasReceiptScope,
} from './connection-state.mjs';
import { DesktopTerminals } from './terminal.mjs';
import { composeQuestion } from './mindspace/question.mjs';
import { createKnowledgeSpace } from './knowledge.mjs';
import { createBotTasks } from './bot-tasks.mjs';
import { botSidebar, sessionInSource } from './bot-sidebar.mjs';
import { botMessageText, botNotice, botSessionTitle, createBotsPage } from './bots.mjs';
import { buildSummary, summaryPresentation, summaryIndicator, SUMMARY_CHAT_MIN, SUMMARY_DOCK_WIDTH } from './summary.mjs';
import { BACKGROUND_FILTERS, selectBackgroundTasks } from './background-tab.mjs';
import { createSideChats, displaySideMessage } from './side-chat.mjs';

let startupRecovery = null;
import { classifyUserShell, parseUserShellInput } from './user-shell.mjs';
import { renderMarkdown } from './markdown.mjs';
import { cacheHitReading, contextComposition, formatTokenCount, streamedOutputRate, telemetryProjection } from './telemetry.mjs';
import {
  modelLabel, workspaceLabel, toolLabel, liveToolLabel, toolTarget, toolDisplayTarget, toolFailureReason, browserActivity, sourceErrorSummary, conversationMarkdown,
  relativeActivity, permissionLabel, recentWorkspaces, renameCommand, messageKind,
  splitPinnedTasks, togglePinnedIds,
  historyQuestions, planStepLabel, browserChrome, browserSurfaceBounds, workspaceTaskGroups,
  attachmentErrorPresentation, slashIntent, commandCandidates, slashMenuCandidates, orderCommandGroups, composerCommandSpan, composerEditMenu, productVersionLabel,
  contractToolStatus, displayPreview, commandProgressToolId,
  confirmedDiffOf, diffCounts, messageTime, conversationItems, childConversationState, executionStatusParts, confirmedChangeFiles, elapsedLabel,
  mergeExecutionViews, collaborationLabel, validCollaboration, collaborationCommand, collaborationConfirmed,
  conversationPlan, planConfirmationText, planApprovalKey,
  sideQuestionOwner, sideQuestionQuote, sideQuestionHistory,
  sideQuestionHistoryEntry, sideQuestionParentAction, sideQuestionMatches,
  sideQuestionChatTab, sideQuestionFindTab, sideQuestionPersistableTab,
} from './presentation.mjs';
import {goalContinuationStopLabel, goalStatus, goalTerminalFromEvent, recapDetail} from './presentation.mjs';
import {
  outputMayBeTruncated, canViewFullOutput, sanitizeOutputText, toolOutputUnavailableLabel,
  toolOutputReferenceLabel,
} from './presentation.mjs';
import {turnDelivery, receiptMarker} from './presentation.mjs';
import {
  projectSnapshot, embeddedHistory, applySessionMetadata, applyEvent, commandEnvelope, terminalEvents,
  approvalDecisions, clarificationAnswer, uploadDraft, applyUploadEvent, reconcileUploadReply,
  workspaceDraftText, attachmentSubmissionError, permissionCommand, permissionConfirmed,
  beginDiffQuery, expireDiffQuery, retainInterruptedThoughts, mergeRestoredConversation,
  reconcileBackgroundJobs, settledJobState, sessionModelState, sameModel,
} from './state.mjs';
import { brandLogo, fileIcon } from './icons.mjs';
import {
  runState, triggerLabel, filterLabel, formatDateTime,
  runUsage, attentionLabel, modeLabel, policyLabel, overlapLabel, misfireLabel,
  intentLabel, localInputValue, doctorCheckLabel, severityLabel,
  wakeupLine, scheduleBadges, scheduleSummary, scheduleListMeta, matchesScheduleFilter, automationRows,
  actionKindLabel, actionBody, boundedPreview,
  isNotify, isEmail, notificationPermissionLabel, notificationDeliveryLabel, notificationChannelLabel,
  notificationResultText,
} from './schedules.mjs';
import { projectTrajectory, searchTrajectory, buildTimeline, formatDuration, mergeTrajectoryEntries, settledTrajectoryActivity, trajectoryWindow } from './trajectory.mjs';
import {
  el, iconNode, iconButton, installTooltips, toast, openMenu, closeMenu, openPopover, closePopover, confirmDialog,
  copyText, trapTab,
} from './ui.mjs';
import { captureDraft, persistableDrafts, secretReferences } from './secret-review.mjs';
import { createMemoryActionTracker, MEMORY_ACTION_SETTLE_MS } from './memory-action.mjs';
import {
  setupGuidance, configurationUsable, providerCredentialText, connectionPresentation,
  providerFormError, providerContext, runtimeConfigState, listingModelSelection,
  modelRouteBadges, thinkingLevelLabel,
} from './provider-settings.mjs';
import {
  emptyMcpView, mcpStateView, mcpStateDetail, mcpTransportLabel, mcpAdmissionView,
  mcpCounts, mcpToolRequired, mcpToolSchemaText, mcpFailureCategory,
  specFromForm, formFromSpec, mcpIntentLabel, mcpAnswer, mcpRows, mcpResponseError,
  mcpListAnswerIsCurrent, mcpServerByName,
} from './mcp-settings.mjs';
import {
  skillStatusView, skillStatusDetail, skillScopeLabel, skillSourceLabel,
  skillSlashName, skillSlashState, skillCommandEntries, skillDeliveryNotice,
  skillListAnswer, skillDetailAnswer, skillSections, skillBundledFiles, skillFlags,
} from './skills-settings.mjs';
import {
  REVIEW_FOCUS_MAX_BYTES, reviewFocusBytes, reviewStatusView, reviewScopeText,
  reviewScopeDetail, reviewCardModel, reviewScopeOptions, recommendedScopeOption,
  reviewScopeFromSelection, reviewRequest, reviewEntryState, reviewReportView,
  reviewDimensionLabel, reviewCountsText,
} from './review.mjs';

const sideMode = window.parent !== window && location.search === '?side-chat=1';
let sideReady = !sideMode;
const api = sideMode ? window.parent.bindSideChat(window) : window.desktop;
const $ = id => document.getElementById(id);
// Remember the last chat for restoration in the main window only.
let publishedMindspaceSession = null;
function publishMindspaceSession() {
  const id = current?.session?.id;
  if (typeof id !== 'string' || !id || id === publishedMindspaceSession) return;
  publishedMindspaceSession = id;
  api.mindspaceSetSession?.(id).catch(() => { /* Main retains the previous remembered session */ });
}
const root = document.documentElement;
if (sideMode) document.documentElement.dataset.sideChat = 'true';
root.dataset.platform = api.platform === 'darwin' ? 'darwin' : api.platform === 'win32' ? 'win32' : 'linux';
const defaultFonts = {
  text: getComputedStyle(root).getPropertyValue('--font-text').trim(),
  code: getComputedStyle(root).getPropertyValue('--font-code').trim(),
  terminal: getComputedStyle(root).getPropertyValue('--terminal-font').trim(),
};

const LABELS = {
  idle: '就绪', running: '运行中', waiting_user: '等待你处理', answered: '已回答',
  completed: '已完成', failed: '失败', cancelled: '已取消', interrupted: '已中断',
  blocked: '受阻', incomplete: '未完成', unknown: '未知',
};
const TAB_ICON = {
  start: 'compass', 'new-tab': 'compose', files: 'folder', preview: 'file', terminal: 'terminal',
  browser: 'globe', changes: 'diff', plan: 'list', subagent: 'bot', 'bot-tasks': 'list',
  background: 'clock', review: 'review', 'tool-output': 'terminal', 'side-question': 'chat',
};
const PERMISSION_MODES = [
  ['full_access', '完全访问'],
  ['assisted', '替我审批'],
  ['request_approval', '请求批准'],
];

let tasks = [];
let tasksLoading = true;
let taskIndexRequest = 0;
let openingTask = null;
let sourceErrors = [];
let current = null;
let currentSource = null;
let currentExecutionKind = null;
let selection = null;
let history = [];
// False while an opened session's durable history query is in flight; until
// it answers, the snapshot's raw context rows are not a transcript projection.
let historyLoaded = true;
// Display continuity for still-running sessions after an in-app switch. Only
// deltas this window already received are kept; durable history remains the
// authority and replaces them once a session settles.
const suspendedSessions = new Map();
function suspendRunningState(state) {
  if (!state?.session?.id || state.historyPending) return;
  if (!['running', 'waiting_user'].includes(state.status)) return;
  suspendedSessions.set(state.session.id, state);
  while (suspendedSessions.size > 4) suspendedSessions.delete(suspendedSessions.keys().next().value);
}
let loading = false;
let busy = 0;
let opening = 0;
let uncertain = null;
let deliveryConfirming = null;
// Connection is transport truth from Main, never inferred from task status.
let connectionState = { state: 'connecting' };
// Highest durable sequence already applied. A reconnect snapshot is a
// request/response that can be older than events already streamed to this
// page; an older snapshot must never replace newer state.
let lastEventSeq = -1;
// True while the view is known to be stale and a snapshot reconciliation is
// in flight (transport lag, stream resync timeout, or a failed read-only
// refresh). The status line never presents stale Running as current state.
let stateSyncing = false;
let snapshotRetryTimer = null;
let snapshotRetryDelay = 1000;
let pendingCreation = null;
let runStartedAt = null;
let runClockTimer = null;
let paintPending = false;
let attachmentEarly = null;
let uploadingKey = null;
let titleEditing = false;
let lastEscapeAt = 0;
let titleComposing = false;
let findMatches = [];
let findSelected = 0;
let sidebarQuery = '';
let contentSearch = { query: '', status: 'idle', results: [], scanned: 0, total: 0 };
let contentSearchSeq = 0;
let contentSearchTimer = null;
const chosenWorkspaces = new Map();
function workspaceKey(path) {
  if (typeof path !== 'string') return path;
  return path.replace(/^\/(tmp|var|etc)\//, '/private/$1/');
}
/** Locally dismissed Plan proposals (session + plan identity); a new plan
 * declaration or a new app launch asks the user again. */
const dismissedPlanApprovals = new Set();
let entryPage = null;
let settingsSection = 'general';
let presetPane = 'agent';
let fontSettingsOpen = false;
// Provider configuration is host truth read through the desktop bridge. The
// renderer never keeps a key: it sends one once and stores only this projection.
let providerState = { status: 'idle', data: null, error: null, context: null, request: 0 };
let providerTest = null;
const expandedProviders = new Set();
// Provider buttons have their own busy state. The global `loading` flag is
// true only while an action runs, but a page rendered during that action keeps
// the disabled attribute forever (nothing re-renders it afterwards).
let providerBusy = null;
let providerSetupSignature = '';
let providerModelDiscovery = null;
// Search settings are global user config, not session state. The form keeps
// only what the person typed (never a stored key) and is re-seeded from the
// host's display-safe projection.
let searchState = { status: 'idle', data: null, error: null, request: 0 };
let searchForm = null;
let searchSaving = false;
let searchSaveNote = null;
// Live global options shown alongside Agent definitions. Saved with the same
// config transaction as search; nothing here is a per-session preference.
let agentOptionsState = { status: 'idle', data: null, error: null, request: 0 };
let agentOptionsForm = null;
let agentOptionsSaving = false;
let agentOptionsNote = null;
// Global Thinking default and the Agent browser product. Both are host config
// facts read through the bridge; the forms hold the person's draft, never a
// second copy of what the file currently says.
let thinkingSettingsState = { status: 'idle', data: null, error: null, request: 0 };
let thinkingDraft = null;
let thinkingSaving = false;
let thinkingNote = null;
let browserSettingsState = { status: 'idle', data: null, error: null, request: 0 };
let botReturn = null;
let pendingReturnScroll = null;
let botLanguage;
const botLocale = () => botLanguage || browserSettingsState?.data?.language || 'zh';
const botText = (zh, en) => botLocale() === 'en' ? en : zh;
const botWorkspace = () => current?.session.repository || selection?.path || '';
const botTasks = createBotTasks({
  api, locale: botLocale, openSession: openBotSession, session: () => current?.session.id,
  workspace: sessionFileRoot, openTab: openRightbarTab, preview: openPreviewForPath,
  persist: persistRightbar, close: closeRightbar,
});
function appendBotDraft(text) {
  const input = $('message');
  input.value = [input.value, text].filter(Boolean).join('\n');
  syncComposerDraft();
  input.focus();
}
async function switchBotProject(path) {
  // Connecting the target Runtime is the job of `connectBotProject`: a fresh
  // Desktop with only a sidebar project (no session yet) has no ready Runtime
  // to switch away from, and opening a Bot must still connect its placement.
  const target = path || null;
  // Reconnecting the same live Host detaches its current session and
  // attachment scope. Only reuse it when both the source and target agree.
  if (current && currentSource && currentSource === botNav.source()
      && (current.session.repository || null) === target) return currentSource;
  let folder = null;
  if (target) {
    folder = chosenWorkspaces.get(workspaceKey(target)) || (selection?.path === target && selection);
    if (!folder && tasks.some(t => t.primary_workspace === target)) {
      try { folder = await api.chooseRecentWorkspace(target); } catch { /* default project may have no recent task yet */ }
    }
  }
  // projectless (null) attaches the no-project Runtime; a project path is
  // validated by Main and attaches that project's Runtime. No ordinary
  // session is created and the current draft is stashed before the switch.
  const connection = await api.connectBotProject(target ? (folder ? folder.id : { workspace: target }) : null);
  if (current) {
    stashDraft();
    current = null;
    history = [];
    $('message').value = drafts.get('new-session') ?? '';
    $('conversation').replaceChildren();
  }
  currentSource = connection.source_id;
  selection = folder;
  botNav.noteRuntimeSwitch(target, connection.source_id);
  render();
  return connection.source_id;
}
const botNav = botSidebar({
  syncTasks: scope => botTasks.sync(scope),
  headerChanged() {
    renderHeader();
    // Group membership may arrive after the chat snapshot. Its execution
    // scope picker must follow that binding into the shared composer.
    if (current) renderComposerMeta();
  },
  switchProject: switchBotProject, appendDraft: appendBotDraft, workspace: botWorkspace,
  api, locale: () => botLanguage || browserSettingsState?.data?.language || 'zh',
  session: () => current?.session.id, openSession: openBotSession,
  sessionScope: () => ({
    project: current?.session.repository,
    managed: !!current?.session.execution_workspace || currentExecutionKind === 'managed',
  }),
  openingSession: () => !!openingTask,
  busy: () => !!openingTask || composerSubmitting || uploadPending(),
  manage(route) {
    if (route.modal?.type === 'new-bot' && route.modal.workspace === undefined) route.modal.workspace = route.transfer?.workspace || '';
    if (entryPage === 'bots') closePage();
    openPage('bots', route);
  },
  directoryChanged: renderSidebar,
  onDirectory: () => { if (entryPage === 'automation') void readBotRules(); },
  consumeMention() {
    if ($('message').value === '@') {
      $('message').value = '';
      syncComposerDraft();
    }
  },
  repaint() { renderHeader(); renderConversation(); },
});
const botsPage = createBotsPage({
  sharedSubscription: true, entryName: botNav.entryName,
  isGroupSession: botNav.isGroupSession,
  groupName: botNav.groupName,
  group: id => botNav.entries().find(entry => entry.id === id && entry.members) || null,
  async archiveSession(id, archived, requestedSource) {
    const source = requestedSource || botNav.source() || currentSource;
    const index = await api.listTasks({ include_archived: true });
    const task = sessionInSource(index.tasks, id, source);
    if (!task) throw new Error(botText('会话已不可用', 'Session no longer available'));
    if (archived) await unarchiveTask(task);
    else await archiveTask(task);
    await botNav.refresh();
  },
  onLanguage(value) { botLanguage = value; botNav.draw(); },
  api, locale: () => browserSettingsState?.data?.language || 'zh',
  workspace: () => current?.session.repository || selection?.path,
  source: () => currentSource || botNav.source(),
  session: () => current?.session,
  folder: path => chosenWorkspaces.get(workspaceKey(path)),
  async chooseFolder() {
    const folder = await api.chooseFolder();
    if (folder) chosenWorkspaces.set(workspaceKey(folder.path), folder);
    return folder;
  },
  openCreated: (bot, route) => botNav.openCreated(bot, route),
  recordBotContext: (...args) => botNav.recordBotContext(...args),
  pickRecentProject(anchor, onPick) {
    const spaces = recentWorkspaces(tasks).filter(space => !workspacePreference(space.path)?.removed).slice(0, 12);
    const items = spaces.map(space => ({
      label: workspaceDisplayName(space.path), icon: 'folder',
      onSelect: async () => {
        try {
          const folder = chosenWorkspaces.get(workspaceKey(space.path)) || await api.chooseRecentWorkspace(space.path);
          if (folder) onPick(folder);
        } catch (error) { toast(error.message, { tone: 'error', holdMs: 4000 }); }
      },
    }));
    if (!items.length) items.push({ label: botText('暂无最近项目', 'No recent projects'), disabled: true });
    items.push({ divider: true }, {
      label: botText('选择本地文件夹…', 'Choose a local folder…'), icon: 'folderPlus',
      onSelect: async () => { const folder = await api.chooseFolder(); if (folder) onPick(folder); },
    });
    openMenu({ anchor, items, width: 280 });
  },
  async routeTarget(workspace, kind) {
    const target = kind === 'projectless' || kind === 'managed' ? null : (workspace || null);
    const source = await switchBotProject(target);
    await botNav.refresh();
    return source;
  },
  pickModel(anchor, models, selected, onSelect, defaultLabel) {
    const items = [{ label: defaultLabel, checked: !selected, onSelect: () => onSelect(null) },
      ...modelChoices(models, selected, onSelect)];
    openMenu({ anchor, items, width: 280, side: 'top' });
  },
  pickPermission(anchor, selected, onSelect, label) {
    openMenu({ anchor, items: permissionChoices(selected, onSelect, label), width: 300, side: 'top' });
  },
  openSession: openBotSession,
  close() {
    if (botsPage.isManagerOpen()) { botsPage.close(); return; }
    closePage();
  },
});
let browserDraft = null;
let browserSaving = false;
let browserNote = null;
let browserTestStates = new Map();
let browserTestSeq = 0;
let browserCustomBusy = false;
let browserProfilesState = { status: 'idle', data: null, error: null, request: 0 };
let browserProfileBusy = false;
let browserProfileNote = null;
let browserProfileEditor = null;
let browserProfileConfirm = null;
let browserProfilesFingerprint = '';
// Skills projection: the runtime registry is the only row source. The same
// answer feeds the settings page and the composer's slash catalog, so a Skill
// offered in `/` and one listed in settings cannot disagree.
let skillRead = null;
// Home composer catalog. A session reads the runtime; the home screen has no
// session yet, so it reads the same registry through the host CLI.
let homeSkills = { key: '', status: 'idle', skills: [], at: 0 };
let skillDetail = null;
let scheduleBoard = emptyScheduleView();
const schedulePending = new Map();
let scheduleMutation = null;
let scheduleBulkOutstanding = 0;
let scheduleRefreshQueued = false;
let schedulePollTimer = null;
// MCP management projection. The runtime's answer is the only row source; a
// configured server is never promoted to "connected" here.
let mcpBoard = emptyMcpView();
const mcpPending = new Map();
let mcpMutation = null;
let mcpPollTimer = null;
// The last list answer's row projection. A poll that changed nothing must not
// rebuild the page and steal focus from the row the reader is using.
let mcpRowsSignature = null;
// Cross-session memory projection. Every row, counter, preview and outcome is
// the runtime's own answer (`QueryMemory` / `ReadMemoryFile` /
// `MemoryActionFinished`); the dialog never opens the store or invents a state.
// `action` is the one management request this client is waiting on.
function emptyMemoryView() {
  return {
    dialog: null, status: null, loading: false, error: null,
    selected: null, preview: null, previewLoading: false, previewError: null,
    notice: null,
    statusQuery: null, statusTimer: null, previewQuery: null, pollTimer: null,
    paintSignature: null,
  };
}
let memoryView = emptyMemoryView();
// The one management request this client is waiting on. It lives outside the
// dialog so closing the page does not forget an outcome the runtime still owes.
// The single pending memory action. The tracker owns the decision (including
// the 35-minute unknown-result bound); the timer only schedules the report.
const memoryActions = createMemoryActionTracker();
let memoryActionTimer = null;
let wideSidebarCollapsed = false;
let activeView = 'chat';

const knowledge = createKnowledgeSpace({
  deliver: command => deliver(command),
  sessionId: () => current?.session?.id ?? null,
  busy: () => (current ? ['running', 'waiting_user'].includes(current.status) : false) || composerSubmitting || pendingSubmit,
  openPage: kind => openPage(kind),
});
let liveTrajectory = [];
let liveTurnStartAt = null;
let liveTurnClosed = false;
let trajectoryQuery = '';
let trajectoryActualDuration = false;
let trajectoryCollapseTurns = false;
let trajectoryCollapseCalls = false;
let trajectorySelectedId = null;
let trajectoryDetailTab = 'overview';
let trajectoryDetailWidth = 380;
let trajectoryPinned = true;
let trajectoryNodeLimit = 50;
let trajectoryRange = null;
let trajectoryRangeDrag = null;
let trajectoryPanDrag = null;
let trajectoryPanMoved = false;
let trajectoryViewport = null;
let openInAppState = { apps: null, loading: false, error: null, preferred: null };

const drafts = new Map();
// A draft may be written to local storage only when the host scan reported
// the exact same text without a credential candidate. The raw composer text
// stays in memory; losing an unsubmitted draft is recoverable, writing a
// plaintext credential to disk is not.
const cleanDrafts = new Map();
const legacyDrafts = new Map();
const DRAFTS_KEY = 'codeleveler.drafts.v1';
// The side-chat iframe shares localStorage with the main window. Its drafts
// stay under a key scoped to the bootstrapped source and session, and stay
// disabled until bootstrap so the main draft key is never read or rewritten.
let draftsKey = sideMode ? null : DRAFTS_KEY;
function sideDraftsKey(sourceId, sessionId) {
  return `codeleveler.drafts.side.v1:${encodeURIComponent(sourceId)}:${encodeURIComponent(sessionId)}`;
}
let draftScan = { key: null, text: '', status: 'idle', findings: [], useTargets: [], useFields: [], error: null };
let draftScanTimer = null;
let draftScanSeq = 0;
const pendingSecretPaste = new Map();
const requestedRevokes = new Set();
function loadDrafts() {
  if (!draftsKey) return;
  try {
    const stored = JSON.parse(localStorage.getItem(draftsKey) || '{}');
    // Old values were written by a version that did not scan. Remove them
    // from disk immediately; each one is rescanned and only a clean draft is
    // written back below.
    localStorage.removeItem(draftsKey);
    for (const [key, value] of Object.entries(stored)) {
      if (typeof value !== 'string' || !value) continue;
      const text = value.slice(0, 200000);
      drafts.set(key, text);
      legacyDrafts.set(key, text);
    }
  } catch { /* unreadable storage gives an empty draft set */ }
}
function saveDrafts() {
  if (!draftsKey) return;
  if (sideMode && !sideReady) return;
  try {
    localStorage.setItem(draftsKey, JSON.stringify(persistableDrafts(drafts, cleanDrafts)));
  } catch { /* a full store must not break typing */ }
}
function queueDraftScan(key, text) {
  clearTimeout(draftScanTimer);
  if (!text || !text.trim()) {
    draftScan = { key, text: '', status: 'clean', findings: [], useTargets: [], useFields: [], error: null };
    cleanDrafts.set(key, '');
    saveDrafts();
    return;
  }
  draftScan = { key, text, status: 'pending', findings: [], useTargets: [], useFields: [], error: null };
  draftScanTimer = setTimeout(() => { void runDraftScan(key, text); }, 250);
}
async function runDraftScan(key, text) {
  const seq = ++draftScanSeq;
  let result;
  try {
    result = await api.scanSecrets(text);
  } catch (error) {
    if (seq === draftScanSeq) {
      draftScan = { key, text, status: 'error', findings: [], useTargets: [], useFields: [], error: error?.message ?? '凭据扫描失败' };
      cleanDrafts.delete(key);
      saveDrafts();
    }
    return draftScan;
  }
  if (seq !== draftScanSeq) return draftScan;
  const findings = Array.isArray(result?.findings) ? result.findings : [];
  draftScan = {
    key, text,
    status: findings.length ? 'findings' : 'clean',
    findings,
    useTargets: Array.isArray(result?.use_targets) ? result.use_targets : [],
    useFields: Array.isArray(result?.use_fields) ? result.use_fields : [],
    error: null,
  };
  if (findings.length) cleanDrafts.delete(key); else cleanDrafts.set(key, text);
  saveDrafts();
  return draftScan;
}
async function scanForSubmit(text) {
  const key = draftKey();
  if (draftScan.key === key && draftScan.text === text && ['clean', 'findings', 'error'].includes(draftScan.status)) return draftScan;
  return runDraftScan(key, text);
}
async function migrateLegacyDrafts() {
  if (!legacyDrafts.size) return;
  let removed = 0;
  for (const [key, text] of legacyDrafts) {
    let scan = null;
    try { scan = await api.scanSecrets(text); } catch { scan = null; }
    if (scan && !(scan.findings ?? []).length) {
      if (drafts.get(key) === text) cleanDrafts.set(key, text);
    } else if (scan) {
      // Removing it from the map (not just from storage) follows the TUI
      // rule: reopening must not revive an unsafe draft.
      if (drafts.get(key) === text) drafts.delete(key);
      removed += 1;
    }
  }
  legacyDrafts.clear();
  saveDrafts();
  if (removed) toast(`已从本地草稿中移除 ${removed} 条疑似包含凭据的内容`, { tone: 'warning', holdMs: 5000 });
}
function clearDraft() { drafts.delete(draftKey()); cleanDrafts.delete(draftKey()); draftScan = { key: null, text: '', status: 'idle', findings: [], useTargets: [], useFields: [], error: null }; saveDrafts(); }
loadDrafts();
let queuedMessages = [];
// Chosen before a session exists. It becomes a session fact only through the
// create command; opening or browsing the picker never creates one.
let pendingModel = null;
// The committed model a live turn has not adopted yet, bound to the session
// that committed it: a later snapshot from another session can never settle
// this wait. A snapshot whose EXECUTING model reaches it (while still running)
// is the runtime's own proof the switch crossed a request boundary.
let awaitingSwitch = null;
// The collaboration axis for the NEXT session, before one exists. The current
// session's axis is always read from the Runtime snapshot; this is only the
// pre-session choice. Switching an existing session is never optimistic: the
// Runtime's own snapshot confirms it.
let pendingCollaboration = 'chat';
// One axis switch in flight: {sessionId, target}. Presentation only.
let collaborationSwitch = null;
// Per-turn attempts to read the owed-goal projection. The snapshot is the only
// source of the Goal identity; the goal record can land after the submit
// acknowledgement, so the first tool is the first reliable point to re-read
// it. A probe that arrives too early is bounded and retried on a later tool of
// the same turn, never on a timer.
const goalStatusProbes = new Map();
// Session id -> the runtime's structured "automatic continuation stopped"
// fact. Transient chrome keyed by the session it belongs to: it must survive a
// snapshot refresh but never a new user instruction or a real terminal.
const goalStops = new Map();
let displayedGoalTerminal = null;
const GOAL_STATUS_PROBE_LIMIT = 3;
// A submit that the Runtime acknowledged but whose first status event has not
// reached the page yet is still work that a quit would interrupt.
let pendingSubmit = false;
let composerSubmitting = false;
// Transient retry status: the runtime marks these as ephemeral, so they sit in
// the running row rather than creating a transcript item.
let modelRetry = null;
const attachmentDrafts = new Map();
/** Pictures staged for a clarification ANSWER, keyed by request id. They are
 *  not the composer draft: an answer that settles must carry its own. */
const clarificationAttachments = new Map();
/** Typed answers survive a re-render (an upload, a runtime event). */
const clarificationDrafts = new Map();
/** A collapsed question card keeps its draft and never skips the question. */
const clarificationCollapsed = new Set();

function clarificationItems(requestId) {
  return clarificationAttachments.get(requestId) ?? [];
}

function setClarificationItems(requestId, items) {
  if (items.length) clarificationAttachments.set(requestId, items);
  else clarificationAttachments.delete(requestId);
}

async function addClarificationImage(requestId, pasted = null) {
  if (!current || !requestId) return;
  const sessionId = current.session.id;
  const key = crypto.randomUUID();
  const item = { key, status: 'uploading' };
  setClarificationItems(requestId, [...clarificationItems(requestId), item]);
  renderInteractions();
  try {
    const result = pasted
      ? await api.pasteAttachment({ sessionId, name: pasted.name, data_base64: pasted.data_base64 })
      : await api.chooseAttachment(sessionId);
    const items = clarificationItems(requestId).filter(entry => entry.key !== key);
    if (result.status === 'cancelled') {
      setClarificationItems(requestId, items);
    } else if (result.attachment?.kind === 'image') {
      // The IPC main process validated and registered this ref; the renderer
      // only confirms the kind it is about to show.
      setClarificationItems(requestId, [...items, { key, status: 'ready', attachment: result.attachment }]);
    } else {
      setClarificationItems(requestId, [...items, { key, status: 'failed', error: { message: result.error?.message || '图片上传失败' } }]);
    }
  } catch (error) {
    const items = clarificationItems(requestId).filter(entry => entry.key !== key);
    setClarificationItems(requestId, [...items, { key, status: 'failed', error: { message: error.message } }]);
  }
  renderInteractions();
}

function removeClarificationImage(requestId, key) {
  setClarificationItems(requestId, clarificationItems(requestId).filter(entry => entry.key !== key));
  renderInteractions();
}
const renderedSources = new WeakMap();
const openExecution = new Set();
const openTools = new Set();
const executionState = new WeakMap();

/* ------------------------------------------------------------ preferences */

const SETTINGS_KEY = 'codeleveler.settings.v1';
const settings = loadSettings();
const foldedGroups = new Set(Array.isArray(settings.foldedGroups) ? settings.foldedGroups : []);

function loadSettings() {
  const defaults = {
    theme: 'system', fontSize: 14, codeFontSize: 11, terminalFontSize: 13,
    textFontFamily: '', codeFontFamily: '', terminalFontFamily: '',
    linkOpen: 'side', busySend: 'queue', performance: 'detailed', codingView: true,
    defaultPermission: 'assisted', archivedFilter: 'default', groupMode: 'workspace',
    sortMode: 'updated', manualOrder: { sessions: [], groups: [] },
    pinnedSessions: [], workspacePreferences: {},
    sidebarWorkspaces: [{ id: 'default', name: '默认分区' }],
  };
  try {
    const stored = JSON.parse(localStorage.getItem(SETTINGS_KEY) || '{}');
    const merged = { ...defaults, ...(stored && typeof stored === 'object' ? stored : {}) };
    if (merged.performance === 'off') merged.performance = 'compact';
    if (!['compact', 'detailed'].includes(merged.performance)) merged.performance = 'detailed';
    if (!['queue', 'steer'].includes(merged.busySend)) merged.busySend = 'queue';
    if (!Array.isArray(merged.pinnedSessions)) merged.pinnedSessions = [];
    if (!merged.workspacePreferences || typeof merged.workspacePreferences !== 'object' || Array.isArray(merged.workspacePreferences)) {
      merged.workspacePreferences = {};
    }
    if (!Array.isArray(merged.sidebarWorkspaces) || !merged.sidebarWorkspaces.some(item => item?.id === 'default')
      || !merged.sidebarWorkspaces.every(item => typeof item?.id === 'string' && item.id && typeof item.name === 'string' && item.name)
      || new Set(merged.sidebarWorkspaces.map(item => item.id)).size !== merged.sidebarWorkspaces.length) {
      merged.sidebarWorkspaces = defaults.sidebarWorkspaces;
    }
    const home = merged.sidebarWorkspaces.find(item => item.id === 'default');
    const defaultName = defaults.sidebarWorkspaces[0].name;
    if (home.name === '默认工作区' && !merged.sidebarWorkspaces.some(item => item.name === defaultName)) {
      home.name = defaultName;
    }
    merged.fontSize = Math.max(10, Math.min(22, Number(merged.fontSize) || 14));
    merged.codeFontSize = Math.max(10, Math.min(16, Number(merged.codeFontSize) || 11));
    merged.terminalFontSize = Math.max(10, Math.min(20, Number(merged.terminalFontSize) || 13));
    return merged;
  } catch { return defaults; }
}
function saveSettings() {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify({ ...settings, foldedGroups: [...foldedGroups] })); }
  catch { toast('无法保存桌面偏好，修改仅在本次运行中生效', { tone: 'warning' }); }
}
const OPEN_APP_KEY = 'codeleveler.open-in-app.v1';
function savedOpenApp() {
  try { return localStorage.getItem(OPEN_APP_KEY) || null; } catch { return null; }
}
function rememberOpenApp(appId) {
  try { localStorage.setItem(OPEN_APP_KEY, appId); } catch { /* optional */ }
}
function resolvedTheme() {
  return settings.theme === 'system'
    ? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')
    : settings.theme;
}
function applyTheme() { root.dataset.theme = resolvedTheme(); }
window.addEventListener('storage', event => {
  if (event.key !== SETTINGS_KEY) return;
  try {
    const stored = JSON.parse(event.newValue || '{}');
    if (['light', 'dark', 'system'].includes(stored?.theme)) { settings.theme = stored.theme; applyTheme(); }
  } catch { /* ignore a malformed external preference write */ }
});
function applyContentFont() {
  const size = Number(settings.fontSize) || 14;
  root.style.setProperty('--content-font-size', `${size}px`);
  root.style.setProperty('--content-font-delta', `${size - 14}px`);
  root.style.setProperty('--code-font-size', `${Number(settings.codeFontSize) || 11}px`);
  root.style.setProperty('--terminal-font-size', `${Number(settings.terminalFontSize) || 13}px`);
  const family = (value, fallback) => value?.trim() ? `${value.trim()}, ${fallback}` : fallback;
  root.style.setProperty('--font-text', family(settings.textFontFamily, defaultFonts.text));
  root.style.setProperty('--font-code', family(settings.codeFontFamily, defaultFonts.code));
  root.style.setProperty('--terminal-font', family(settings.terminalFontFamily, defaultFonts.terminal));
}
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
  if (settings.theme === 'system') applyTheme();
});

/* --------------------------------------------------------------- app state */

function isHome() {
  if (sideMode && current) return false;
  return !current || (!botNav.active() && !botNav.owner() && botReturn?.sessionId !== current.session.id && !current.messages.length && !current.tools.length
    && !current.approvals.length && !current.clarifications.length && !current.plan?.steps.length);
}
function hasWorkspace() {
  return typeof current?.session.repository === 'string' && current.session.repository !== '';
}
function sessionFileRoot(session = current?.session) {
  return session?.execution_workspace ?? session?.repository ?? '';
}
function attachments() {
  if (agentDrilldown) return [];
  return attachmentDrafts.get(draftKey()) ?? [];
}
// A draft belongs to one stored session identity: the source store that owns
// the session plus its SessionId. Two Hosts that happen to reuse a SessionId
// (copied fixtures, restored backups) can never share a composer draft or its
// pending attachments.
function draftKeyFor(source, sessionId) {
  return sessionId ? `${source || ''}:${sessionId}` : 'new-session';
}
function draftKey() { return current ? draftKeyFor(currentSource, current.session.id) : 'new-session'; }
// Legacy drafts were keyed by the bare SessionId. Move one into the scoped key
// the first time that exact session is opened; a draft written under another
// source's scoped key is never consulted.
function sessionDraft(key, sessionId) {
  if (drafts.has(key)) return drafts.get(key);
  if (sessionId && drafts.has(sessionId)) {
    const legacy = drafts.get(sessionId);
    drafts.delete(sessionId);
    cleanDrafts.delete(sessionId);
    drafts.set(key, legacy);
    saveDrafts();
    return legacy;
  }
  return undefined;
}
function uploadPending() {
  return attachments().some(item => ['uploading', 'queued', 'unknown'].includes(item.status));
}
function stashDraft() { if (sideMode && !sideReady) return; const key = draftKey(); const value = $('message').value; drafts.set(key, value); saveDrafts(); queueDraftScan(key, value); }

function resetSyncState() {
  if (snapshotRetryTimer) { clearTimeout(snapshotRetryTimer); snapshotRetryTimer = null; }
  stateSyncing = false;
}
function setStateSyncing(on) {
  if (stateSyncing === on) return;
  stateSyncing = on;
  if (on) snapshotRetryDelay = 1000;
  controls();
  if (current) renderHeader();
  scheduleConversation();
}
function isSnapshotRetryableError(error) {
  return snapshotFailureRetryable(error?.message ?? error);
}
function scheduleSnapshotRetry(sessionId) {
  setStateSyncing(true);
  if (snapshotRetryTimer) return;
  const attempt = async () => {
    snapshotRetryTimer = null;
    if (!current || current.session.id !== sessionId) return;
    try {
      const historyLoaded = await refreshSnapshot();
      if (openingTask || current?.session?.id !== sessionId) return;
      refreshRunTelemetry();
      if (!historyLoaded) await loadHistory();
      await refreshTasks();
      setStateSyncing(false);
    } catch (error) {
      if (isSnapshotRetryableError(error)) {
        snapshotRetryTimer = setTimeout(attempt, snapshotRetryDelay);
        snapshotRetryDelay = Math.min(snapshotRetryDelay * 2, 5000);
      } else {
        setStateSyncing(false);
        showError(error.message);
      }
    }
  };
  snapshotRetryTimer = setTimeout(attempt, snapshotRetryDelay);
}

function controls() {
  const sideGated = sideMode && !sideReady;
  const seat = $('composer-seat');
  if (seat && sideMode) {
    seat.hidden = sideGated;
    seat.inert = sideGated;
  }
  const uploads = uploadPending();
  const drilldown = !!agentDrilldown;
  const drilldownWritable = drilldown
    && !agentDrilldown.historyReadOnly
    && agentDrilldown.historyLoaded
    && !!drilldownChild();
  const childRunning = drilldown && childFollowupRunning(agentDrilldown.parentSessionId, agentDrilldown.childId);
  const hasContent = $('message').value.trim() !== '' || attachments().some(item => item.status === 'ready');
  const running = ['running', 'waiting_user'].includes(current?.status);
  const offline = !connectionUsable(connectionState);
  const frozen = sideGated || loading || !!uncertain || uploads || offline || stateSyncing || (drilldown && !drilldownWritable);
  $('message').disabled = sideGated || (drilldown && !drilldownWritable);
  $('message').placeholder = drilldown
    ? (drilldownWritable ? '描述任务，/ 调用指令' : '此子 Agent 只读或历史暂不可用')
    : '描述任务，/ 调用指令';
  $('send').disabled = sideGated || composerSubmitting || frozen || !hasContent || childRunning;
  const sendStatus = $('composer-send-status');
  const sendStatusText = drilldown
    ? (drilldownWritable ? '' : '只读下钻')
    : composerSubmitting ? '正在发送…' : '';
  if (sendStatus.textContent !== sendStatusText) sendStatus.textContent = sendStatusText;
  $('attachment-add').disabled = sideGated || frozen || drilldown;
  $('model-picker').disabled = frozen;
  const modePicker = $('mode-picker');
  modePicker.disabled = frozen;
  if (frozen) modePicker.removeAttribute('aria-haspopup');
  else modePicker.setAttribute('aria-haspopup', 'menu');
  $('permission-picker').disabled = frozen;
  paintReviewEntry();
  $('workspace-picker').disabled = frozen;
  $('new-session').disabled = loading || uploads || offline;
  $('leading-new').disabled = $('new-session').disabled;
  $('stop').hidden = drilldown ? !childRunning : (!running || stateSyncing);
  $('stop').disabled = loading;
  $('send').hidden = drilldown ? (!drilldownWritable || childRunning) : ((running && !hasContent) || stateSyncing);
  for (const button of document.querySelectorAll('#workspace-list .session-row, #workspace-list .group-new, .pane-tab, .add-tab, .add-tab-menu')) {
    button.disabled = loading || !!uncertain || uploads;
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
      button.disabled = loading || !!uncertain || blocked;
      continue;
    }
    button.disabled = loading || !!uncertain;
  }
  $('conversation-status').textContent = openingTask || (loading && !composerSubmitting) ? '连接 Runtime…'
    : current ? (stateSyncing ? '正在同步状态…'
      : current.approvals.length || current.clarifications.length || (current.definitionTrust?.length ?? 0)
        ? '等待你处理' : current.activity || LABELS[current.status] || current.status) : '';
  refreshCommandMenu();
}

// One visible state, sourced from both layers the bridge reports: the child
// process channel (`state`) and what the runtime itself proved (`runtime`).
// A live child is never rendered as a usable runtime on its own.
function applyConnection(frame) {
  const wasUsable = connectionUsable(connectionState);
  const previousRuntime = runtimeOf(connectionState);
  const runtime = frame.runtime === undefined
    ? previousRuntime
    : frame.runtime.state && frame.runtime.state !== previousRuntime.state
      ? { ...frame.runtime }
      : { ...previousRuntime, ...frame.runtime };
  if (connectionState.state !== frame.state) settingsRuntimeProbe = null;
  connectionState = { ...connectionState, ...frame, runtime };
  const usable = connectionUsable(connectionState);
  paintSettingsRuntime();
  // An MCP request that was in flight when the stream dropped has an unknown
  // outcome. Release its latch and say so; reconnecting reads the authority.
  if (!usable && wasUsable) {
    mcpTransportLost();
    // A memory request in flight when the stream dropped has an unknown
    // outcome; releasing its latch says so instead of leaving a false "pending".
    const lostMemoryLabel = memoryActions.drop();
    if (lostMemoryLabel) {
      clearTimeout(memoryActionTimer);
      memoryActionTimer = null;
      toast(`连接中断：${lostMemoryLabel}的结果未知；重新连接后请刷新记忆状态。`, { tone: 'warning', holdMs: 6000 });
      if (memoryView.dialog) { memoryView.error = '连接中断；上个记忆操作结果未知。'; paintMemoryDialog(); }
    }
    if (skillRead?.status === 'pending') {
      skillRead = { ...skillRead, status: 'unknown', error: 'Runtime 连接中断；技能状态未确认。重新连接后会重新读取。' };
      paintSkills();
    }
  } else if (usable && (!wasUsable || frame.resumed)) {
    if (settingsSection === 'mcp' && $('settings-dialog').open) refreshMcp();
    // A reconnect invalidates every in-flight answer; re-read the registry
    // rather than leaving a stale list or an unanswered query.
    if (current) requestSkills({ force: true });
    else requestHomeSkills({ force: true });
    if (memoryView.dialog) requestMemoryStatus({ silent: true });
  }
  // Old drafts are rescanned only once the host bridge answers; retry on a
  // later connection instead of leaving them permanently unpersisted.
  if (usable && legacyDrafts.size) void migrateLegacyDrafts();
  const banner = $('connection-banner');
  if (banner) {
    const problem = connectionProblem(connectionState);
    if (!problem) {
      banner.hidden = true;
      banner.replaceChildren();
      delete banner.dataset.tone;
      if (frame.resumed) toast('已重新连接 Runtime', { tone: 'success', holdMs: 2200 });
    } else {
      banner.dataset.tone = problem.tone;
      banner.replaceChildren(el('span', 'connection-text', problem.text));
      if (problem.tone === 'error') {
        const details = connectionDetails(connectionState, $('brand-version').textContent);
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
        retry.addEventListener('click', () => action(() => api.reconnect()));
        banner.append(retry);
      }
      banner.hidden = false;
    }
  }
  renderGoalStatus();
  controls();
}

async function action(callback, { onError = null, clearGlobal = true } = {}) {
  if (clearGlobal) showError('');
  busy += 1;
  loading = true;
  controls();
  try {
    return await callback();
  } catch (error) {
    if (onError) onError(error.message);
    else showError(error.message);
  } finally {
    loading = --busy > 0;
    controls();
  }
}

function showError(message) {
  const banner = $('error-banner');
  banner.textContent = message;
  banner.hidden = !message;
}
function composerError(message) {
  const node = $('composer-error');
  node.textContent = message;
  node.hidden = !message;
}

/* --------------------------------------------------------------- sidebar */

function workspacePreference(path) {
  const key = workspaceKey(path);
  return Object.hasOwn(settings.workspacePreferences, key) ? settings.workspacePreferences[key] : null;
}

function workspaceDisplayName(path) {
  const name = workspacePreference(path)?.name;
  return typeof name === 'string' && name ? name : workspaceLabel(path);
}

function updateWorkspacePreference(path, changes) {
  settings.workspacePreferences = {
    ...settings.workspacePreferences,
    [workspaceKey(path)]: { ...workspacePreference(path), ...changes },
  };
  saveSettings();
}

function focusSidebarGroup(key) {
  const section = $('workspace-list').querySelector(`[data-group-key="${CSS.escape(key)}"]`);
  section?.querySelector('.group-name')?.focus();
}

function editSidebarName(anchor, { title, field, initial = '', submit = '保存名称', save, focusKey }) {
  const dialog = el('dialog', 'modal confirm-modal');
  const form = el('form', 'modal-card');
  form.method = 'dialog';
  const head = el('div', 'modal-head');
  const heading = el('h2', undefined, title);
  heading.id = 'rename-workspace-title';
  head.append(heading);
  dialog.setAttribute('aria-labelledby', heading.id);
  const label = el('label', 'workspace-rename-field');
  const input = el('input', 'settings-input');
  input.required = true;
  input.maxLength = 120;
  input.value = initial;
  label.append(el('span', undefined, field), input);
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  cancel.addEventListener('click', () => dialog.close());
  const confirm = el('button', 'button primary', submit);
  confirm.type = 'submit';
  actions.append(cancel, confirm);
  form.append(head, label, actions);
  dialog.append(form);
  document.body.append(dialog);
  input.addEventListener('input', () => input.setCustomValidity(''));
  form.addEventListener('submit', event => {
    event.preventDefault();
    const name = input.value.trim();
    const error = name ? save(name) : '请输入' + field;
    if (error) {
      input.setCustomValidity(error);
      input.reportValidity();
      return;
    }
    dialog.close();
    renderSidebar();
    renderComposerMeta();
    focusSidebarGroup(focusKey);
  });
  dialog.addEventListener('close', () => {
    dialog.remove();
    if (anchor.isConnected) anchor.focus();
    window.dispatchEvent(new Event('ui-overlay-change'));
  }, { once: true });
  dialog.showModal();
  window.dispatchEvent(new Event('ui-overlay-change'));
  input.select();
}

function editWorkspace(anchor, space) {
  const id = space?.id ?? crypto.randomUUID();
  editSidebarName(anchor, {
    title: space ? '重命名分区' : '新建分区', field: '分区名称', initial: space?.name,
    submit: space ? '保存名称' : '创建分区', focusKey: 'workspace:' + id,
    save(name) {
      if (['临时会话', '置顶'].includes(name) || settings.sidebarWorkspaces.some(item => item.id !== id && item.name === name)) {
        return '该名称已被使用';
      }
      if (space) space.name = name;
      else {
        settings.sidebarWorkspaces.unshift({ id, name });
        settings.groupMode = 'workspace';
      }
      saveSettings();
    },
  });
}

async function removeWorkspace(space, anchor) {
  const home = settings.sidebarWorkspaces.find(item => item.id === 'default');
  const ok = await confirmDialog({
    title: '删除分区？',
    body: `「${space.name}」中的项目将移到「${home.name}」。文件与会话不会被删除。`,
    confirm: '删除分区', danger: true,
  });
  if (!ok) { anchor.focus(); return; }
  settings.sidebarWorkspaces = settings.sidebarWorkspaces.filter(item => item.id !== space.id);
  for (const preference of Object.values(settings.workspacePreferences)) {
    if (preference?.workspaceId === space.id) preference.workspaceId = home.id;
  }
  foldedGroups.delete('workspace:' + space.id);
  foldedGroups.delete('workspace:' + home.id);
  saveSettings();
  renderSidebar();
  focusSidebarGroup('workspace:' + home.id);
}

function assignProject(path, space) {
  foldedGroups.delete('workspace:' + space.id);
  updateWorkspacePreference(path, { workspaceId: space.id, removed: false });
}

async function removeProject(group, anchor) {
  const ok = await confirmDialog({
    title: '移除项目？',
    body: `将「${group.name}」从侧栏和最近工作区移除。文件与会话记录会保留，仍可在平铺视图或搜索中打开会话。重新打开该文件夹可恢复项目。`,
    confirm: '移除项目',
    danger: true,
  });
  if (!ok) { anchor.focus(); return; }
  foldedGroups.delete(group.path);
  updateWorkspacePreference(group.path, { removed: true });
  renderSidebar();
  $('view-options').focus();
}

function toggleSessionPin(id, focusSelector) {
  settings.pinnedSessions = togglePinnedIds(settings.pinnedSessions, id);
  saveSettings();
  renderSidebar();
  const row = document.querySelector(`.session-row[data-session-id="${CSS.escape(id)}"]`);
  if (row) {
    row.focus();
    row.querySelector(focusSelector)?.focus();
  } else {
    const task = tasks.find(item => item.id === id);
    const key = task?.primary_workspace || '(loose)';
    document.querySelector(`.workspace-group[data-group-key="${CSS.escape(key)}"] .group-overflow`)?.focus();
  }
}

function manualSessionIds() {
  return Array.isArray(settings.manualOrder?.sessions) ? settings.manualOrder.sessions : [];
}

function manualGroupPaths() {
  return Array.isArray(settings.manualOrder?.groups) ? settings.manualOrder.groups : [];
}

function sortedTasks() {
  const mode = settings.sortMode ?? 'updated';
  if (mode === 'manual') {
    const order = manualSessionIds();
    const rank = new Map(order.map((id, index) => [id, index]));
    return [...tasks].sort((a, b) => (rank.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b.id) ?? Number.MAX_SAFE_INTEGER));
  }
  return [...tasks].sort((a, b) => {
    if (mode === 'name') return String(a.title ?? '').localeCompare(String(b.title ?? ''), 'zh-CN');
    const key = mode === 'created' ? 'created_at' : 'last_activity_at';
    const av = Date.parse(a[key] ?? a.updated_at ?? '') || 0;
    const bv = Date.parse(b[key] ?? b.updated_at ?? '') || 0;
    return bv - av;
  });
}

function selectedTask(task) {
  return task.id === current?.session.id && task.source_id === currentSource;
}
function isBotTaskSession(task) {
  return task.identity_kind === 'bot' || (task.source_id === botNav.source() && botNav.isBotSession(task.id));
}
function visibleTasks() {
  const archived = settings.archivedFilter ?? 'default';
  return sortedTasks().filter(task => {
    if (!task.archived && !task.archived_at && ((task.source_id === botNav.source() && botNav.isGroupSession(task.id)) || (!sidebarQuery && isBotTaskSession(task)))) return false;
    const isArchived = task.archived === true || !!task.archived_at;
    if (archived === 'default' && isArchived) return false;
    if (archived === 'only' && !isArchived) return false;
    if (sidebarQuery && !`${botSessionTitle(task.title) ?? ''} ${task.primary_workspace ?? ''} ${task.primary_workspace ? workspaceDisplayName(task.primary_workspace) : ''}`.toLowerCase().includes(sidebarQuery.toLowerCase())) return false;
    return true;
  });
}

const SIDEBAR_SESSION_LIMIT = 5;
const groupLimits = new Map();
const sessionStatusLabels = {
  running: '运行中', waiting_user: '等待你处理', answered: '已回答', idle: '就绪',
  completed: '已完成', failed: '失败', cancelled: '已取消', interrupted: '已中断',
  blocked: '受阻', incomplete: '未完成', unknown: '状态未知',
};

function childIsSettled(child) {
  return child?.done === true || child?.state === 'settled';
}

function treeGroups(tasks) {
  const pathOrder = [];
  const byPath = new Map();
  for (const task of tasks) {
    const path = typeof task.primary_workspace === 'string' && task.primary_workspace ? task.primary_workspace : null;
    if (!path) continue;
    if (!byPath.has(path)) {
      byPath.set(path, { path, name: workspaceDisplayName(path), depth: 0, tasks: [], children: [], parent: null });
      pathOrder.push(path);
    }
    byPath.get(path).tasks.push(task);
  }
  const nodes = pathOrder.map(path => byPath.get(path));
  for (const node of nodes) {
    let parent = null;
    for (const candidate of nodes) {
      if (candidate.path === node.path) continue;
      if (node.path.startsWith(`${candidate.path}/`) && (!parent || candidate.path.length > parent.path.length)) parent = candidate;
    }
    node.parent = parent;
    if (parent) parent.children.push(node);
  }
  const roots = nodes.filter(node => !node.parent);
  const out = [];
  const walk = (node, depth) => {
    node.depth = depth;
    out.push(node);
    for (const child of node.children) walk(child, depth + 1);
  };
  for (const root of roots) walk(root, 0);
  return out;
}

function applyManualSessionOrder(ids) {
  settings.manualOrder = { ...(settings.manualOrder ?? {}), sessions: ids };
  settings.sortMode = 'manual';
  saveSettings();
}

function reorderManualSession(draggedId, targetId, groupTasks) {
  const groupIds = groupTasks.map(task => task.id);
  const ids = manualSessionIds().filter(id => groupIds.includes(id));
  for (const id of groupIds) if (!ids.includes(id)) ids.push(id);
  const from = ids.indexOf(draggedId);
  const to = ids.indexOf(targetId);
  if (from < 0 || to < 0 || from === to) return;
  ids.splice(to, 0, ids.splice(from, 1)[0]);
  // Keep tasks from other groups in their existing relative order.
  const others = manualSessionIds().filter(id => !groupIds.includes(id));
  applyManualSessionOrder([...others, ...ids]);
}

function moveSidebarItem(items, source, target, after) {
  const ordered = items.filter(item => item !== source);
  const index = target == null ? ordered.length : ordered.indexOf(target) + Number(after);
  ordered.splice(index, 0, source);
  return ordered;
}

function groupToggle(key, name, path, collapsed) {
  const toggle = el('button', 'group-name group-fold');
  toggle.type = 'button';
  toggle.setAttribute('aria-expanded', String(!collapsed));
  toggle.setAttribute('aria-label', path ? `${name} 项目` : name);
  toggle.dataset.tooltip = path || name;
  if (path) toggle.append(iconNode(collapsed ? 'projectFolder' : 'projectFolderOpen', { size: 15, stroke: 1.35 }));
  toggle.append(el('span', 'group-name-text', name));
  if (!path) toggle.append(iconNode(collapsed ? 'chevronRight' : 'chevronDown', { size: 13 }));
  toggle.addEventListener('click', () => toggleGroup(key));
  return toggle;
}

function appendPinnedGroup(list, tasks) {
  if (!tasks.length) return;
  const key = '(pinned)';
  const collapsed = foldedGroups.has(key);
  const section = el('section', 'workspace-group pinned-group');
  section.setAttribute('role', 'treeitem');
  section.setAttribute('aria-label', '置顶');
  section.setAttribute('aria-expanded', String(!collapsed));
  section.dataset.groupKey = key;
  const head = el('div', 'workspace-group-head');
  head.append(groupToggle(key, '置顶', null, collapsed));
  section.append(head);
  if (!collapsed) {
    const sessions = el('div', 'workspace-sessions');
    for (const task of tasks) sessions.append(sessionRow(task, null));
    section.append(sessions);
  }
  list.append(section);
}

function renderSidebar() {
  if (sideMode) return;
  const list = $('workspace-list');
  list.replaceChildren();
  hideHoverCard();
  $('create-workspace').hidden = !!sidebarQuery;
  if (tasksLoading && !tasks.length) {
    const status = el('p', 'workspace-empty', '正在加载分区和会话…');
    status.setAttribute('role', 'status');
    list.append(status);
    return;
  }
  const visible = visibleTasks();
  const mode = settings.groupMode ?? 'workspace';
  if (sidebarQuery) {
    const q = sidebarQuery.trim().toLowerCase();
    const projects = [...new Set([...tasks.map(t => t.primary_workspace), ...[...chosenWorkspaces.values()].map(w => w.path)])].filter(path =>
      path && workspaceDisplayName(path).toLowerCase().includes(q));
    for (const path of projects.slice(0, 8)) {
      const button = el('button', 'bot-search-result');
      button.append(iconNode('folder'), el('span', 'bot-quick-name', workspaceDisplayName(path)), el('small', '', botText('项目', 'Project')));
      button.onclick = () => {
        document.querySelector('.sidebar-search-input')?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
        revealSidebarProject(path); renderSidebar(); focusSidebarGroup(path);
        const item = tasks.find(t => t.primary_workspace === path && !t.archived && !t.archived_at && !isBotTaskSession(t));
        if (item) action(() => openTask(item));
        else action(async () => {
          const folder = chosenWorkspaces.get(workspaceKey(path)) || await api.chooseRecentWorkspace(path);
          if (folder) { dismissPage(); selectWorkspace(folder); }
        });
      };
      list.append(button);
    }
    botNav.search(list, q);
    const titleMatches = visible.slice(0, 20);
    if (titleMatches.length) {
      list.append(el('p', 'sidebar-search-note', '会话'));
      for (const task of titleMatches) list.append(sessionRow(task, null));
    }
    if (visible.length > 20) list.append(el('p', 'sidebar-search-note', `标题匹配仅显示前 20 条，请缩小搜索范围。`));
    if (contentSearch.query === q) {
      if (contentSearch.status === 'searching') {
        list.append(el('p', 'sidebar-search-note', `正在搜索会话内容…（${contentSearch.scanned}/${contentSearch.total}）`));
      } else if (contentSearch.status === 'done') {
        if (contentSearch.results.length) {
          list.append(el('p', 'sidebar-search-note', '内容'));
          for (const result of contentSearch.results) list.append(contentResultRow(result));
        }
        list.append(el('p', 'sidebar-search-note', '内容搜索仅覆盖当前会话；其他会话内容未读取。'));
      }
    }
    if (!titleMatches.length && contentSearch.query === q && contentSearch.status === 'done' && !contentSearch.results.length) {
      list.append(el('p', 'workspace-empty', '无匹配会话'));
    }
    return;
  }
  const { pinned: pinnedTasks } = splitPinnedTasks(visible, settings.pinnedSessions);
  const pinnedIds = new Set(pinnedTasks.map(task => task.id));
  if (mode === 'flat') {
    appendPinnedGroup(list, pinnedTasks);
    appendGroup(list, { flat: true, name: '全部会话', tasks: visible });
    return;
  }

  const groupedTasks = visible.filter(task => !workspacePreference(task.primary_workspace)?.removed);
  // Only folder choices are persisted. A saved path never grants access to a directory.
  const extraPaths = [];
  if (mode === 'workspace' && settings.archivedFilter !== 'only') {
    const indexed = new Set(groupedTasks.map(task => workspaceKey(task.primary_workspace)));
    if (!sidebarQuery) for (const task of tasks) {
      const path = workspaceKey(task.primary_workspace);
      if (!path || indexed.has(path) || task.archived_at || task.archived || workspacePreference(path)?.removed) continue;
      if (isBotTaskSession(task)) {
        extraPaths.push(path);
        indexed.add(path);
      }
    }
    for (const [path, preference] of Object.entries(settings.workspacePreferences)) {
      if (preference?.workspaceId && !preference.removed && !indexed.has(path)) extraPaths.push(path);
    }
  }
  // Only accept drags from this render of the sidebar, never an externally supplied path.
  let dragged = null;
  const { loose, spaces } = workspaceTaskGroups(groupedTasks, extraPaths);
  appendGroup(list, { temporary: true, name: '临时会话', tasks: loose });
  appendPinnedGroup(list, pinnedTasks);
  const groups = mode === 'tree' ? treeGroups(groupedTasks) : spaces;
  const manual = manualGroupPaths();
  if (manual.length) {
    const rank = new Map(manual.map((path, index) => [path, index]));
    groups.sort((a, b) => (rank.get(a.path) ?? Infinity) - (rank.get(b.path) ?? Infinity));
  }
  if (mode === 'tree') {
    for (const group of groups) {
      if (![...foldedGroups].some(key => group.path.startsWith(key + '/'))) appendGroup(list, group);
    }
    return;
  }
  const projectsByWorkspace = new Map(settings.sidebarWorkspaces.map(space => [space.id, []]));
  for (const group of groups) {
    const id = workspacePreference(group.path)?.workspaceId;
    const parent = projectsByWorkspace.get(id) ?? projectsByWorkspace.get('default');
    group.name = workspaceDisplayName(group.path);
    parent.push(group);
  }
  for (const space of settings.sidebarWorkspaces) {
    appendGroup(list, { space, name: space.name, projects: projectsByWorkspace.get(space.id) });
  }

  function appendGroup(parent, group, owner) {
    const { space } = group;
    const section = el('section', space ? 'sidebar-workspace' : 'workspace-group');
    section.setAttribute('role', 'treeitem');
    section.setAttribute('aria-label', group.name);
    if (group.path) section.dataset.workspacePath = group.path;
    if (group.depth) section.style.paddingLeft = `${Math.min(group.depth, 6) * 14}px`;
    const key = space ? 'workspace:' + space.id : group.path ?? (group.flat ? '(flat)' : '(loose)');
    section.dataset.groupKey = key;
    const collapsed = foldedGroups.has(key);
    section.setAttribute('aria-expanded', String(!collapsed));
    const head = el('div', 'workspace-group-head');
    head.draggable = !!(space || group.path);
    head.append(groupToggle(key, group.name, group.path, collapsed));
    if (!group.flat) {
      const create = el('button', 'group-new');
      create.type = 'button';
      const title = space ? `在 ${group.name} 添加项目` : group.path ? `在 ${group.name} 新建会话` : '新建临时会话';
      create.setAttribute('aria-label', title);
      create.dataset.tooltip = title;
      create.append(iconNode('plus', { size: 16 }));
      create.addEventListener('click', () => {
        if (space) {
          openDirectoryPicker(folder => {
            assignProject(folder.path, space);
            selectWorkspace(folder);
          });
          return;
        }
        if (group.temporary) void newSession();
        else action(() => createTaskInWorkspace(group.path));
      });
      head.append(create);
    }
    if (space || group.path) {
      const more = el('button', 'group-more');
      more.type = 'button';
      more.dataset.tooltip = space ? '分区操作' : '项目操作';
      more.setAttribute('aria-label', more.dataset.tooltip + '：' + group.name);
      more.append(iconNode('more', { size: 16 }));
      more.addEventListener('click', () => {
        const items = [];
        if (space) {
          items.push({ label: '重命名分区', icon: 'edit', onSelect: () => editWorkspace(more, space) });
          if (space.id !== 'default') items.push({ label: '删除分区', icon: 'trash', danger: true, onSelect: () => removeWorkspace(space, more) });
        } else {
          items.push(
            { label: '复制项目路径', icon: 'copy', onSelect: () => copyText(api, group.path) },
            { label: '重命名项目', icon: 'edit', onSelect: () => editSidebarName(more, {
              title: '重命名项目', field: '项目名称', initial: group.name,
              focusKey: key, save: name => updateWorkspacePreference(group.path, { name }),
            }) },
          );
          if (mode === 'workspace' && settings.sidebarWorkspaces.length > 1) {
            items.push({ label: '移至分区…', icon: 'layers', onSelect: () => openMenu({
              anchor: more, align: 'end',
              items: settings.sidebarWorkspaces.filter(item => item !== owner).map(item => ({
                label: item.name, onSelect: () => {
                  assignProject(group.path, item);
                  renderSidebar();
                  focusSidebarGroup(key);
                },
              })),
            }) });
          }
          items.push({ label: '移除项目', icon: 'trash', danger: true, onSelect: () => removeProject(group, more) });
        }
        openMenu({ anchor: more, width: 240, align: 'end', items });
      });
      head.insertBefore(more, head.lastChild);
    }
    if (group.path) {
      head.addEventListener('mouseenter', () => showHoverCard(head, () => ({
        title: group.name,
        lines: [homeAbbreviated(group.path)],
        copy: group.path,
      })));
      head.addEventListener('mouseleave', hideHoverCard);
    }
    if (head.draggable) {
      head.addEventListener('dragstart', event => {
        hideHoverCard();
        dragged = group;
        event.dataTransfer.setData('text/leveler-group', key);
        event.dataTransfer.effectAllowed = 'move';
        section.classList.add('dragging');
      });
      head.addEventListener('dragend', () => {
        dragged = null;
        section.classList.remove('dragging');
        list.querySelectorAll('[data-drop]').forEach(node => delete node.dataset.drop);
      });
      const dropPosition = event => {
        if (!dragged || (dragged.space && !space)) return null;
        event.stopPropagation();
        if (dragged === group) return null;
        event.preventDefault();
        if (dragged.path && space) return 'inside';
        const rect = head.getBoundingClientRect();
        return event.clientY < rect.top + rect.height / 2 ? 'before' : 'after';
      };
      section.addEventListener('dragover', event => {
        const position = dropPosition(event);
        if (position) section.dataset.drop = position;
      });
      section.addEventListener('dragleave', event => {
        if (section.dataset.drop === 'inside' || !section.contains(event.relatedTarget)) delete section.dataset.drop;
      });
      section.addEventListener('drop', event => {
        const position = dropPosition(event);
        if (!position) return;
        const after = position === 'after';
        if (dragged.space) {
          settings.sidebarWorkspaces = moveSidebarItem(settings.sidebarWorkspaces, dragged.space, space, after);
          saveSettings();
        } else {
          const paths = [...new Set([...manual, ...groups.map(item => item.path)])];
          const ordered = moveSidebarItem(paths, dragged.path, group.path, after);
          settings.manualOrder = { ...settings.manualOrder, groups: ordered };
          if (mode === 'workspace') assignProject(dragged.path, space ?? owner);
          else saveSettings();
        }
        renderSidebar();
      });
    }
    section.append(head);
    if (!collapsed && space) {
      for (const project of group.projects) appendGroup(section, project, space);
      if (!group.projects.length) section.append(el('p', 'workspace-empty', '暂无项目'));
    } else if (!collapsed) {
      const sessions = el('div', 'workspace-sessions');
      const unpinned = group.tasks.filter(task => !pinnedIds.has(task.id));
      const limit = groupLimits.get(key) ?? SIDEBAR_SESSION_LIMIT;
      const expanded = limit >= unpinned.length;
      const shown = unpinned.slice(0, limit);
      for (const task of shown) sessions.append(sessionRow(task, group));
      if (!unpinned.length && !group.tasks.length && group.depth === undefined) sessions.append(el('p', 'workspace-empty', '暂无会话'));
      if (unpinned.length > SIDEBAR_SESSION_LIMIT) {
        const rest = el('button', 'group-overflow');
        rest.type = 'button';
        rest.setAttribute('aria-expanded', String(expanded));
        rest.textContent = expanded ? '收起' : `展开其余 ${unpinned.length - limit} 个会话`;
        rest.addEventListener('click', () => {
          if (expanded) groupLimits.delete(key);
          else groupLimits.set(key, limit + SIDEBAR_SESSION_LIMIT);
          renderSidebar();
        });
        sessions.append(rest);
      }
      section.append(sessions);
    }
    parent.append(section);
  }
}

function contentResultRow(result) {
  const row = el('button', 'sidebar-content-result');
  row.type = 'button';
  row.append(el('span', 'sidebar-content-title', result.title || '当前会话'), el('span', 'session-snippet', result.snippet));
  row.addEventListener('click', () => {
    const node = [...document.querySelectorAll('#conversation [data-message-id]')].find(item => item.dataset.messageId === result.messageId);
    node?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    node?.classList.add('flash');
    setTimeout(() => node?.classList.remove('flash'), 1200);
  });
  return row;
}

function runContentSearch(query) {
  const q = query.trim().toLowerCase();
  contentSearchSeq += 1;
  if (!q) {
    void botNav.searchTasks('');
    contentSearch = { query: '', status: 'idle', results: [], scanned: 0, total: 0 };
    return;
  }
  const results = [];
  const title = current?.session?.title || '当前会话';
  for (const message of current?.messages ?? []) {
    const text = String(message.text ?? '');
    const at = text.toLowerCase().indexOf(q);
    if (at < 0) continue;
    const start = Math.max(0, at - 40);
    const end = Math.min(text.length, at + q.length + 60);
    results.push({ messageId: message.id, title, snippet: `${start ? '…' : ''}${text.slice(start, end)}${end < text.length ? '…' : ''}` });
    if (results.length >= 20) break;
  }
  void botNav.searchTasks(q);
  contentSearch = { query: q, status: 'done', results, scanned: current ? 1 : 0, total: current ? 1 : 0 };
  renderSidebar();
}

function toggleGroup(key) {
  if (foldedGroups.has(key)) foldedGroups.delete(key); else foldedGroups.add(key);
  saveSettings();
  renderSidebar();
  focusSidebarGroup(key);
}

let hoverCardTimer = null;
let hoverCardNode = null;

function hideHoverCard() {
  clearTimeout(hoverCardTimer);
  hoverCardTimer = null;
  if (hoverCardNode) { hoverCardNode.remove(); hoverCardNode = null; }
}

function homeAbbreviated(path) {
  return String(path ?? '').replace(/^\/Users\/[^/]+/, '~');
}

function showHoverCard(anchor, build) {
  hideHoverCard();
  if (document.querySelector('.menu, .header-popover')) return;
  hoverCardTimer = setTimeout(() => {
    const content = build();
    if (!content) return;
    const card = el('div', 'sidebar-hover-card');
    card.setAttribute('role', 'button');
    card.tabIndex = 0;
    if (content.copy) card.setAttribute('aria-label', `复制: ${content.copy}`);
    card.append(el('div', 'hover-card-title', content.title));
    for (const line of content.lines ?? []) card.append(el('div', 'hover-card-line', line));
    if (content.copy) {
      const copy = async () => {
        if (window.getSelection()?.toString()) return;
        await copyText(api, content.copy, { quiet: true });
        card.replaceChildren(el('div', 'hover-card-copied', '已复制'));
      };
      card.addEventListener('click', copy);
      card.addEventListener('keydown', event => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        copy();
      });
    }
    document.body.append(card);
    const rect = anchor.getBoundingClientRect();
    card.style.left = `${Math.round(Math.min(innerWidth - card.offsetWidth - 8, rect.left + rect.width + 8))}px`;
    card.style.top = `${Math.round(Math.max(8, Math.min(innerHeight - card.offsetHeight - 8, rect.top)))}px`;
    hoverCardNode = card;
  }, 800);
}

function sessionRow(task, group = null) {
  const row = el('div', 'session-row');
  row.setAttribute('role', 'treeitem');
  row.dataset.sessionId = task.id;
  row.dataset.status = task.status ?? 'unknown';
  row.setAttribute('aria-selected', String(selectedTask(task)));
  row.tabIndex = 0;
  const archived = task.archived === true || !!task.archived_at;
  row.draggable = !archived;
  const dot = el('span', 'session-status-dot');
  dot.dataset.status = task.status ?? 'unknown';
  dot.title = sessionStatusLabels[task.status] ?? sessionStatusLabels.unknown;
  const displayName = botSessionTitle(task.title);
  const title = el('span', 'session-title', displayName || '未命名会话');
  if (archived) title.style.color = 'var(--text-caption)';
  const meta = el('span', 'session-meta', archived ? '已归档' : relativeActivity(task.last_activity_at ?? task.updated_at));
  const pinned = settings.pinnedSessions.includes(task.id);
  if (pinned) row.setAttribute('aria-description', '已置顶');
  const actions = el('span', 'session-row-actions');
  const pinLabel = pinned ? '取消置顶' : '置顶会话';
  const pin = iconButton('pin', pinLabel, {
    size: 14, className: 'icon-button session-action session-pin',
    tooltip: pinLabel,
    onClick: event => { event.stopPropagation(); toggleSessionPin(task.id, '.session-pin'); },
  });
  pin.setAttribute('aria-pressed', String(pinned));
  const archive = el('button', 'icon-button session-action');
  archive.type = 'button';
  archive.setAttribute('aria-label', `${archived ? '取消归档' : '归档'} ${displayName || '未命名会话'}`);
  archive.title = archived ? '取消归档' : '归档会话';
  archive.append(iconNode('archive', { size: 14 }));
  archive.addEventListener('click', event => { event.stopPropagation(); archived ? unarchiveTask(task) : archiveTask(task); });
  actions.append(pin, archive);
  const more = el('button', 'icon-button session-more');
  more.type = 'button';
  more.setAttribute('aria-label', `会话操作：${displayName || '未命名会话'}`);
  more.append(iconNode('more', { size: 16 }));
  more.addEventListener('click', event => { event.stopPropagation(); openSessionMenu(task, more); });
  const copy = el('span', 'session-copy');
  copy.append(title);
  if (sidebarQuery && task.primary_workspace) copy.append(el('span', 'session-snippet', [isBotTaskSession(task) ? 'Bot' : '', task.primary_workspace].filter(Boolean).join(' · ')));
  if (sidebarQuery) row.classList.add('search-result');
  row.append(dot, copy, meta, more, actions);
  row.addEventListener('click', () => {
    if (loading || uncertain || uploadPending()) return;
    if (selectedTask(task)) { dismissPage(); render(); closeNarrowSidebar(); return; }
    action(() => openTask(task));
  });
  row.addEventListener('dblclick', event => {
    event.preventDefault();
    event.stopPropagation();
    // The first click of a double click may be opening this (inactive) task,
    // which sets `loading`; retry after that settles and re-query the live
    // title node because opening re-renders the sidebar.
    const begin = () => {
      if (loading || uncertain) { setTimeout(begin, 50); return; }
      const liveRow = [...document.querySelectorAll('#workspace-list .session-row')]
        .find(node => node.dataset.sessionId === task.id);
      const liveTitle = liveRow?.querySelector('.session-title');
      if (liveTitle) beginSidebarRename(task, liveTitle);
    };
    begin();
  });
  row.addEventListener('keydown', event => {
    if (event.target !== row || (event.key !== 'Enter' && event.key !== ' ')) return;
    event.preventDefault();
    row.click();
  });
  row.addEventListener('contextmenu', event => { event.preventDefault(); openSessionMenu(task, more); });
  row.addEventListener('mouseenter', () => showHoverCard(row, () => ({
    title: displayName || '未命名会话',
    lines: [
      relativeActivity(task.last_activity_at ?? task.updated_at),
      task.status === 'running' ? '进行中' : task.status === 'waiting_user' ? '等待你处理' : '',
      archived ? '已归档' : '',
    ].filter(Boolean),
    copy: displayName || '',
  })));
  row.addEventListener('mouseleave', hideHoverCard);
  row.addEventListener('dragstart', event => {
    if (!row.draggable) return;
    event.dataTransfer?.setData('text/leveler-session', task.id);
    event.dataTransfer.effectAllowed = 'move';
    row.classList.add('dragging');
  });
  row.addEventListener('dragend', () => row.classList.remove('dragging'));
  row.addEventListener('dragover', event => {
    if (!row.draggable || !event.dataTransfer.types.includes('text/leveler-session')) return;
    event.preventDefault();
    row.classList.add('drag-over');
  });
  row.addEventListener('dragleave', () => row.classList.remove('drag-over'));
  row.addEventListener('drop', event => {
    row.classList.remove('drag-over');
    const dragged = event.dataTransfer?.getData('text/leveler-session');
    if (dragged && dragged !== task.id && group) {
      event.preventDefault();
      reorderManualSession(dragged, task.id, group.tasks);
      renderSidebar();
    }
  });
  return row;
}

function beginSidebarRename(task, titleNode) {
  if (document.querySelector('.sidebar-rename-input')) return;
  const input = el('input', 'sidebar-rename-input');
  input.value = botSessionTitle(task.title) || '';
  input.maxLength = 256;
  input.setAttribute('aria-label', '会话标题');
  titleNode.replaceWith(input);
  input.focus();
  input.select();
  let finished = false;
  const finish = async commit => {
    if (finished) return;
    finished = true;
    const name = input.value.trim();
    input.replaceWith(titleNode);
    if (!commit || !name || name === botSessionTitle(task.title)) { renderSidebar(); return; }
    try {
      await action(async () => {
        const snapshot = await api.snapshot(task.id);
        const command = renameCommand(task.id, name);
        await api.deliver(commandEnvelope(task.id, command, snapshot.last_sequence ?? 0));
        await refreshTasks();
        if (current?.session.id === task.id) await refreshMetadata();
        // The task index can trail the confirmed rename by one refresh. The
        // Runtime accepted this exact title; show it now rather than leaving
        // the old title until an unrelated refresh.
        const renamed = tasks.find(item => item.id === task.id);
        if (renamed && renamed.title !== name) renamed.title = name;
        renderSidebar();
        toast('标题已更新', { tone: 'success', holdMs: 1600 });
      });
    } catch (error) {
      toast(error.message, { tone: 'error' });
      renderSidebar();
    }
  };
  input.addEventListener('keydown', event => {
    if (event.isComposing) return;
    if (event.key === 'Enter') { event.preventDefault(); finish(true); }
    else if (event.key === 'Escape') { event.preventDefault(); finish(false); }
  });
  input.addEventListener('blur', () => { if (!finished) finish(false); });
}

function openSessionMenu(task, anchor) {
  const archived = task.archived === true || !!task.archived_at;
  openMenu({
    anchor,
    width: 220,
    items: [
      { label: settings.pinnedSessions.includes(task.id) ? '取消置顶' : '置顶', icon: 'pin', onSelect: () => toggleSessionPin(task.id, '.session-more') },
      // The title editor refuses to start while an action owns the loading
      // guard, so open the task first and enter editing only after it clears.
      { label: '重命名', icon: 'edit', onSelect: () => action(async () => { await openTask(task); }).then(() => { if (current?.session.id === task.id) beginTitleEdit(); }) },
      { label: '分叉会话', icon: 'fork', onSelect: () => action(() => forkTask(task)) },
      archived
        ? { label: '取消归档', icon: 'archive', onSelect: () => unarchiveTask(task) }
        : { label: '归档', icon: 'archive', onSelect: () => archiveTask(task) },
      { label: '复制会话 ID', icon: 'copy', onSelect: () => copyText(api, task.id) },
      { label: '删除会话', icon: 'trash', danger: true, disabled: loading || !!uncertain, onSelect: () => deleteTask(task) },
    ],
  });
}

async function forkTask(task) {
  const known = new Set(tasks.map(item => item.id));
  // The runtime addresses commands through the selected session; a sidebar
  // fork of a non-current task must open it rather than fail silently.
  if (!selectedTask(task)) await openTask(task);
  await deliver({
    type: 'fork_session',
    session_id: task.id,
  }, commandEnvelope(task.id, { type: 'fork_session', session_id: task.id }, null));
  await refreshTasks();
  const created = tasks.find(item => !known.has(item.id));
  if (!created) {
    toast('分叉已提交，但任务列表尚未返回副本；请刷新后查看', { tone: 'warning', holdMs: 4200 });
    return;
  }
  toast('已创建分叉会话', { tone: 'success', holdMs: 1800 });
  await openTask(created);
}

async function unarchiveTask(task) {
  await action(async () => {
    if (!selectedTask(task)) await openTask(task);
    await deliver({ type: 'unarchive_session', session_id: task.id });
    await refreshTasks();
    const restored = sessionInSource(tasks, task.id, task.source_id);
    if (!restored || restored.archived === true || restored.archived_at) {
      throw new Error('Runtime 尚未确认取消归档，请刷新列表');
    }
    await refreshMetadata();
    toast('会话已恢复', { tone: 'success', holdMs: 1800 });
  });
}

async function archiveTask(task) {
  const ok = await confirmDialog({
    title: '归档会话？',
    body: '归档后将从默认会话列表隐藏，完整对话记录保留。可在“视图选项 → 仅归档”中恢复。',
    confirm: '归档',
    danger: true,
  });
  if (!ok) return;
  await action(async () => {
    if (!selectedTask(task)) await openTask(task);
    await deliver({ type: 'archive_session', session_id: task.id });
    await refreshTasks();
    if ((settings.archivedFilter ?? 'default') === 'default' && sessionInSource(tasks, task.id, task.source_id)) {
      throw new Error('Runtime 尚未确认会话归档，请刷新列表');
    }
    if (current?.session.id === task.id) {
      current = null;
      history = [];
      $('conversation').replaceChildren();
      render();
    }
    toast('会话已归档', { tone: 'info', holdMs: 2200 });
  });
}

function archiveCurrent() {
  if (!current) return;
  const task = tasks.find(selectedTask)
    ?? { id: current.session.id, title: current.session.title || current.session.goal, source_id: currentSource };
  archiveTask(task);
}

async function deleteTask(task) {
  if (loading || uncertain) return;
  const ok = await confirmDialog({
    title: '删除会话？',
    body: `将永久删除“${botSessionTitle(task.title) || '未命名会话'}”的会话记录。此操作无法撤销。`,
    confirm: '删除',
    danger: true,
  });
  if (!ok || loading || uncertain) return;
  await action(async () => {
    if (!await removeStoredTask(task)) {
      toast('未收到删除确认。连接恢复后可刷新会话列表。', {
        tone: 'warning',
        holdMs: 6500,
        action: { label: '刷新会话列表', onClick: () => action(refreshTasks) },
      });
      return;
    }
    await refreshTasks();
    toast('已删除会话', { tone: 'success', holdMs: 1800 });
  });
}

async function removeStoredTask(task) {
  const result = await api.deleteTask({ id: task.id, source_id: task.source_id });
  if (result.status !== 'deleted') return false;
  if (settings.pinnedSessions.includes(task.id)) {
    settings.pinnedSessions = settings.pinnedSessions.filter(id => id !== task.id);
    saveSettings();
  }
  drafts.delete(task.id);
  cleanDrafts.delete(task.id);
  legacyDrafts.delete(task.id);
  attachmentDrafts.delete(task.id);
  saveDrafts();
  if (current?.session.id === task.id && currentSource === task.source_id) {
    current = null;
    currentSource = null;
    history = [];
    activeView = 'chat';
    resetScheduleProjection();
    resetMcpForSessionChange();
    resetMemoryForSessionChange();
    resetSkillsForSessionChange();
    draftScanSeq += 1;
    $('message').value = drafts.get('new-session') ?? '';
    queueDraftScan('new-session', $('message').value);
    composerError('');
    $('conversation').replaceChildren();
    render();
  }
  return true;
}

function openAccountMenu(anchor) {
  openMenu({
    anchor, width: 220, side: 'top',
    items: [
      { label: '设置', icon: 'settings', shortcut: '⌘ ,', onSelect: () => openSettings('general') },
      { label: '意见反馈', icon: 'feedback', onSelect: openFeedbackDialog },
    ],
  });
}

function openConversationMenu(anchor) {
  openMenu({
    anchor, width: 232, align: 'end',
    items: [
      { label: '复制会话为 Markdown', icon: 'copy', disabled: !current, onSelect: copyConversationMarkdown },
      { label: '反馈', icon: 'feedback', onSelect: () => openFeedbackDialog() },
    ],
  });
}

async function copyConversationMarkdown() {
  if (!current) return;
  const markdown = conversationMarkdown(current.session, current.messages);
  if (!markdown) {
    toast('当前会话还没有可复制的对话', { tone: 'warning', holdMs: 2200 });
    return;
  }
  await copyText(api, markdown);
}

function openViewOptions(anchor) {
  const archived = settings.archivedFilter ?? 'default';
  const group = settings.groupMode ?? 'workspace';
  const sort = settings.sortMode ?? 'updated';
  openMenu({
    anchor, width: 236, align: 'end',
    items: [
      { heading: '分组' },
      { label: '按分区', checked: group === 'workspace', onSelect: () => { settings.groupMode = 'workspace'; saveSettings(); renderSidebar(); } },
      { label: '按目录树', checked: group === 'tree', onSelect: () => { settings.groupMode = 'tree'; saveSettings(); renderSidebar(); } },
      { label: '平铺', checked: group === 'flat', onSelect: () => { settings.groupMode = 'flat'; saveSettings(); renderSidebar(); } },
      { heading: '排序' },
      { label: '最近更新', checked: sort === 'updated', onSelect: () => { settings.sortMode = 'updated'; saveSettings(); renderSidebar(); } },
      { label: '创建时间', checked: sort === 'created', onSelect: () => { settings.sortMode = 'created'; saveSettings(); renderSidebar(); } },
      { label: '名称', checked: sort === 'name', onSelect: () => { settings.sortMode = 'name'; saveSettings(); renderSidebar(); } },
      { label: '手动排序', checked: sort === 'manual', onSelect: () => {
        settings.sortMode = 'manual';
        if (!manualSessionIds().length) settings.manualOrder = { ...(settings.manualOrder ?? {}), sessions: [...tasks].map(task => task.id) };
        const paths = workspaceTaskGroups(tasks).spaces.map(space => space.path);
        if (!manualGroupPaths().length) settings.manualOrder = { ...(settings.manualOrder ?? {}), groups: paths };
        saveSettings(); renderSidebar();
      } },
      { heading: '归档' },
      { label: '默认（不含归档）', checked: archived === 'default', onSelect: () => setArchivedFilter('default') },
      { label: '包含归档', checked: archived === 'all', onSelect: () => setArchivedFilter('all') },
      { label: '仅归档', checked: archived === 'only', onSelect: () => setArchivedFilter('only') },
    ],
  });
}

function setArchivedFilter(value) {
  settings.archivedFilter = value;
  saveSettings();
  action(refreshTasks);
}

function openSidebarSearch() {
  if (document.querySelector('.sidebar-search-input')) return;
  const head = document.querySelector('.workspace-section-head');
  const label = head.querySelector('.section-label');
  const input = el('input', 'sidebar-search-input');
  input.type = 'search';
  input.placeholder = botText('搜索项目、会话、Bot、群组或任务', 'Search projects, chats, Bots, groups or tasks');
  input.setAttribute('aria-label', '搜索会话名称');
  label.replaceWith(input);
  input.focus();
  input.addEventListener('input', () => {
    sidebarQuery = input.value;
    renderSidebar();
    clearTimeout(contentSearchTimer);
    contentSearchTimer = setTimeout(() => runContentSearch(sidebarQuery), 60);
  });
  const close = () => {
    clearTimeout(contentSearchTimer);
    sidebarQuery = '';
    botNav.searchTasks('');
    contentSearchSeq += 1;
    contentSearch = { query: '', status: 'idle', results: [], scanned: 0, total: 0 };
    input.replaceWith(label);
    renderSidebar();
  };
  input.addEventListener('keydown', event => { if (event.key === 'Escape') { event.preventDefault(); close(); } });
  input.addEventListener('blur', () => { if (!input.value) close(); });
}

/* ---------------------------------------------------------------- header */

function formatJobDuration(ms) {
  const seconds = Math.max(0, Math.floor((ms ?? 0) / 1000));
  if (seconds < 60) return `${seconds}秒`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}分${seconds % 60}秒`;
  return `${Math.floor(minutes / 60)}小时${minutes % 60}分`;
}

// Cleared settled rows belong to one chat: switching sessions never hides
// another session's real history.
const clearedJobsBySession = new Map();
function clearedJobsFor(sessionId) {
  const key = sessionId || '';
  if (!clearedJobsBySession.has(key)) clearedJobsBySession.set(key, new Set());
  return clearedJobsBySession.get(key);
}
/** One armed stop at a time: a second press within the window confirms. */
let jobsArmed = null;
let jobsArmTimer = null;
let backgroundClockTimer = null;
let settledOpen = true;
const pendingJobStops = new Set();

function jobCommand(job) {
  return [job.program, ...(Array.isArray(job.args) ? job.args : [])].filter(Boolean).join(' ') || job.task_id;
}

function jobDuration(job, live) {
  // The live clock derives from the observed start; snapshot-provided rows carry
  // only Runtime-observed age, and event-provided rows carry started_at.
  if (live) return formatJobDuration(job.started_at ? Date.now() - job.started_at : (job.elapsed_ms ?? 0));
  return formatJobDuration(job.duration_ms ?? ((job.finished_at ?? 0) - (job.started_at ?? 0)));
}

function disarmJob() {
  if (jobsArmTimer) { clearTimeout(jobsArmTimer); jobsArmTimer = null; }
  jobsArmed = null;
}

function stopJob(job) {
  if (pendingJobStops.has(job.task_id)) return;
  if (jobsArmed !== job.task_id) {
    disarmJob();
    jobsArmed = job.task_id;
    jobsArmTimer = setTimeout(() => {
      jobsArmTimer = null;
      jobsArmed = null;
      refreshBackgroundTab();
    }, 3000);
    refreshBackgroundTab();
    return;
  }
  disarmJob();
  pendingJobStops.add(job.task_id);
  refreshBackgroundTab();
  if (!current?.session) return;
  deliver({ type: 'cancel_background_task', session_id: current.session.id, task_id: job.task_id }).then(result => {
    if (result?.ok === false) throw new Error(result.error?.message ?? '停止请求未被 Runtime 接受');
    toast('已请求停止后台任务', { tone: 'info', holdMs: 2200 });
  }).catch(error => {
    pendingJobStops.delete(job.task_id);
    toast(error?.message ?? '停止后台任务失败', { tone: 'error', holdMs: 4000 });
  }).finally(() => {
    refreshBackgroundTab();
  });
}

function jobPanel(job) {
  const panel = el('div', 'job-panel');
  panel.dataset.task = job.task_id;
  const output = el('pre', 'job-output', job.output || '尚无输出');
  output.dataset.bgOutput = job.task_id;
  if (!job.output) output.dataset.empty = 'true';
  panel.append(output);
  return panel;
}

function updateBackgroundOutput(taskId) {
  const job = (current?.backgroundTasks ?? []).find(candidate => candidate.task_id === taskId);
  if (!job) return;
  for (const output of document.querySelectorAll(`[data-bg-output="${CSS.escape(taskId)}"]`)) {
    const stick = output.scrollHeight - output.scrollTop - output.clientHeight < 40;
    output.textContent = job.output || '尚无输出';
    output.dataset.empty = job.output ? 'false' : 'true';
    if (stick) output.scrollTop = output.scrollHeight;
  }
}

function jobFocusKey(node) {
  const active = document.activeElement;
  return node.contains(active) ? active?.dataset?.jobFocus ?? active?.dataset?.bgFocus ?? null : null;
}

function restoreJobFocus(node, focusKey) {
  if (!focusKey) return;
  const target = [...node.querySelectorAll('[data-job-focus],[data-bg-focus]')].find(candidate =>
    (candidate.dataset.jobFocus ?? candidate.dataset.bgFocus) === focusKey);
  target?.focus({ preventScroll: true });
}

function updateBackgroundClock() {
  const live = current?.backgroundTasks ?? [];
  const views = document.querySelectorAll('.background-tasks-view');
  if (!live.length || !views.length) {
    if (backgroundClockTimer) { clearInterval(backgroundClockTimer); backgroundClockTimer = null; }
    return;
  }
  for (const job of live) {
    for (const cell of document.querySelectorAll(`[data-live="${CSS.escape(job.task_id)}"]`)) {
      cell.textContent = jobDuration(job, true);
    }
  }
  if (backgroundClockTimer) return;
  backgroundClockTimer = setInterval(() => {
    const jobs = current?.backgroundTasks ?? [];
    if (!jobs.length || !document.querySelector('.background-tasks-view')) {
      clearInterval(backgroundClockTimer); backgroundClockTimer = null; return;
    }
    for (const job of jobs) {
      for (const cell of document.querySelectorAll(`[data-live="${CSS.escape(job.task_id)}"]`)) {
        cell.textContent = jobDuration(job, true);
      }
    }
  }, 1000);
}

function backgroundTaskRows(tab) {
  const cleared = clearedJobsFor(current?.session?.id);
  const active = current?.backgroundTasks ?? [];
  const settled = (current?.settledBackgroundTasks ?? []).filter(job => !cleared.has(job.task_id));
  return selectBackgroundTasks({ active, settled, filter: tab.filter ?? 'all', cleared });
}

function backgroundDetailJob(tab) {
  if (!tab.taskId) return null;
  const all = [...(current?.backgroundTasks ?? []), ...(current?.settledBackgroundTasks ?? [])];
  return all.find(job => job.task_id === tab.taskId) ?? null;
}

function jobStopButton(job) {
  const stop = el('button', 'job-stop');
  stop.type = 'button';
  stop.dataset.bgFocus = `stop:${job.task_id}`;
  stop.disabled = pendingJobStops.has(job.task_id);
  const armed = jobsArmed === job.task_id;
  stop.classList.toggle('job-stop-armed', armed);
  stop.setAttribute('aria-label', armed ? `确认停止 ${jobCommand(job)}` : `停止 ${jobCommand(job)}`);
  stop.title = armed ? '再次按下确认停止' : '停止后台任务';
  stop.append(el('span', 'job-stop-glyph'));
  if (armed) stop.append(el('span', 'job-stop-label', '确认停止'));
  stop.addEventListener('click', event => { event.stopPropagation(); stopJob(job); });
  return stop;
}

function backgroundRow(job, active, tab, host) {
  const state = active
    ? { label: pendingJobStops.has(job.task_id) ? '正在停止' : '运行中', dot: 'running' }
    : settledJobState(job);
  const card = el('div', active ? 'job-live-card' : 'job-settled-card');
  const row = el('button', active ? 'job-row' : 'job-row job-row-settled');
  row.type = 'button';
  row.dataset.bgFocus = `row:${job.task_id}`;
  row.setAttribute('aria-label', `查看任务详情：${jobCommand(job)}`);
  const dot = el('span', 'header-state-dot');
  dot.dataset.state = state.dot;
  const main = el('span', 'job-main');
  const primary = el('span', 'job-primary');
  primary.append(el('span', 'job-label', jobCommand(job)));
  const secondary = el('span', 'job-secondary');
  secondary.append(el('span', 'job-kind', '命令'));
  secondary.append(el('span', 'job-status', state.label));
  const duration = el('span', 'job-duration', jobDuration(job, active));
  duration.dataset.live = job.task_id;
  secondary.append(duration);
  main.append(primary, secondary);
  row.append(dot, main, iconNode('chevronRight', { size: 12 }));
  row.addEventListener('click', () => {
    tab.taskId = job.task_id;
    persistRightbar();
    renderBackgroundTasksInto(host, tab);
  });
  card.append(row);
  if (active) card.append(jobStopButton(job));
  return card;
}

function backgroundListView(tab, host) {
  const list = el('div', 'background-task-list');
  const head = el('div', 'background-task-head');
  head.append(el('strong', 'background-task-title', '后台任务'));
  const filter = tab.filter ?? 'all';
  const filters = el('div', 'background-filters');
  filters.setAttribute('role', 'group');
  filters.setAttribute('aria-label', '按状态筛选后台任务');
  for (const item of BACKGROUND_FILTERS) {
    const button = el('button', 'background-filter', item.label);
    button.type = 'button';
    button.dataset.bgFocus = `filter:${item.id}`;
    button.setAttribute('aria-pressed', String(filter === item.id));
    button.addEventListener('click', () => {
      tab.filter = item.id;
      persistRightbar();
      renderBackgroundTasksInto(host, tab);
    });
    filters.append(button);
  }
  head.append(filters);
  list.append(head);
  const rows = backgroundTaskRows(tab);
  if (!rows.active.length && !rows.settled.length) {
    list.append(el('p', 'background-task-empty', filter === 'all' ? '暂无后台任务' : '当前筛选下没有任务'));
    return list;
  }
  for (const job of rows.active) list.append(backgroundRow(job, true, tab, host));
  if (rows.settled.length) {
    const settledHead = el('div', 'job-section-label job-settled-head');
    const toggle = el('button', 'job-section-toggle');
    toggle.type = 'button';
    toggle.dataset.bgFocus = 'settled-toggle';
    toggle.setAttribute('aria-expanded', String(settledOpen));
    toggle.append(iconNode('chevronDown', { size: 12, className: settledOpen ? 'job-chevron open' : 'job-chevron' }));
    toggle.append(el('span', undefined, `已结束 ${rows.settled.length}`));
    toggle.addEventListener('click', () => { settledOpen = !settledOpen; renderBackgroundTasksInto(host, tab); });
    const clear = el('button', 'job-section-clear', '清除');
    clear.type = 'button';
    clear.dataset.bgFocus = 'settled-clear';
    clear.addEventListener('click', () => {
      const cleared = clearedJobsFor(current?.session?.id);
      for (const job of current?.settledBackgroundTasks ?? []) cleared.add(job.task_id);
      renderHeader();
      if (summaryMode !== 'none') renderSummary();
      renderBackgroundTasksInto(host, tab);
    });
    settledHead.append(toggle, clear);
    list.append(settledHead);
    if (settledOpen) {
      for (const job of [...rows.settled].reverse()) list.append(backgroundRow(job, false, tab, host));
    }
  }
  return list;
}

function backgroundDetailView(tab, job, host) {
  const active = (current?.backgroundTasks ?? []).some(candidate => candidate.task_id === job.task_id);
  const state = active
    ? { label: pendingJobStops.has(job.task_id) ? '正在停止' : '运行中', dot: 'running' }
    : settledJobState(job);
  const view = el('div', 'background-task-detail');
  const head = el('div', 'background-detail-head');
  const back = el('button', 'background-detail-back');
  back.type = 'button';
  back.dataset.bgFocus = 'back';
  back.append(iconNode('chevronLeft', { size: 14 }), el('span', undefined, '返回列表'));
  back.addEventListener('click', () => {
    tab.taskId = null;
    persistRightbar();
    renderBackgroundTasksInto(host, tab);
  });
  const status = el('span', 'background-detail-status');
  const dot = el('span', 'header-state-dot');
  dot.dataset.state = state.dot;
  status.append(dot, el('span', undefined, state.label));
  head.append(back, status);
  view.append(head);
  view.append(el('div', 'background-detail-command', jobCommand(job)));
  const meta = el('div', 'background-detail-meta');
  const duration = el('span', 'job-duration', jobDuration(job, active));
  duration.dataset.live = job.task_id;
  meta.append(el('span', undefined, '耗时'), duration);
  if (!active && job.exit_code !== undefined && job.exit_code !== null) {
    meta.append(el('span', undefined, `退出码 ${job.exit_code}`));
  }
  view.append(meta);
  if (active) view.append(jobStopButton(job));
  view.append(jobPanel(job));
  return view;
}

function renderBackgroundTasksInto(host, tab) {
  if (!host) return;
  const focusKey = jobFocusKey(host);
  host.replaceChildren();
  const detail = backgroundDetailJob(tab);
  if (tab.taskId && !detail) {
    tab.taskId = null;
    persistRightbar();
  }
  host.append(detail ? backgroundDetailView(tab, detail, host) : backgroundListView(tab, host));
  restoreJobFocus(host, focusKey);
  if (host.isConnected) updateBackgroundClock();
}

function backgroundTasksView(tab) {
  const host = el('div', 'background-tasks-view');
  host.dataset.tabId = tab.id ?? '';
  renderBackgroundTasksInto(host, tab);
  return host;
}

function refreshBackgroundTab() {
  for (const host of document.querySelectorAll('.background-tasks-view')) {
    const tab = rightbarTabs[host.dataset.tabId];
    if (tab?.kind === 'background') renderBackgroundTasksInto(host, tab);
  }
  updateBackgroundClock();
}

function ensureHeaderActions() {
  const sessionActions = $('header-session-actions');
  const sideQuestionButton = iconButton('chat', '新建旁问', {
    size: 15, className: 'icon-button header-side-question', tooltip: '新建旁问',
  });
  sideQuestionButton.id = 'header-side-question';
  sideQuestionButton.addEventListener('click', () => { void openSideQuestionTab(); });
  sessionActions.append(sideQuestionButton);
  const sessionMenu = $('header-session-menu');
  if (sessionMenu && sessionMenu.dataset.bound !== 'true') {
    sessionMenu.dataset.bound = 'true';
    sessionMenu.addEventListener('click', () => openConversationMenu(sessionMenu));
  }
  installViewTabs();
  installGoalStatus();
  installConversationPlan();
}

/** One delegated handler owns both tabs. It survives any header re-render and
 * gives arrow/Home/End navigation the same activation path as a click. */
function installViewTabs() {
  const host = $('view-tabs');
  if (!host || host.dataset.bound === 'true') return;
  host.dataset.bound = 'true';
  const activate = view => {
    const next = view === 'trajectory' ? 'trajectory' : 'chat';
    if (!current || isHome()) return;
    const scroller = $('conversation-scroll');
    const previousScroll = scroller.scrollTop;
    if (next === activeView) {
      host.querySelector(`[data-view="${next}"]`)?.focus({ preventScroll: true });
      return;
    }
    activeView = next;
    renderHeader();
    renderConversation();
    renderTrajectory();
    if (next === 'chat') scroller.scrollTop = previousScroll;
    controls();
    host.querySelector(`[data-view="${next}"]`)?.focus({ preventScroll: true });
  };
  host.addEventListener('click', event => {
    const tab = event.target.closest('[data-view]');
    if (!tab) return;
    event.preventDefault();
    activate(tab.dataset.view);
  });
  host.addEventListener('keydown', event => {
    const tabs = [...host.querySelectorAll('[data-view]')];
    const at = tabs.indexOf(document.activeElement);
    if (at < 0) return;
    let next = null;
    if (event.key === 'ArrowRight') next = (at + 1) % tabs.length;
    else if (event.key === 'ArrowLeft') next = (at - 1 + tabs.length) % tabs.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = tabs.length - 1;
    else if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); activate(tabs[at].dataset.view); return; }
    else return;
    event.preventDefault();
    const tab = tabs[next];
    tab.focus();
    activate(tab.dataset.view);
  });
}

function feedbackCategories() {
  return ['任务结果', '指令理解与遵循', '产品功能与交互', '稳定性和速度', '资源使用与费用', '安全隐私与权限', '其他'];
}

function openFeedbackDialog(options = {}) {
  const presetCategory = typeof options?.category === 'string' ? options.category : null;
  const presetDetail = typeof options?.detail === 'string' ? options.detail : '';
  if (document.querySelector('.feedback-modal')) return;
  const overlay = el('div', 'feedback-overlay');
  overlay.setAttribute('role', 'presentation');
  const dialog = el('div', 'feedback-modal');
  dialog.setAttribute('role', 'dialog');
  dialog.setAttribute('aria-modal', 'true');
  dialog.setAttribute('aria-label', '准备反馈');
  const head = el('div', 'feedback-head');
  head.append(el('h2', undefined, '准备反馈'));
  const notice = el('p', undefined, '反馈通过 GitHub Issues 提交。下方内容将复制到剪贴板，再由你粘贴提交；不会自动上传对话日志。');
  const close = iconButton('close', '关闭反馈', { size: 16, tooltip: '关闭' });
  head.append(close);
  const chips = el('div', 'feedback-chips');
  const selected = new Set(presetCategory ? [presetCategory] : []);
  for (const category of feedbackCategories()) {
    const chip = el('button', 'feedback-chip', category);
    chip.type = 'button';
    chip.setAttribute('aria-pressed', String(selected.has(category)));
    chip.addEventListener('click', () => {
      if (selected.has(category)) selected.delete(category); else selected.add(category);
      chip.setAttribute('aria-pressed', String(selected.has(category)));
    });
    chips.append(chip);
  }
  const detail = el('textarea', 'feedback-detail');
  detail.rows = 5;
  detail.value = presetDetail;
  detail.placeholder = '描述问题现象、复现步骤和预期结果';
  detail.setAttribute('aria-label', '反馈详情');
  const submit = el('button', 'button primary feedback-submit', '复制反馈并打开 GitHub');
  submit.type = 'button';
  submit.addEventListener('click', () => action(async () => {
    const text = [...selected, detail.value.trim()].filter(Boolean).join('\n\n');
    if (text && !(await copyText(api, text))) return;
    await api.openExternal('https://github.com/dengmengmian/CodeLeveler/issues/new/choose');
  }));
  dialog.append(head, notice, chips, detail, submit);
  overlay.append(dialog);
  overlay.addEventListener('mousedown', event => { if (event.target === overlay) overlay.remove(); });
  close.addEventListener('click', () => overlay.remove());
  const onKey = event => {
    if (event.key === 'Escape') { overlay.remove(); document.removeEventListener('keydown', onKey, true); }
  };
  document.addEventListener('keydown', onKey, true);
  document.body.append(overlay);
  detail.focus();
}

/**
 * Scheduled-task cards open the automation page: definitions, runs and grants
 * live only there. The projection carries no definition id, so the page cannot
 * preselect a task without inventing one.
 */

function beginTitleEdit() {
  if (!current || loading || uncertain || titleEditing) return;
  titleEditing = true;
  const title = $('conversation-title');
  const input = el('input', 'title-input');
  const initial = botSessionTitle(current.session.title || current.session.goal) ?? '';
  input.value = initial;
  input.maxLength = 256;
  input.setAttribute('aria-label', '会话标题');
  title.replaceWith(input);
  input.focus();
  input.select();
  let finished = false;
  const finish = async commit => {
    if (finished) return;
    if (commit && !titleComposing && input.value.trim() !== initial) {
      try {
        const command = renameCommand(current?.session.id, input.value);
        await action(async () => {
          await deliver(command);
          await refreshMetadata();
          if ((current.session.title || current.session.goal) !== command.name) throw new Error('Runtime 尚未返回更新后的标题');
          await refreshTasks();
          toast('标题已更新', { tone: 'success', holdMs: 1600 });
        });
      } catch (error) { toast(error.message, { tone: 'error' }); }
    }
    finished = true;
    titleEditing = false;
    input.replaceWith(title);
    renderHeader();
  };
  input.addEventListener('compositionstart', () => { titleComposing = true; });
  input.addEventListener('compositionend', () => { titleComposing = false; });
  input.addEventListener('keydown', event => {
    if (event.isComposing) return;
    if (event.key === 'Enter') { event.preventDefault(); finish(true); }
    else if (event.key === 'Escape') { event.preventDefault(); finish(false); }
  });
  input.addEventListener('blur', () => { if (titleEditing) finish(false); });
}

function renderHeaderCrumbs(text) {
  const nav = $('header-crumbs');
  if (!nav) return;
  for (const node of [...nav.querySelectorAll('.header-crumb:not(#conversation-title), .agent-crumbs, .agent-crumb-back, .agent-sibling-button, .agent-crumb-separator')]) node.remove();
  const title = $('conversation-title');
  title.textContent = text;
  const controls = $('bot-controls');
  const drilldown = !!(agentDrilldown && current && agentDrilldown.parentSessionId === current.session.id);
  if (drilldown) {
    title.hidden = true;
    controls.hidden = true;
    controls.replaceChildren();
    const child = drilldownChild();
    const parentTitle = agentDrilldown.parentTitle || current.session.title || current.session.goal || '会话';
    const back = el('button', 'agent-crumb-back header-crumb');
    back.type = 'button';
    back.textContent = parentTitle;
    back.title = `返回父会话：${parentTitle}`;
    back.setAttribute('aria-label', `返回父会话 ${parentTitle}`);
    back.addEventListener('click', closeAgentDrilldown);
    const separator = el('span', 'agent-crumb-separator', '/');
    separator.setAttribute('aria-hidden', 'true');
    const siblings = current.children ?? [];
    const currentName = child ? (child.nickname || child.title || child.id) : '已不可用';
    const siblingButton = el('button', 'agent-sibling-button header-crumb-current');
    siblingButton.type = 'button';
    siblingButton.append(el('span', 'agent-sibling-name', currentName), iconNode('chevronDown', { size: 12 }));
    siblingButton.title = currentName;
    siblingButton.setAttribute('aria-haspopup', 'menu');
    siblingButton.setAttribute('aria-label', `切换同级子智能体，当前：${currentName}`);
    siblingButton.addEventListener('click', () => {
      if (!siblings.length) return;
      openMenu({
        anchor: siblingButton, width: 280,
        items: siblings.map(item => {
          const name = item.nickname || item.title || item.id;
          const settled = childIsSettled(item);
          return {
            label: name,
            icon: 'bot',
            badge: settled ? (item.ok === false ? '失败' : '已完成') : (item.phase || '运行中'),
            checked: item.id === agentDrilldown?.childId,
            onSelect: () => openAgentDrilldown(item.id),
          };
        }),
      });
    });
    nav.append(back, separator, siblingButton);
    return;
  }
  title.hidden = false;
  const binding = botNav.active();
  const owner = botNav.owner();
  const route = current && botReturn?.sessionId === current.session.id && botReturn.source === currentSource ? botReturn : null;
  controls.hidden = !!openingTask || (!owner && !route);
  const add = (id, icon, label, handler) => {
    const button = $(id) || iconButton(icon, label, { size: 15 });
    button.id = id;
    button.dataset.tooltip = label;
    button.setAttribute('aria-label', label);
    button.onclick = handler;
    return button;
  };
  const buttons = [];
  if (route?.origin || route?.view?.returnSession || route?.view?.view === 'needs' || route?.view?.view === 'tasks') {
    buttons.push(add('bot-back', 'arrowLeft', botText('返回', 'Back'), () => action(async () => {
      if (route.origin) {
        await openTask(route.origin);
        if (!selectedTask(route.origin)) return;
        if (route.origin.rightbarOpen) openRightbar(); else closeRightbar();
        // A successful history request may still be showing the loading row.
        // Restore only after the real transcript has a scroll range.
        if (current.historyPending) pendingReturnScroll = route.origin;
        else $('conversation-scroll').scrollTop = route.origin.scroll;
      } else if (route.view.returnSession) {
        const view = route.view;
        const restored = await openBotSession(view.returnSession, view.returnWorkspace, {
          label: route.label, view: { selectedBot: view.selectedBot }, shortcut: true,
          kind: view.returnWorkspaceKind, source: view.returnSource,
          valid: () => current?.session.id === route.sessionId,
        });
        if (restored) {
          if (route.parent?.sessionId === view.returnSession) {
            botReturn = route.parent;
            renderHeader();
          }
          botTasks.open(view);
        }
      } else openPage('bots', route.view);
    })));
  }
  if (owner) {
    const manage = view => botNav.manage({ selectedBot: owner.id, view });
    const edit = () => binding ? botNav.edit(binding.group) : manage('settings');
    const name = botNav.entryName(binding?.group || owner);
    const back = el('button', 'header-crumb bot-return', name);
    back.type = 'button';
    const project = current.session.repository;
    const managed = current.session.execution_workspace;
    const scope = project ? workspaceDisplayName(project)
      : managed || currentExecutionKind === 'managed' ? botText('会话工作目录', 'Session folder') : botText('无项目', 'No project');
    back.title = [name, project || managed || scope].join(' · ');
    back.onclick = edit;
    nav.insertBefore(back, title);
    const mode = { leader: botText('负责人协调', 'Leader'), collaborative: botText('自主协作', 'Collaborative'), manual: botText('手动指定', 'Manual') };
    title.textContent = binding ? binding.group.members.length + ' · ' + mode[binding.group.mode]
      : [scope, owner.lifecycle === 'paused' ? botText('已暂停', 'Paused')
        : current.status === 'running' ? botText('正在处理', 'Working')
        : current.approvals.length || current.clarifications.length ? botText('待我处理', 'Needs you') : ''].filter(Boolean).join(' · ');
    buttons.push(add('bot-tasks', 'list', botText('任务', 'Tasks'), () => botNav.manage({
      selectedBot: owner.id, view: 'tasks', groupId: binding?.group.id,
    })));
    if (!binding) buttons.push(add('bot-history', 'history', botText('历史会话', 'History'), () => manage('history')));
    buttons.push(add('bot-edit', 'settings', binding ? botText('群组设置', 'Group settings') : botText('管理助手', 'Manage assistant'), edit));
  }
  if (buttons.length !== controls.children.length || buttons.some((b, i) => b !== controls.children[i])) controls.replaceChildren(...buttons);
  title.className = 'header-crumb header-crumb-current';
  title.setAttribute('aria-current', 'page');
}

const GOAL_PHASE = {
  running: '执行中', queued: '待继续', waiting: '需要处理', budget: '预算停止',
  completed: '已完成', cancelled: '已取消', failed: '执行失败', unknown: '状态未知',
};

function currentGoalStatus() {
  if (openingTask || isHome() || !$('entry-page').hidden) return null;
  const { id, execution_task: execution, latest_turn_ordinal: turn } = current.session;
  const belongsToTurn = fact => fact?.goalId === execution?.goal_id
    && !(Number.isFinite(turn) && Number.isFinite(fact.turn) && turn > fact.turn);
  const stop = goalStops.get(id);
  return goalStatus(current, {
    connected: connectionUsable(connectionState),
    stop: stop && belongsToTurn(stop) ? goalContinuationStopLabel(stop.windows) : null,
    terminal: displayedGoalTerminal?.sessionId === id && belongsToTurn(displayedGoalTerminal) ? displayedGoalTerminal : null,
  });
}

function renderGoalStatus() {
  const bar = $('goal-status');
  const model = currentGoalStatus();
  bar.hidden = !model || !!agentDrilldown;
  if (!model || agentDrilldown) return;
  bar.dataset.phase = model.phase;
  const objective = $('goal-status-objective');
  const display = botMessageText(model.objective, botLocale());
  const title = botText('目标：', 'Goal · ') + display;
  if (objective.textContent !== title) objective.textContent = title;
  objective.title = display;
  const phase = $('goal-status-phase');
  if (phase.textContent !== GOAL_PHASE[model.phase]) phase.textContent = GOAL_PHASE[model.phase];
  phase.title = model.detail ?? '';
}

function installGoalStatus() {
  $('goal-status-icon').append(iconNode('compass', {size: 16}));
  const objective = $('goal-status-objective');
  objective.addEventListener('click', () => {
    const model = currentGoalStatus();
    if (!model) return;
    openPopover({anchor: objective, width: 360, render: node => {
      node.setAttribute('aria-label', '完整目标');
      const detail = el('div', 'goal-objective-detail', botMessageText(model.objective, botLocale()));
      detail.tabIndex = 0;
      node.append(el('div', 'header-popover-title', '完整目标'), detail);
    }});
  });
}

/** User-facing text for a structured live-switch rejection reason. */
function modelRejectionLabel(reason) {
  switch (reason) {
    case 'tool_calling_unsupported': return '所选模型不支持工具调用';
    case 'images_unsupported': return '所选模型无法接收当前对话中的图片';
    case 'profile_unavailable': return '无法解析所选模型的配置';
    case 'execution_overrides_unavailable': return '无法解析所选模型的执行配置';
    case 'context_window_insufficient': return '所选模型的上下文窗口无法安全容纳当前对话';
    default: return '本轮切换未生效';
  }
}

function renderHeader() {
  if (sideMode) return;
  publishMindspaceSession();
  paintSettingsRuntime();
  const home = isHome();
  const pageOpen = !$('entry-page').hidden;
  releaseSideChatOnOwnerChange();
  const drilldown = !!(agentDrilldown && current && agentDrilldown.parentSessionId === current.session.id);
  renderGoalStatus();
  document.body.classList.toggle('home', home && !pageOpen);
  document.body.classList.toggle('blank-session', home);
  $('conversation-header').hidden = pageOpen || (home && !(botReturn && current?.session.id === botReturn.sessionId));
  $('floating-right-toggle').hidden = !home || pageOpen || rightbarOpen;
  const tabs = $('view-tabs');
  if (tabs) {
    tabs.hidden = home || pageOpen || !current || drilldown;
    for (const tab of tabs.querySelectorAll('[data-view]')) {
      const selected = tab.dataset.view === activeView;
      tab.setAttribute('aria-selected', String(selected));
      tab.tabIndex = selected ? 0 : -1;
    }
  }
  if (!current) {
    if (!titleEditing) renderHeaderCrumbs('新建会话');
    $('conversation-status').textContent = '';
    updateSummaryButtons();
    renderOpenInAppControls();
    return;
  }
  if (!titleEditing) renderHeaderCrumbs(botSessionTitle(current.session.title || current.session.goal) || '新建会话');
  // The reference header carries no status sentence; runtime state is shown in
  // the transcript and the composer. Keep the element for assistive tech only,
  // except while authoritative state is being resynchronized: then the visible
  // header label distinguishes "syncing" from Running or a terminal outcome.
  $('conversation-status').textContent = openingTask ? '连接 Runtime…'
    : stateSyncing ? '正在同步状态…'
    : current.approvals.length || current.clarifications.length
    ? '等待你处理' : current.activity || LABELS[current.status] || current.status;
  $('conversation-status').dataset.tone = stateSyncing ? 'waiting'
    : current.status === 'failed' ? 'error'
    : current.status === 'running' ? 'active' : current.approvals.length || current.clarifications.length ? 'waiting' : '';
  $('conversation-status').hidden = !stateSyncing;
  const sideQuestionButton = $('header-side-question');
  if (sideQuestionButton) sideQuestionButton.hidden = home || pageOpen || !current;
  updateSummaryButtons();
  for (const id of ['header-mode-slot', 'header-session-actions', 'header-session-menu', 'open-in-app']) {
    const node = $(id);
    if (node) node.hidden = drilldown;
  }
  renderOpenInAppControls();
}

/* ---------------------------------------------------------- open in app */

function ensureOpenInApps() {
  if (openInAppState.loading || openInAppState.apps) return;
  openInAppState.loading = true;
  openInAppState.preferred ??= savedOpenApp();
  api.openInAppApps().then(apps => {
    openInAppState = { ...openInAppState, apps: Array.isArray(apps) ? apps : [], loading: false, error: null };
  }, error => {
    openInAppState = { ...openInAppState, apps: [], loading: false, error: error?.message ?? '无法获取应用列表' };
  }).finally(() => {
    renderOpenInAppControls();
    renderConversation();
    if (rightbarOpen) renderRightbar();
  });
}

function appLeading(app) {
  if (app?.icon) {
    const image = el('img', 'open-app-icon');
    image.src = app.icon;
    image.alt = '';
    image.width = 16;
    image.height = 16;
    return image;
  }
  return iconNode('external', { size: 14 });
}

async function openInApp(path, appId, { action = 'open', remember = false } = {}) {
  if (!path || (!appId && action !== 'default') || openInAppState.busy) return;
  openInAppState.busy = true;
  renderOpenInAppControls();
  renderConversation();
  if (rightbarOpen) renderRightbar();
  try {
    await api.openInApp({ path, appId, action, sessionId: current?.session.id ?? null });
    if (action === 'open' && remember) {
      openInAppState.preferred = appId;
      rememberOpenApp(appId);
    }
    renderOpenInAppControls();
    if (rightbarOpen) renderRightbar();
  } catch (error) {
    toast(action === 'reveal' ? '无法显示文件位置，请重试' : '打开失败，请重试', { tone: 'warning', holdMs: 3200 });
  } finally {
    openInAppState.busy = false;
    renderOpenInAppControls();
    renderConversation();
    if (rightbarOpen) renderRightbar();
  }
}

function openInAppMenu(anchor, path, kind) {
  ensureOpenInApps();
  const apps = openInAppState.apps ?? [];
  const preferred = apps.find(app => app.id === openInAppState.preferred)?.id ?? apps[0]?.id ?? null;
  const items = [];
  if (openInAppState.loading) items.push({ label: '正在读取应用…', disabled: true });
  else if (openInAppState.error) items.push({ label: '无法获取应用列表', disabled: true, title: openInAppState.error });
  else {
    for (const app of apps) {
      items.push({
        label: app.id === preferred ? `${app.name}（默认）` : app.name,
        image: app.icon ?? undefined,
        checked: app.id === preferred,
        onSelect: () => openInApp(path, app.id, { remember: kind === 'directory' }),
      });
    }
    if (kind === 'file') {
      items.push({ divider: true });
      items.push({ label: '使用系统默认应用', icon: 'external', onSelect: () => openInApp(path, null, { action: 'default' }) });
      items.push({ label: '显示文件位置', icon: 'folder', onSelect: () => openInApp(path, apps[0]?.id ?? 'finder', { action: 'reveal' }) });
    }
  }
  openMenu({ anchor, items, align: 'end', width: 220 });
}

function absoluteOpenPath(value) {
  if (!value) return null;
  if (value.startsWith('/') || value.startsWith('\\\\') || /^[A-Za-z]:[\\/]/.test(value)) return value;
  const root = sessionFileRoot();
  if (!root) return null;
  const separator = root.includes('\\') ? '\\' : '/';
  return `${root.replace(/[\\/]+$/, '')}${separator}${value.replace(/^[\\/]+/, '')}`;
}

function renderOpenInAppInto(host, value, kind) {
  if (!host) return;
  const path = absoluteOpenPath(value);
  if (!path) { host.hidden = true; host.replaceChildren(); return; }
  if (kind === 'file' && current?.session.execution_workspace && api.platform !== 'darwin') {
    host.hidden = false;
    const button = iconButton('external', '使用系统默认应用', { className: 'open-app-primary' });
    button.disabled = openInAppState.busy;
    button.addEventListener('click', () => openInApp(path, null, { action: 'default' }));
    host.replaceChildren(button);
    return;
  }
  ensureOpenInApps();
  host.hidden = false;
  host.replaceChildren();
  const apps = openInAppState.apps;
  if (!openInAppState.loading && apps && apps.length === 0) { host.hidden = true; return; }
  const preferred = apps?.find(app => app.id === openInAppState.preferred) ?? apps?.[0] ?? null;
  const primary = el('button', 'open-app-primary');
  primary.type = 'button';
  primary.disabled = openInAppState.loading || !!openInAppState.busy || !preferred;
  primary.setAttribute('aria-label', preferred ? `用 ${preferred.name} 打开` : '正在读取应用');
  primary.dataset.tooltip = preferred ? `用 ${preferred.name} 打开` : '正在读取应用';
  if (openInAppState.busy) primary.append(el('span', 'open-app-spinner'));
  else if (openInAppState.loading) primary.classList.add('loading');
  else primary.append(preferred ? appLeading(preferred) : iconNode('external', { size: 14 }));
  primary.addEventListener('click', () => {
    if (preferred) openInApp(path, preferred.id, { remember: kind === 'directory' });
  });
  host.append(primary);
  if ((apps?.length ?? 0) > 1 || kind === 'file') {
    const more = el('button', 'open-app-more');
    more.type = 'button';
    more.setAttribute('aria-label', '更多打开方式');
    more.setAttribute('aria-haspopup', 'menu');
    more.dataset.tooltip = '更多打开方式';
    more.append(iconNode('chevronDown', { size: 10 }));
    more.disabled = openInAppState.loading || !!openInAppState.busy;
    more.addEventListener('click', () => openInAppMenu(more, path, kind));
    host.append(more);
  }
}

function renderOpenInAppControls() {
  const host = $('open-in-app');
  if (agentDrilldown) { host.hidden = true; host.replaceChildren(); return; }
  renderFileDirectoryControl(host, current?.session);
}

function renderFileDirectoryControl(host, session) {
  if (!session?.execution_workspace) {
    renderOpenInAppInto(host, session?.repository, 'directory');
    return;
  }
  host.hidden = false;
  const button = iconButton('folderOpen', '打开输出文件夹', {
    className: 'open-app-primary',
    tooltip: '打开输出文件夹',
  });
  button.addEventListener('click', () => action(() => api.openManagedOutputs(session.id), {
    clearGlobal: false,
    onError: message => toast(message, { tone: 'error' }),
  }));
  host.replaceChildren(button);
}

/* --------------------------------------------------------------- composer */

function renderComposerDocks() {
  const host = $('composer-docks');
  if (!host) return;
  host.replaceChildren();
  queuedMessages = queuedMessages.filter(item => item.sessionId === current?.session.id);
  host.hidden = !queuedMessages.length;
  if (queuedMessages.length) {
    const dock = el('div', 'composer-dock queue-dock');
    const head = el('div', 'composer-dock-head');
    head.append(el('span', undefined, `待发送 ${queuedMessages.length}`));
    dock.append(head);
    for (const item of queuedMessages) {
      const row = el('div', 'composer-dock-row');
      row.append(el('span', 'composer-dock-text', item.content || `附件 × ${item.attachments.length}`));
      const remove = el('button', 'composer-dock-action', '移除');
      remove.type = 'button';
      remove.setAttribute('aria-label', '移除排队消息');
      remove.addEventListener('click', () => {
        queuedMessages = queuedMessages.filter(message => message.id !== item.id);
        renderComposerDocks();
      });
      row.append(remove);
      dock.append(row);
    }
    host.append(dock);
  }

}

async function flushQueuedMessage(attempt = 0) {
  if (!current || !queuedMessages.length) return;
  if (loading || ['running', 'waiting_user'].includes(current.status)) {
    if (attempt < 12) setTimeout(() => flushQueuedMessage(attempt + 1), 400);
    return;
  }
  const item = queuedMessages[0];
  if (item.sessionId !== current.session.id) return;
  try {
    await deliver({ type: 'submit_message', session_id: item.sessionId, content: item.content, attachments: item.attachments });
    queuedMessages.shift();
    renderComposerDocks();
  } catch (error) {
    toast(`排队消息未发送：${error.message}`, { tone: 'error', holdMs: 4000 });
  }
}

/** Keep one collaboration-mode control on the visible surface, including an
 *  empty Runtime session whose conversation header is still hidden. */
function placeModePicker() {
  const trigger = $('mode-picker');
  const headerSlot = $('header-mode-slot');
  const composerTools = document.querySelector('#composer-card .composer-tools');
  if (!trigger || !headerSlot || !composerTools) return;
  const target = isHome() ? composerTools : headerSlot;
  if (trigger.parentElement === target) return;
  if (target === headerSlot) headerSlot.append(trigger);
  else composerTools.insertBefore(trigger, $('permission-picker'));
}

function placeWorkspacePicker() {
  const trigger = $('workspace-picker');
  const homeSlot = $('home-context');
  const tools = document.querySelector('#composer-card .composer-tools');
  if (!trigger || !homeSlot || !tools) return;
  const identity = current?.session?.identity;
  const botSession = !!current && (identity?.kind === 'bot' || (!sideMode && botNav.isBotSession(current.session.id)));
  const fixed = sideMode && !!current;
  trigger.inert = fixed;
  const target = fixed || botSession ? tools : homeSlot;
  if (trigger.parentElement === target) return;
  if (target === tools) tools.insertBefore(trigger, $('attachment-add'));
  else homeSlot.append(trigger);
}

function renderComposerMeta() {
  const workspacePath = current?.session.repository || selection?.path || '';
  const managedWorkspace = current?.session.execution_workspace || (currentExecutionKind === 'managed' ? 'managed' : null);
  const workspace = $('workspace-picker');
  const botSession = !!current && botNav.isBotSession(current.session.id);
  workspace.replaceChildren(
    iconNode('folder', { size: 16 }),
    el('span', 'trigger-label', workspacePath ? workspaceDisplayName(workspacePath)
      : managedWorkspace ? '会话工作目录' : botSession ? '无项目' : '选择工作区'),
    iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
  );
  workspace.dataset.tooltip = workspacePath || managedWorkspace || (botSession ? '无项目 · 选择执行范围' : '选择或打开工作区');
  placeWorkspacePicker();
  const mode = current?.session.mode;
  const permission = $('permission-picker');
  permission.replaceChildren(
    iconNode(mode === 'full_access' ? 'shieldCheck' : 'shield', { size: 14 }),
    el('span', 'trigger-label', mode ? permissionLabel(mode) : '替我审批'),
    iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
  );
  const permissionText = mode ? permissionLabel(mode) : '替我审批';
  permission.dataset.tooltip = `访问模式：${permissionText}（仅影响 Agent，用户终端按系统用户权限运行）`;
  permission.setAttribute('aria-label', `访问模式，当前：${permissionText}`);
  // The execution mode is a Runtime fact for an existing session. Before one
  // exists this is only the pending choice the create request will state.
  // While a switch is in flight the trigger names the Runtime's value first,
  // so it never claims the new axis before the snapshot confirms it.
  const sessionAxis = current ? (current.session.collaboration ?? 'chat') : pendingCollaboration;
  const switching = !!current && collaborationSwitch?.sessionId === current.session.id
    && collaborationSwitch.target !== sessionAxis;
  const modeText = switching
    ? `${collaborationLabel(sessionAxis)} → ${collaborationLabel(collaborationSwitch.target)}`
    : collaborationLabel(sessionAxis);
  const modeTrigger = $('mode-picker');
  if (modeTrigger) {
    modeTrigger.replaceChildren(
      iconNode(collaborationIcon(sessionAxis), { size: 14 }),
      el('span', 'trigger-label', modeText),
      iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
    );
    modeTrigger.dataset.tooltip = current
      ? `执行模式：${collaborationLabel(sessionAxis)}（由 Runtime 确认${switching ? '，切换中' : ''}；只影响之后的回合）`
      : `新会话执行模式：${collaborationLabel(pendingCollaboration)}`;
    modeTrigger.setAttribute('aria-label', current ? `执行模式，当前：${collaborationLabel(sessionAxis)}` : `新会话执行模式，当前：${collaborationLabel(pendingCollaboration)}`);
  }
  // Before a session exists the composer shows the configured default until
  // the person picks another model; it is the same model the next session
  // will start on, not an invented choice. Inside a session it shows the
  // COMMITTED choice (`configured_model`), never the model a live turn is
  // still finishing on.
  const modelState = current ? sessionModelState(current.session) : null;
  const model = current ? modelState.configured : (pendingModel ?? providerState.data?.resolved_default_model ?? null);
  const modelText = modelLabel(model) || '请选择模型';
  $('model-picker').replaceChildren(
    el('span', 'trigger-label', modelText),
    iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
  );
  $('model-picker').dataset.tooltip = model
    ? `模型：${modelText} · 提供商：${model.provider}${current ? '' : '（新会话使用）'}${modelState?.waiting ? ' · 将在下一次模型请求时切换' : ''}${modelState?.rejected ? ` · 上一次切换未生效：${modelRejectionLabel(modelState.rejected.rejection)}` : ''}`
    : '选择模型';
  $('model-picker').setAttribute('aria-label', current ? `选择模型，当前：${modelText}` : `选择新会话模型，当前：${modelText}`);
  const running = ['running', 'waiting_user'].includes(current?.status);
  const action = running ? (settings.busySend === 'steer' ? '插入当前回合' : '排队发送') : '发送消息';
  $('send').dataset.tooltip = action;
  $('send').setAttribute('aria-label', action);
  placeModePicker();
}

/** The runtime's effective context usage: provider-anchored when present, otherwise the estimator. */
function contextEffectiveUsed(accounting) {
  const effective = accounting?.effective_input_tokens;
  return Number.isFinite(effective) && effective >= 0 ? effective : accounting?.used_tokens;
}

/** The effective input capacity is the denominator for context occupancy. */
function contextUtilizationPercent(accounting) {
  const used = contextEffectiveUsed(accounting);
  const capacity = accounting?.input_capacity_tokens;
  return Number.isFinite(used) && used >= 0 && Number.isFinite(capacity) && capacity > 0
    ? Math.min(100, Math.floor(used * 100 / capacity)) : null;
}

function paintContextSummary(node, accounting) {
  const percent = contextUtilizationPercent(accounting);
  const effectiveUsed = contextEffectiveUsed(accounting);
  const head = el('div', 'context-overview-head');
  head.append(el('strong', undefined, percent === null ? '上下文用量' : `上下文已用 ${percent}%`),
    el('span', undefined, `${formatTokenCount(effectiveUsed)} / ${formatTokenCount(accounting.input_capacity_tokens)}`));
  const parts = contextComposition(accounting);
  const bar = el('div', 'context-overview-bar');
  bar.setAttribute('aria-hidden', 'true');
  if (percent !== null) {
    const capacity = Math.max(accounting.input_capacity_tokens, effectiveUsed);
    for (const part of parts.length ? parts : [{ name: 'total', tokens: effectiveUsed }]) {
      const segment = el('span', 'context-overview-segment');
      segment.dataset.category = part.name;
      segment.style.width = `${part.tokens / capacity * 100}%`;
      bar.append(segment);
    }
  }
  const rows = tokenStatsRows(parts.map(({ label, tokens }) => [label, formatTokenCount(tokens)]), 'context-overview-rows');
  [...rows.children].forEach((row, index) => { row.dataset.category = parts[index].name; });
  const notes = [];
  if (accounting.token_count_kind === 'estimated') notes.push('Token 按估算显示');
  if (accounting.token_count_kind === 'mixed') notes.push('分类为估算');
  if (accounting.fold_state === 'soft') notes.push('达到软压缩阈值');
  if (accounting.fold_state === 'hard_required') notes.push('已达硬容量，需压缩');
  const fold = accounting.last_compaction;
  if (fold) {
    const trigger = fold.trigger === 'soft' ? ' · 软阈值触发'
      : fold.trigger === 'hard_required' ? ' · 硬容量触发' : '';
    notes.push(`最近压缩 ${formatTokenCount(fold.before_tokens)} → ${formatTokenCount(fold.after_tokens)} Token${trigger}`);
  }
  node.replaceChildren(head, ...(percent === null ? [] : [bar]), rows,
    ...notes.map(note => el('p', 'context-overview-note', note)));
}

function positionContextOverview() {
  const overview = $('context-overview');
  if (!overview) return;
  const anchor = $('context-occupancy').getBoundingClientRect();
  const width = overview.offsetWidth;
  overview.style.left = `${Math.max(16, Math.min(anchor.right - width, innerWidth - width - 16))}px`;
  overview.style.top = 'auto';
  overview.style.bottom = `${innerHeight - anchor.top + 5}px`;
}

function renderContextMeter() {
  const host = $('context-stats');
  if (!host) return;
  const accounting = openingTask ? null : current?.contextUsage;
  const popover = $('context-overview');
  if (popover && (!accounting || popover.dataset.owner !== current?.session.id)) closePopover();
  host.hidden = !current;
  host.querySelector('.activity-pill')?.remove();
  host.querySelector('.usage-pill')?.remove();
  if (current && !openingTask) {
    const activity = activityPill();
    host.prepend(...(activity ? [activity, usagePill()] : [usagePill()]));
  }
  let trigger = $('context-occupancy');
  if (!current || openingTask) trigger?.remove();
  else {
    if (!trigger) {
      trigger = el('button', 'context-pill context-occupancy');
      trigger.id = 'context-occupancy';
      trigger.type = 'button';
      trigger.setAttribute('aria-haspopup', 'dialog');
      trigger.setAttribute('aria-expanded', 'false');
      const ring = el('span', 'context-occupancy-ring');
      ring.setAttribute('aria-hidden', 'true');
      trigger.append(ring, el('span', 'context-compact'));
      trigger.addEventListener('click', () => {
        if (!current?.contextUsage) { openTokenStats('context'); return; }
        if ($('context-overview')) { closePopover(); return; }
        openPopover({ anchor: trigger, width: 282, align: 'end', className: 'context-overview', render: node => {
          node.id = 'context-overview';
          node.dataset.owner = current.session.id;
          node.setAttribute('aria-label', '上下文占用明细');
          const body = el('div', 'context-overview-body');
          paintContextSummary(body, current.contextUsage);
          const details = el('button', 'context-overview-details', '完整统计');
          details.type = 'button';
          details.addEventListener('click', () => {
            closePopover();
            trigger.focus({ preventScroll: true });
            openTokenStats('context');
          });
          node.append(body, details);
        } });
        positionContextOverview();
      });
      host.append(trigger);
    }
    const percent = contextUtilizationPercent(accounting);
    trigger.dataset.pressure = accounting?.pressure ?? '';
    trigger.querySelector('.context-occupancy-ring').style.setProperty('--occupied', `${percent ?? 0}%`);
    trigger.querySelector('.context-compact').textContent = percent === null ? '上下文 —' : `${percent}%`;
    trigger.setAttribute('aria-label', percent === null ? '上下文尚未统计，查看说明' : `上下文占用 ${percent}%，查看明细`);
    const body = $('context-overview')?.querySelector('.context-overview-body');
    if (body && accounting) {
      paintContextSummary(body, accounting);
      positionContextOverview();
    }
  }
  const dialog = $('token-stats-dialog');
  if (dialog?.open) {
    if (openingTask) dialog.close();
    else paintTokenStats(dialog);
  }
}

function refreshContextUsage() {
  if (!current) return;
  const sessionId = current.session.id;
  const queryId = crypto.randomUUID();
  api.deliver(commandEnvelope(sessionId, { type: 'query_context', session_id: sessionId, query_id: queryId }, current.session.last_sequence ?? 0))
    .then(result => { if (!result.ok) throw new Error(result.error.message); })
    .catch(() => { /* no accounting yet is not a visible failure */ });
}

let sessionUsageQuery = null;

function refreshSessionUsage() {
  if (!current || openingTask) return;
  const sessionId = current.session.id;
  const queryId = crypto.randomUUID();
  sessionUsageQuery = { sessionId, queryId };
  api.deliver(commandEnvelope(sessionId, {
    type: 'query_usage', session_id: sessionId, query_id: queryId, scope: 'session', utc_offset_minutes: 0,
  }, current.session.last_sequence ?? 0))
    .catch(() => { /* an unavailable report stays unknown */ });
}

/* ----------------------------------------------------------- goal budget */

// The runtime recomputes this from the durable progress ledger on every query.
// The renderer never adds token counts itself: it replaces the whole status, so
// a retry, a reconnect or a restart cannot double count.
let budgetQueryId = null;

function refreshBudget() {
  if (current?.session.collaboration !== 'goal' || openingTask) return;
  const sessionId = current.session.id;
  const queryId = crypto.randomUUID();
  budgetQueryId = queryId;
  api.deliver(commandEnvelope(sessionId, { type: 'query_budget', session_id: sessionId, query_id: queryId }, current.session.last_sequence ?? 0))
    .then(result => { if (!result.ok) throw new Error(result.error.message); })
    .catch(() => { /* an older runtime has no budget projection; it is not a visible failure */ });
}

let telemetryRefresh = null;

function refreshRunTelemetry() {
  clearTimeout(telemetryRefresh?.timer);
  telemetryRefresh = null;
  refreshSessionUsage();
  refreshBudget();
}

function scheduleRunTelemetry() {
  const sessionId = current?.session.id;
  if (!sessionId || openingTask || telemetryRefresh?.sessionId === sessionId) return;
  clearTimeout(telemetryRefresh?.timer);
  const timer = setTimeout(() => {
    telemetryRefresh = null;
    if (current?.session.id === sessionId) refreshRunTelemetry();
  }, 500);
  telemetryRefresh = { sessionId, timer };
}

function budgetTokenText(value) { return new Intl.NumberFormat('zh-CN').format(value ?? 0); }
function budgetCostText(micros) { return `$${((micros ?? 0) / 1_000_000).toFixed(4)}`; }
function budgetDurationText(ms) {
  const total = Math.max(0, Math.round((ms ?? 0) / 1000));
  if (total < 60) return `${total}秒`;
  const minutes = Math.floor(total / 60);
  if (minutes < 60) return `${minutes}分${String(total % 60).padStart(2, '0')}秒`;
  return `${Math.floor(minutes / 60)}小时${String(minutes % 60).padStart(2, '0')}分`;
}

function renderStartupRecovery() {
  const banner = $('recovery-banner');
  if (!banner) return;
  const problem = startupRecoveryProblem(startupRecovery);
  if (!problem) {
    banner.hidden = true;
    banner.replaceChildren();
    delete banner.dataset.tone;
    return;
  }
  banner.dataset.tone = problem.tone;
  banner.replaceChildren(el('span', 'connection-text', problem.text));
  banner.hidden = false;
}

function render() {
  if (!sideMode) {
    botNav.syncSession();
    renderSidebar();
    renderProviderSetup();
    renderHeader();
  }
  renderComposerMeta();
  renderComposerDocks();
  renderBtw();
  renderContextMeter();
  renderConversation();
  renderTrajectory();
  renderInteractions();
  renderRightbar();
  renderStartupRecovery();
  controls();
  layout();
  paintComposerCommand();
}

/* ---------------------------------------------------------- conversation */

// Stored images are content-addressed: a message or tool card names a hash,
// and the Runtime returns the bytes. Caching is per client and bounded; the
// image itself is never persisted in a tab record or localStorage.
const imageDataCache = new Map();
const IMAGE_DATA_CACHE_MAX = 48;
const LIGHTBOX_MIME = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp']);

function storedImageData(ref) {
  const sha256 = String(ref?.sha256 ?? '');
  if (!/^[a-f0-9]{64}$/.test(sha256)) return Promise.reject(new Error('图片引用无效'));
  const cached = imageDataCache.get(sha256);
  if (cached) return Promise.resolve(cached);
  return api.fetchImage(sha256).then(result => {
    const mime = String(result?.mime_type ?? '');
    const data = result?.data_base64;
    // A raster image is the only thing this surface renders; an HTML or SVG
    // payload would be active content, so it is refused rather than embedded.
    if (!LIGHTBOX_MIME.has(mime) || typeof data !== 'string' || !data) throw new Error('图片数据无效');
    const url = `data:${mime};base64,${data}`;
    if (imageDataCache.size >= IMAGE_DATA_CACHE_MAX) imageDataCache.delete(imageDataCache.keys().next().value);
    imageDataCache.set(sha256, url);
    return url;
  });
}

function imageCaption(ref, index, total) {
  const name = typeof ref?.name === 'string' && ref.name ? ref.name : `图片 ${index + 1}`;
  const size = ref?.width && ref?.height ? `${ref.width}×${ref.height}` : '';
  const suffix = total > 1 ? ` · ${index + 1}/${total}` : '';
  return size ? `${name} · ${size}${suffix}` : `${name}${suffix}`;
}

/** A small clickable thumbnail; the real bytes load lazily and a failure says
 *  so instead of drawing a tile that pretends to be the picture. */
function storedImageTile(ref, refs, index) {
  const tile = el('button', 'message-image-tile');
  tile.type = 'button';
  tile.dataset.sha256 = String(ref?.sha256 ?? '');
  tile.setAttribute('aria-label', imageCaption(ref, index, refs.length));
  tile.title = imageCaption(ref, index, refs.length);
  const placeholder = el('span', 'message-image-loading', '…');
  tile.append(placeholder);
  storedImageData(ref).then(url => {
    const image = el('img', 'message-image-thumb');
    image.src = url;
    image.alt = imageCaption(ref, index, refs.length);
    image.draggable = false;
    tile.replaceChildren(image);
    tile.classList.add('ready');
  }).catch(error => {
    tile.classList.add('unavailable');
    tile.replaceChildren(iconNode('image', { size: 18 }), el('span', 'message-image-unavailable', '图片不可用'));
    tile.title = `图片不可用：${error?.message ?? '文件缺失'}`;
  });
  tile.addEventListener('click', event => {
    event.preventDefault();
    event.stopPropagation();
    openImageLightbox(refs, index);
  });
  return tile;
}

/** A bounded strip (at most four tiles plus a +N remainder). */
function storedImageStrip(refs, className = 'message-images') {
  const row = el('div', className);
  row.classList.toggle('single', refs.length === 1);
  for (let index = 0; index < Math.min(refs.length, 4); index += 1) {
    row.append(storedImageTile(refs[index], refs, index));
  }
  if (refs.length > 4) row.append(el('span', 'message-image-more', `+${refs.length - 4}`));
  return row;
}

/** A lightbox for one stored image or a set. It lives only while open and is
 *  never written to the persisted rightbar state. */
function openImageLightbox(refs, start = 0) {
  document.querySelector('#image-lightbox')?.remove();
  let index = Math.max(0, Math.min(start, refs.length - 1));
  const dialog = el('dialog', 'modal image-lightbox');
  dialog.id = 'image-lightbox';
  const card = el('div', 'modal-card image-lightbox-card');
  const head = el('div', 'modal-head');
  const title = el('strong', undefined, '图片');
  const close = iconButton('close', '关闭图片查看器');
  close.classList.add('modal-close');
  head.append(title, close);
  const body = el('div', 'image-lightbox-body');
  const image = el('img', 'image-lightbox-image');
  image.alt = '';
  const loading = el('div', 'image-lightbox-state', '正在读取图片…');
  body.append(loading, image);
  const meta = el('div', 'image-lightbox-meta');
  const actions = el('div', 'modal-actions');
  const prev = el('button', 'button secondary small', '上一张');
  prev.type = 'button';
  const next = el('button', 'button secondary small', '下一张');
  next.type = 'button';
  const done = el('button', 'button primary small', '关闭');
  done.type = 'button';
  actions.append(prev, next, done);
  card.append(head, body, meta, actions);
  dialog.append(card);
  document.body.append(dialog);
  const render = () => {
    const ref = refs[index];
    title.textContent = imageCaption(ref, index, refs.length);
    meta.textContent = ref?.mime_type ? `${ref.mime_type}${ref?.sha256 ? ` · ${String(ref.sha256).slice(0, 12)}…` : ''}` : '';
    prev.disabled = refs.length < 2;
    next.disabled = refs.length < 2;
    loading.hidden = false;
    loading.textContent = '正在读取图片…';
    image.removeAttribute('src');
    image.hidden = true;
    storedImageData(ref).then(url => {
      image.src = url;
      image.hidden = false;
      loading.hidden = true;
    }).catch(error => {
      loading.hidden = false;
      loading.textContent = `图片不可用：${error?.message ?? '文件缺失'}`;
    });
  };
  const step = delta => { index = (index + delta + refs.length) % refs.length; render(); };
  prev.addEventListener('click', () => step(-1));
  next.addEventListener('click', () => step(1));
  close.addEventListener('click', () => dialog.close());
  done.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => dialog.remove());
  dialog.addEventListener('keydown', event => {
    if (event.key === 'ArrowLeft') { event.preventDefault(); step(-1); }
    if (event.key === 'ArrowRight') { event.preventDefault(); step(1); }
  });
  render();
  dialog.showModal();
  done.focus();
}

function clarificationAnswerNode(existing, item) {
  const key = `clarification:${item.toolId}`;
  let row = existing.get(key);
  if (!row) {
    row = el('article', 'message user flow-turn clarification-answer');
    row.dataset.key = key;
    row.dataset.toolId = item.toolId;
    const bubble = el('div', 'bubble clarification-answer-bubble');
    bubble.append(el('div', 'clarification-answer-question'), el('div', 'clarification-answer-reply'));
    row.append(bubble);
  }
  const signature = JSON.stringify([item.question, item.answer]);
  if (row.dataset.signature !== signature) {
    row.dataset.signature = signature;
    row.querySelector('.clarification-answer-question').textContent = item.question;
    row.querySelector('.clarification-answer-reply').textContent = item.answer;
  }
  return row;
}

function userMessageNode(existing, message) {
  const key = `message:${message.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('article', 'message user');
    row.dataset.key = key;
    row.dataset.messageId = message.id;
    row.append(el('div', 'bubble'), el('div', 'message-actions'));
  }
  const bubble = row.querySelector('.bubble');
  const displayText = sideMode ? displaySideMessage(message.text) : message.text;
  const span = composerCommandSpan(message.text, commandCatalog());
  const inBot = !span && message.text.startsWith('[') && botNav.isBotSession(current.session.id);
  const source = span ? `${message.text}\0${span.token}\0${span.enabled}`
    : inBot ? botLocale() + '\0' + message.text : `${displayText}\0${message.text}`;
  if (renderedSources.get(bubble) !== source) {
    renderedSources.set(bubble, source);
    bubble.classList.toggle('markdown', !span);
    // Typed line breaks are kept: a user's single newline is a line break.
    if (!span) {
      const notice = botNotice(message.text, inBot);
      const display = inBot ? botMessageText(message.text, botLocale()) : displayText;
      if (notice) bubble.replaceChildren();
      else renderMarkdown(bubble, display, { onLink: openMessageLink, breaks: true });
      if (notice || (!sideMode && display !== message.text)) {
        const details = el('details', 'bot-notice');
        const title = notice ? botText('Worker 协作记录', 'Worker coordination') : botText('查看原文', 'Original message');
        details.append(el('summary', '', title), el('pre', '', message.text));
        bubble.append(details);
      }
    } else {
      bubble.replaceChildren();
      if (span.before) bubble.append(span.before);
      bubble.append(el('span', 'slash-token', span.token));
      if (span.after) bubble.append(span.after);
    }
  }
  decorateMessageActions(row, message);
  const images = Number(message.images ?? 0);
  const refs = Array.isArray(message.image_refs) ? message.image_refs : [];
  const signature = `${images}:${refs.map(ref => String(ref?.sha256 ?? '')).join(',')}`;
  let imageRow = row.querySelector('.message-images');
  if (images > 0 && !imageRow) {
    imageRow = el('div', 'message-images');
    row.querySelector('.bubble').after(imageRow);
  }
  if (imageRow && imageRow.dataset.signature !== signature) {
    imageRow.dataset.signature = signature;
    imageRow.replaceChildren();
    if (refs.length > 0) {
      // The runtime persisted the stored image for this message, so the
      // thumbnail is the real picture and opens at full size.
      const strip = storedImageStrip(refs);
      strip.dataset.signature = signature;
      imageRow.replaceWith(strip);
      imageRow = strip;
    } else {
      // A legacy row carries only a count: the bytes were never stored in a
      // form this client can read, and pretending otherwise would fake the
      // person's own history.
      imageRow.classList.toggle('single', images === 1);
      for (let index = 0; index < Math.min(images, 4); index += 1) {
        const tile = el('span', 'message-image-tile unavailable');
        tile.setAttribute('aria-label', `图片 ${index + 1}：历史消息只保存了数量，原始图片不可用`);
        tile.title = '历史消息只保存了数量，原始图片不可用';
        tile.append(iconNode('image', { size: images === 1 ? 28 : 18 }), el('span', 'message-image-unavailable', '图片不可用'));
        imageRow.append(tile);
      }
      if (images > 4) imageRow.append(el('span', 'message-image-more', `+${images - 4}`));
    }
  }
  if (images <= 0 && imageRow) imageRow.remove();
  renderUserExtras(row, message);
  return row;
}

/** One assistant message: interim narration and the committed answer share the
 * same node so a completed turn changes its weight without re-creating a row.
 * The classification itself comes from `conversationItems`, never from prose. */
function assistantTextNode(existing, item) {
  const message = item.message;
  const key = `message:${message.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('article', 'message assistant');
    row.dataset.key = key;
    row.dataset.messageId = message.id;
    row.append(el('div', 'markdown'), el('div', 'message-actions'));
  }
  row.classList.toggle('narration', item.kind === 'narration');
  row.classList.toggle('final', item.kind === 'final');
  row.classList.toggle('streaming', !!item.streaming);
  const body = row.querySelector('.markdown');
  const filePaths = new Set(item.filePaths ?? []);
  const source = JSON.stringify([item.text, [...filePaths]]);
  if (renderedSources.get(body) !== source) {
    renderedSources.set(body, source);
    renderMarkdown(body, item.text, { onLink: openMessageLink, filePaths });
    for (const reference of body.querySelectorAll('.markdown-file-link')) reference.prepend(fileIcon(reference.title.split('#')[0]));
    addCodeActions(body);
  }
  decorateMessageActions(row, message, item.terminal);
  return row;
}

/** Runtime-authored rows sit on the transcript but never look like the person
 * speaking, and a compaction summary is never the model's answer. */
function runtimeNoticeNode(existing, item) {
  const key = `message:${item.message.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('section', 'message notice');
    row.dataset.key = key;
    row.dataset.messageId = item.message.id;
    row.append(el('span', 'notice-pill'), el('span', 'notice-text'));
  }
  row.classList.toggle('summary-notice', item.kind === 'summary');
  row.querySelector('.notice-pill').textContent = item.kind === 'summary' ? '上下文摘要' : item.label;
  row.querySelector('.notice-text').textContent = item.text;
  renderRecapDetail(row, item);
  return row;
}

/**
 * The runtime's own recap facts beyond display_summary: the plan steps the
 * model declared complete and why the window stopped. Older runtimes omit
 * both fields; the row then stays the plain summary it always was.
 */
function renderRecapDetail(row, item) {
  const recap = item.message.noticeKind === 'goal_recap' ? item.message.recap : null;
  const detail = recapDetail(recap);
  let toggle = row.querySelector('.recap-toggle');
  let body = row.querySelector('.recap-detail');
  if (!detail.steps.length && !detail.stop) {
    toggle?.remove();
    body?.remove();
    return;
  }
  if (!toggle) {
    toggle = el('button', 'recap-toggle', '详情');
    toggle.type = 'button';
    toggle.setAttribute('aria-expanded', 'false');
    row.append(toggle);
  }
  if (!body) {
    body = el('div', 'recap-detail');
    body.hidden = true;
    row.append(body);
  }
  toggle.onclick = () => {
    body.hidden = !body.hidden;
    toggle.setAttribute('aria-expanded', String(!body.hidden));
    toggle.textContent = body.hidden ? '详情' : '收起';
  };
  body.replaceChildren();
  if (detail.steps.length) {
    body.append(el('div', 'recap-section', '已完成步骤（模型声明）'));
    for (const step of detail.steps) body.append(el('div', 'recap-step', `✓ ${step}`));
  }
  if (detail.stop) {
    body.append(el('div', 'recap-section', '停止原因'));
    body.append(el('div', 'recap-stop-text', detail.stop));
  }
}

function renderUserExtras(row, message) {
  const files = Array.isArray(message.files) ? message.files : [];
  const references = Array.isArray(message.references) ? message.references : [];
  const secretTokens = secretReferences(String(message.text ?? ''));
  const signature = JSON.stringify([files, references, secretTokens]);
  let extras = row.querySelector('.user-extras');
  if (!extras) {
    extras = el('div', 'user-extras');
    row.append(extras);
  }
  if (extras.dataset.signature === signature) return;
  extras.dataset.signature = signature;
  extras.replaceChildren();
  for (const file of files) {
    const card = el('div', 'message-file-card');
    const name = String(file?.name ?? file?.path ?? '附件');
    const extension = name.includes('.') ? name.split('.').pop().slice(0, 8).toUpperCase() : '';
    const size = Number(file?.size_bytes ?? 0);
    card.title = name;
    card.append(
      iconNode('fileText', { size: 22 }),
      el('span', 'message-file-body', `${name}`),
      el('span', 'message-file-meta', [extension, size ? `${Math.max(1, Math.round(size / 1024))} KB` : ''].filter(Boolean).join(' · ')),
    );
    extras.append(card);
  }
  if (references.length) {
    const chips = el('div', 'message-refs');
    for (const reference of references) {
      const label = String(reference?.label ?? reference?.path ?? reference?.name ?? '引用');
      chips.append(el('span', 'message-ref-chip', label));
    }
    extras.append(chips);
  }
  if (secretTokens.length) {
    const row = el('div', 'secret-revoke-row');
    for (const reference of secretTokens) {
      const stateKey = `${message.id ?? ''}:${reference}`;
      const already = requestedRevokes.has(stateKey);
      const button = el('button', 'secret-revoke', already ? '已请求撤销' : `撤销凭据 ${reference.slice(0, 12)}…`);
      button.type = 'button';
      button.disabled = already;
      button.title = '撤销后该引用立即失效；已写入 .env 的内容不受影响';
      button.addEventListener('click', () => action(async () => {
        const ok = await confirmDialog({
          title: '撤销凭据？',
          body: '撤销后，该引用立即失效；已写入 .env 的内容不受影响。',
          confirm: '撤销',
          danger: true,
        });
        if (!ok) return;
        await deliver({ type: 'revoke_secret', session_id: current.session.id, secret_ref: reference });
        requestedRevokes.add(stateKey);
        // The Runtime's own notification reports whether anything was revoked;
        // this row only records that the request was sent.
        renderConversation();
      }));
      row.append(button);
    }
    extras.append(row);
  }
}

function decorateMessageActions(row, message, terminal = null) {
  let actions = row.querySelector('.message-actions');
  if (!actions) { actions = el('div', 'message-actions'); row.append(actions); }
  const time = messageTime(message);
  const signature = JSON.stringify([message.id, message.text, time, terminal?.usage, terminal?.elapsedMs]);
  if (actions.dataset.for === signature) return;
  actions.dataset.for = signature;
  const copy = el('button', 'message-copy');
  copy.type = 'button';
  copy.setAttribute('aria-label', '复制消息');
  copy.dataset.tooltip = '复制';
  copy.append(iconNode('copy', { size: 15 }));
  copy.addEventListener('click', async () => {
    const ok = await copyText(api, message.text, { quiet: true, showFailure: true });
    copy.replaceChildren(iconNode(ok ? 'check' : 'copy', { size: 15 }));
    setTimeout(() => copy.replaceChildren(iconNode('copy', { size: 15 })), 1000);
  });
  const branch = el('button', 'message-copy branch-action');
  branch.type = 'button';
  branch.setAttribute('aria-label', '从当前会话分叉');
  branch.dataset.tooltip = '从当前会话分叉（Runtime 为会话级）';
  branch.append(iconNode('fork', { size: 15 }));
  branch.addEventListener('click', () => {
    const task = tasks.find(selectedTask);
    if (task) action(() => forkTask(task));
    else toast('当前会话尚未进入任务列表', { tone: 'info', holdMs: 2200 });
  });
  const discuss = el('button', 'message-copy message-side-question');
  discuss.type = 'button';
  discuss.setAttribute('aria-label', '在旁问中讨论');
  discuss.dataset.tooltip = '在旁问中讨论';
  discuss.append(iconNode('chat', { size: 15 }));
  discuss.addEventListener('click', () => { void openSideQuestionTab(message); });
  const childContext = !!agentDrilldown;
  actions.replaceChildren(copy, ...(sideMode || childContext ? [] : [discuss]), ...(childContext ? [] : [branch]));
  if (messageKind(message) === 'assistant') {
    const good = el('button', 'message-copy');
    good.type = 'button';
    good.setAttribute('aria-label', '好的回答');
    good.dataset.tooltip = '好的回答';
    good.append(iconNode('thumbUp', { size: 15 }));
    good.addEventListener('click', () => openFeedbackDialog({ category: '任务结果', detail: '好的回答：' }));
    const bad = el('button', 'message-copy');
    bad.type = 'button';
    bad.setAttribute('aria-label', '有问题的回答');
    bad.dataset.tooltip = '有问题的回答';
    bad.append(iconNode('thumbDown', { size: 15 }));
    bad.addEventListener('click', () => openFeedbackDialog({ category: '任务结果', detail: '有问题的回答：' }));
    const toParent = sideMode ? el('button', 'message-copy side-chat-to-parent') : null;
    if (toParent) {
      toParent.type = 'button';
      toParent.setAttribute('aria-label', '发送到主会话');
      toParent.dataset.tooltip = '发送到主会话';
      toParent.append(iconNode('arrowUp', { size: 15 }));
      toParent.addEventListener('click', () => openSideParentPreview(String(message.text ?? '')));
    }
    actions.replaceChildren(copy, ...(toParent ? [toParent] : childContext ? [] : [discuss]), good, bad, ...(childContext ? [] : [branch]));
  }
  if (terminal?.usage) {
    const usage = terminal.usage;
    const total = usage.input_tokens + usage.output_tokens;
    const count = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 }).format(total);
    const button = el('button', 'message-usage');
    button.type = 'button';
    button.append(iconNode('layers', { size: 13 }), el('span', undefined, `用量 ${count} tok`));
    button.setAttribute('aria-label', '查看本轮 Token 用量');
    button.addEventListener('click', () => openTurnUsage(usage));
    actions.append(button);
  }
  const elapsed = elapsedLabel(terminal?.elapsedMs);
  if (elapsed && !time) actions.append(el('span', 'message-elapsed', `用时 ${elapsed}`));
  if (time) {
    const stamp = el('time', 'message-time', new Date(time).toLocaleString('zh-CN', { month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false }));
    stamp.title = new Date(time).toLocaleString('zh-CN', { year:'numeric', month:'long', day:'numeric', hour:'2-digit', minute:'2-digit', hour12:false });
    stamp.dateTime = time;
    if (messageKind(message) === 'user') actions.prepend(stamp);
    else actions.append(stamp);
  }
}

function openSideParentPreview(text = '') {
  if (!sideMode || !current) return;
  if (document.querySelector('dialog.side-chat-parent-preview')) return;
  const dialog = el('dialog', 'modal side-chat-parent-preview');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '发送到主会话'));
  const close = iconButton('close', '关闭', { size: 16, tooltip: '关闭' });
  head.append(close);
  const hint = el('p', 'confirm-body', '确认前可编辑内容；发送后会进入主会话，可能影响主任务。');
  const input = el('textarea', 'side-chat-parent-preview-input');
  input.rows = 4;
  input.value = String(text ?? '').trim();
  input.placeholder = '输入或编辑要发送到主会话的内容';
  input.setAttribute('aria-label', '发送到主会话内容');
  const error = el('p', 'composer-error', '');
  error.hidden = true;
  error.setAttribute('role', 'alert');
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  const confirm = el('button', 'button primary side-chat-parent-preview-confirm', '确认发送到主会话');
  confirm.type = 'button';
  actions.append(cancel, confirm);
  card.append(head, hint, input, error, actions);
  dialog.append(card);
  let sending = false;
  const closeDialog = () => dialog.close();
  close.addEventListener('click', closeDialog);
  cancel.addEventListener('click', closeDialog);
  confirm.addEventListener('click', async () => {
    if (sending) return;
    const value = input.value.trim();
    if (!value) { error.textContent = '请输入要发送到主会话的内容'; error.hidden = false; input.focus(); return; }
    sending = true;
    confirm.disabled = true;
    cancel.disabled = true;
    error.hidden = true;
    try {
      await api.forwardToParent(value);
      dialog.close();
      toast('已发送到主会话', { tone: 'success', holdMs: 2200 });
    } catch (failure) {
      sending = false;
      confirm.disabled = false;
      cancel.disabled = false;
      error.textContent = failure?.message ?? '发送到主会话失败';
      error.hidden = false;
    }
  });
  dialog.addEventListener('cancel', event => { event.preventDefault(); if (!sending) closeDialog(); }, { once: true });
  dialog.addEventListener('close', () => {
    dialog.remove();
    if (document.activeElement === document.body) $('message')?.focus();
    window.dispatchEvent(new Event('ui-overlay-change'));
  }, { once: true });
  document.body.append(dialog);
  dialog.showModal();
  window.dispatchEvent(new Event('ui-overlay-change'));
  input.focus();
  input.select();
}

function openTurnUsage(usage) {
  const anchor = document.activeElement;
  const dialog = el('dialog', 'modal turn-usage-dialog');
  const card = el('div', 'modal-card');
  const head = el('header', 'modal-head');
  const title = el('h2', undefined, '本轮 Token 用量');
  title.id = 'turn-usage-title';
  dialog.setAttribute('aria-labelledby', title.id);
  const close = iconButton('close', '关闭本轮用量', { size: 16 });
  close.addEventListener('click', () => dialog.close());
  head.append(title, close);
  const format = value => value == null ? '未报告' : formatTokenCount(value);
  const rows = [['输入', format(usage.input_tokens)], ['输出', format(usage.output_tokens)], ['缓存读', format(usage.cached_input_tokens)]];
  if (usage.unmeasured_requests) rows.push(['未报告用量的请求', String(usage.unmeasured_requests)]);
  card.append(head, tokenStatsRows(rows));
  dialog.append(card);
  dialog.addEventListener('close', () => {
    dialog.remove();
    if (anchor?.isConnected) anchor.focus();
    window.dispatchEvent(new Event('ui-overlay-change'));
  }, { once: true });
  document.body.append(dialog);
  dialog.showModal();
  window.dispatchEvent(new Event('ui-overlay-change'));
}

function addCodeActions(body) {
  for (const pre of body.querySelectorAll('pre')) {
    if (pre.querySelector('.code-banner')) continue;
    const code = pre.querySelector('code');
    if (!code) continue;
    const banner = el('div', 'code-banner');
    banner.dataset.uiAction = 'true';
    banner.append(el('span', undefined, '代码'));
    const wrap = el('button', 'code-copy');
    wrap.type = 'button';
    wrap.dataset.uiAction = 'true';
    wrap.setAttribute('aria-label', '自动换行');
    wrap.setAttribute('aria-pressed', 'false');
    wrap.append(iconNode('wrap', { size: 14 }));
    wrap.addEventListener('click', () => {
      const on = !pre.classList.contains('wrap');
      pre.classList.toggle('wrap', on);
      wrap.setAttribute('aria-pressed', String(on));
    });
    banner.append(wrap);
    const button = el('button', 'code-copy');
    button.type = 'button';
    button.dataset.uiAction = 'true';
    button.setAttribute('aria-label', '复制代码');
    button.append(iconNode('copy', { size: 14 }));
    button.addEventListener('click', async () => {
      await copyText(api, code.textContent, { quiet: true, showFailure: true });
      button.replaceChildren(iconNode('check', { size: 14 }));
      setTimeout(() => button.replaceChildren(iconNode('copy', { size: 14 })), 1000);
    });
    banner.append(button);
    pre.prepend(banner);
  }
}

function liveThoughtNode(existing, text, showElapsed) {
  let node = existing.get('thought:live');
  if (!node) {
    node = el('div', 'thought-row thought-live');
    node.dataset.key = 'thought:live';
    const head = el('div', 'thought-summary');
    head.append(
      el('span', 'running-dot'),
      el('span', 'thought-label', '正在分析请求'),
      el('span', 'thought-preview'),
      el('span', 'thought-elapsed'),
    );
    node.append(head);
  }
  // The live row is one line of activity, not the analysis transcript: the
  // latest reasoning line is the signal, and the settled Thought keeps the body.
  const latest = text.split('\n').map(line => line.trim()).filter(Boolean).at(-1) ?? '';
  node.querySelector('.thought-preview').textContent = latest;
  node.querySelector('.thought-elapsed').hidden = !showElapsed;
  return node;
}

function toolKind(name) {
  const value = String(name ?? '').toLowerCase();
  if (value.startsWith('mcp__')) return 'mcp';
  if (/bash|shell|command|run_command|exec|terminal/.test(value)) return 'command';
  if (/read|cat|view/.test(value)) return 'read';
  if (/write|edit|patch/.test(value)) return 'edit';
  if (/web_(search|fetch)|fetch_web|search_web/.test(value)) return 'web';
  if (/grep|search|find|glob|list/.test(value)) return 'search';
  if (/subagent|delegate/.test(value)) return 'subagent';
  if (/^job_|background_task/.test(value)) return 'job';
  if (/goal/.test(value)) return 'goal';
  if (/todo|plan/.test(value)) return 'todo';
  if (/present|deliver/.test(value)) return 'deliver';
  return 'generic';
}

function toolArgs(tool) {
  if (tool?.arguments && typeof tool.arguments === 'object') return tool.arguments;
  if (typeof tool?.arguments !== 'string' || !tool.arguments.trim()) return null;
  try { return JSON.parse(tool.arguments); } catch { return null; }
}

function toolCopyButton(text) {
  const button = el('button', 'tool-copy');
  button.type = 'button';
  button.setAttribute('aria-label', '复制');
  button.dataset.tooltip = '复制';
  button.append(iconNode('copy', { size: 14 }));
  button.addEventListener('click', async () => {
    const ok = await copyText(api, text, { quiet: true, showFailure: true });
    button.replaceChildren(iconNode(ok ? 'check' : 'copy', { size: 14 }));
    setTimeout(() => button.replaceChildren(iconNode('copy', { size: 14 })), 1000);
  });
  return button;
}

function toolIconName(tool) {
  const name = String(tool.name ?? '').toLowerCase();
  if (name.startsWith('mcp__')) return 'plugins';
  if (/bash|shell|command|run/.test(name)) return 'terminal';
  if (/read|cat|open|view/.test(name)) return 'eye';
  if (/write|edit|patch/.test(name)) return 'edit';
  if (/grep|search|find|glob|list/.test(name)) return 'search';
  if (/web/.test(name)) return 'globe';
  if (/todo/.test(name)) return 'list';
  if (/subagent|agent/.test(name)) return 'bot';
  if (/browser/.test(name)) return 'globe';
  return 'wrench';
}

function liveToolElapsed(id) {
  const start = current?.liveToolClocks?.get(id);
  return start === undefined ? '' : `${Math.max(0, Math.floor((performance.now() - start) / 1000))}s`;
}

function setToolDuration(node, activeId, settled = '') {
  if (activeId) node.dataset.liveToolClock = activeId;
  else delete node.dataset.liveToolClock;
  node.textContent = activeId ? liveToolElapsed(activeId) : settled;
}

function observeLiveToolClock(event) {
  if (event.type === 'tool_call_started' && !current.approvals.some(item => item.call_id === event.id)) {
    const clocks = current.liveToolClocks ??= new Map();
    if (!clocks.has(event.id)) clocks.set(event.id, performance.now());
  } else if (event.type === 'tool_call_completed') {
    current.liveToolClocks?.delete(event.id);
  } else if (event.type === 'approval_requested') {
    current.liveToolClocks?.delete(event.request.call_id);
  } else if (event.type === 'command_progress') {
    const approvalIds = new Set(current.approvals.map(item => String(item.call_id ?? '')));
    const id = commandProgressToolId(current.tools, approvalIds, event.label);
    current.commandProgressCallId = id;
    if (id && Number.isFinite(event.elapsed_ms) && event.elapsed_ms >= 0) {
      (current.liveToolClocks ??= new Map()).set(id, performance.now() - event.elapsed_ms);
    }
  } else if (terminalEvents.has(event.type)) {
    current.liveToolClocks?.clear();
    current.commandProgressCallId = null;
  }
}

function toolNode(existing, tool) {
  const key = `tool:${tool.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('details', 'tool-row');
    row.dataset.key = key;
    row.dataset.toolId = tool.id;
    const summary = el('summary', 'tool-summary');
    const lead = el('span', 'tool-status');
    summary.append(lead, el('span', 'tool-label'), el('span', 'tool-target'), el('span', 'tool-state'), el('span', 'tool-duration'), iconNode('chevronRight', { size: 12, className: 'tool-chevron' }));
    row.append(summary);
    row.addEventListener('toggle', () => {
      if (row.open) openTools.add(tool.id); else openTools.delete(tool.id);
      if (row.open) renderToolDetails(row, tool.id);
    });
  }
  const waiting = activeTranscriptState()?.approvals.some(item => item.call_id === tool.id);
  const status = waiting ? 'waiting' : contractToolStatus(tool.status);
  row.dataset.status = status;
  row.dataset.kind = toolKind(tool.name);
  // The structured model-facing name, for a client that must identity a tool
  // by server + remote name rather than by its display label.
  row.dataset.toolName = String(tool.name ?? '');
  const lead = row.querySelector('.tool-status');
  lead.replaceChildren(iconNode(status === 'failed' ? 'alert' : toolIconName(tool), { size: 14 }));
  row.querySelector('.tool-label').textContent = status === 'running' ? liveToolLabel(tool) : toolLabel(tool);
  row.querySelector('.tool-target').textContent = toolDisplayTarget(tool);
  const failureReason = status === 'failed' ? toolFailureReason(tool) : '';
  const state = row.querySelector('.tool-state');
  state.textContent = waiting ? '等待审批'
    : status === 'failed' ? (failureReason ? `失败 · ${failureReason}` : '失败') : status === 'cancelled' ? '已停止'
      : status === 'unknown' ? '结果未知' : '';
  if (failureReason) state.title = failureReason;
  else state.removeAttribute('title');
  const summary = row.querySelector('.tool-summary');
  let extras = summary.querySelector('.tool-extras');
  if (!extras) {
    extras = el('span', 'tool-extras');
    summary.querySelector('.tool-duration').before(extras);
  }
  extras.replaceChildren();
  if (row.dataset.kind === 'command' && tool.exit_code !== undefined && tool.exit_code !== null && tool.exit_code !== 0) {
    const badge = el('span', 'tool-exit');
    badge.append(el('span', 'tool-exit-dot'), el('span', undefined, `退出码 ${tool.exit_code}`));
    extras.append(badge);
  }
  if (row.dataset.kind === 'edit') {
    const patch = confirmedDiffOf(tool);
    if (patch) {
      const [added, removed] = diffCounts(patch);
      extras.append(el('span', 'tool-diffstat add', `+${added}`), el('span', 'tool-diffstat del', `−${removed}`));
    }
  }
  const toolImages = Array.isArray(tool.images) ? tool.images : [];
  if (toolImages.length > 0) {
    const badge = el('span', 'tool-image-badge', `图片 ${toolImages.length}`);
    badge.title = '展开查看工具返回的图片';
    extras.append(badge);
  }
  setToolDuration(row.querySelector('.tool-duration'), status === 'running' ? tool.id : null,
    tool.durationMs && !waiting ? `${(tool.durationMs / 1000).toFixed(tool.durationMs < 10000 ? 1 : 0)}s` : '');
  if (browserActivity(tool)) {
    if (!row.querySelector('.browser-activity-link')) {
      const link = el('button', 'browser-activity-link', '查看活动');
      link.type = 'button';
      link.addEventListener('click', event => { event.preventDefault(); event.stopPropagation(); openRightbarTab('browser'); });
      row.querySelector('.tool-summary').append(link);
    }
  }
  row.open = openTools.has(tool.id);
  if (row.open) renderToolDetails(row, tool.id);
  return row;
}

function toolFilePath(tool) {
  const args = toolArgs(tool) ?? {};
  for (const key of ['path', 'file', 'file_path']) if (typeof args[key] === 'string' && args[key]) return args[key];
  const target = String(toolTarget(tool) ?? '');
  if (/\.[A-Za-z0-9]{1,8}$/.test(target)) return target;
  const located = /^([^\n:]+\.[A-Za-z0-9]{1,8}):\d+/.exec(String(displayPreview(tool) ?? ''));
  return located ? located[1] : null;
}

function toolFileButton(tool, label = '打开文件') {
  const path = toolFilePath(tool);
  if (!path || path.startsWith('/') || /^https?:/i.test(path)) return null;
  const button = el('button', 'tool-open-file');
  button.type = 'button';
  button.title = `在 Preview 中打开 ${path}`;
  button.append(iconNode('file', { size: 12 }), el('span', undefined, label));
  button.addEventListener('click', event => {
    event.preventDefault();
    event.stopPropagation();
    openPreviewForPath(path);
  });
  return button;
}

function renderToolDetails(row, id) {
  const tool = activeTranscriptState()?.tools.find(item => item.id === id);
  if (!tool) return;
  const kind = toolKind(tool.name);
  const args = toolArgs(tool);
  const argsRaw = typeof tool.arguments === 'string' ? tool.arguments : JSON.stringify(tool.arguments ?? {}, null, 2);
  const output = displayPreview(tool) || '';
  const patch = confirmedDiffOf(tool);
  let detail = row.querySelector('.tool-details');
  if (!detail) {
    detail = el('div', 'tool-details');
    row.append(detail);
  }
  const imageSignature = `${(tool.images ?? []).map(image => String(image?.sha256 ?? '')).join(',')}|${tool.imagesError ?? ''}`;
  const signature = [kind, tool.status, tool.exit_code, patch, argsRaw, output, imageSignature].join('\u0000');
  if (detail.dataset.signature === signature) return;
  detail.dataset.signature = signature;
  detail.dataset.kind = kind;
  detail.replaceChildren();
  let card;
  if (String(tool.name ?? '').startsWith('workflow')) {
    card = workflowRunPanel(tool, args, output);
  } else if (tool.name === 'schedule_manage') {
    card = scheduleTurnCard(tool, args, output);
  } else if (kind === 'command') {
    card = el('div', 'tool-terminal');
    card.dataset.status = row.dataset.status;
    const banner = el('div', 'tool-terminal-banner');
    const run = el('span', 'tool-run-dot');
    run.dataset.status = row.dataset.status;
    const cwd = typeof args?.cwd === 'string' ? args.cwd : sessionFileRoot();
    const command = typeof args?.command === 'string' ? args.command
      : typeof args?.program === 'string' ? [args.program, ...(Array.isArray(args.args) ? args.args : [])].join(' ') : String(toolTarget(tool) ?? '');
    banner.append(run, el('span', 'tool-terminal-cwd', cwd || '工作区'), el('span', 'tool-terminal-command', command), toolCopyButton(output));
    card.append(banner, el('pre', 'tool-terminal-output', output || '（无输出）'));
  } else if (kind === 'read') {
    card = el('div', 'tool-read-card');
    const head = el('div', 'tool-read-head');
    // The runtime's read output already carries "    12│text" numbering;
    // use those numbers instead of drawing a second gutter beside them.
    const content = output.replace(/\n+$/, '').split('\n');
    const numbered = content.length > 0 && content.every(line => /^\s*\d+[│|\t→]/.test(line));
    const lines = content.map((line, index) => {
      const match = numbered ? /^\s*(\d+)[│|\t→](.*)$/.exec(line) : null;
      return match ? [match[1], match[2]] : [String(index + 1), line];
    });
    head.append(iconNode('eye', { size: 14 }), el('span', undefined, `显示 ${output ? lines.length : 0} 行`));
    const openFile = toolFileButton(tool);
    if (openFile) head.append(openFile);
    const pre = el('pre', 'tool-read-pre');
    // Size the gutter to the widest real line number (a read can start at line 2745).
    pre.style.setProperty('--read-number-digits', String(Math.max(2, ...lines.map(([number]) => number.length))));
    for (const [number, text] of lines) {
      const node = el('span', 'tool-read-line');
      node.append(el('span', 'tool-read-number', number), el('span', 'tool-read-text', text));
      pre.append(node);
    }
    card.append(head, pre);
  } else if (kind === 'edit') {
    card = el('div', 'tool-edit-card');
    if (patch) {
      const [added, removed] = diffCounts(patch);
      const receipt = el('div', 'tool-edit-receipt');
      receipt.append(
        el('span', 'tool-edit-title', '已确认改动'),
        el('span', 'tool-diffstat add', `+${added}`),
        el('span', 'tool-diffstat del', `−${removed}`),
      );
      const openChanges = el('button', 'button secondary small', '查看完整变更');
      openChanges.type = 'button';
      openChanges.addEventListener('click', event => {
        event.preventDefault();
        event.stopPropagation();
        openConfirmedChanges([tool.id], null);
      });
      receipt.append(openChanges);
      card.append(receipt);
    } else {
      card.append(el('pre', 'tool-output', output || '（无输出）'));
    }
    const openFile = toolFileButton(tool);
    if (openFile) card.append(openFile);
  } else if (kind === 'search') {
    card = el('div', 'tool-search-card');
    const digest = searchDigest(output);
    const head = el('div', 'tool-search-head');
    head.append(iconNode(tool.name === 'glob' || tool.name === 'find_files' ? 'search' : 'search', { size: 14 }));
    head.append(el('span', 'tool-search-title', toolLabel(tool)));
    head.append(el('span', 'tool-search-summary', digest ? `${digest.matches} 处匹配 · ${digest.files} 个文件` : output ? '搜索结果' : '无结果'));
    const openFile = toolFileButton(tool);
    if (openFile) head.append(openFile);
    head.append(toolCopyButton(output));
    card.append(head, el('pre', 'tool-search-output', output || '无结果'));
  } else if (kind === 'web') {
    card = el('div', 'tool-web-card');
    const data = parseToolJson(output);
    const head = el('div', 'tool-web-head');
    const title = tool.name === 'web_fetch' ? '网页获取' : '网页搜索';
    head.append(iconNode('globe', { size: 14 }), el('span', 'tool-web-title', title));
    const target = typeof args?.url === 'string' ? args.url : typeof args?.query === 'string' ? args.query : '';
    if (target) head.append(el('span', 'tool-web-target', target));
    card.append(head);
    const sources = Array.isArray(data?.sources) ? data.sources : [];
    if (sources.length) {
      const list = el('div', 'tool-web-sources');
      for (const source of sources.slice(0, 8)) {
        const row = el('button', 'tool-web-source');
        row.type = 'button';
        row.append(el('span', 'tool-web-source-title', String(source.title ?? source.url ?? '来源')), el('span', 'tool-web-source-url', String(source.url ?? '')));
        if (source.snippet) row.append(el('span', 'tool-web-source-snippet', String(source.snippet)));
        if (typeof source.url === 'string' && /^https?:/i.test(source.url)) row.addEventListener('click', () => openMessageLink(source.url));
        list.append(row);
      }
      card.append(list);
    } else {
      card.append(el('pre', 'tool-web-output', output || '（无内容）'));
    }
  } else if (kind === 'goal') {
    card = el('div', 'tool-details-card');
    const data = parseToolJson(output);
    const title = toolLabel(tool);
    const head = el('div', 'tool-details-head');
    head.append(iconNode('compass', { size: 14 }), el('span', undefined, title));
    card.append(head);
    if (data && typeof data === 'object') {
      const objective = data.objective ?? data.goal?.objective ?? args?.objective;
      if (objective) card.append(el('div', 'tool-details-primary', String(objective)));
      const rows = [];
      const status = data.status ?? data.goal?.status;
      if (status) rows.push(['状态', String(status)]);
      const rounds = data.rounds_started ?? data.roundsStarted ?? data.goal?.rounds_started;
      const max = data.max_goal_rounds ?? data.maxGoalRounds ?? data.goal?.max_goal_rounds;
      if (rounds !== undefined || max !== undefined) rows.push(['执行轮次', `${rounds ?? '?'} / ${max ?? '?'}`]);
      const blocked = data.blocked_reason?.message ?? data.blockedReason?.message ?? data.goal?.blocked_reason?.message;
      if (blocked) rows.push(['受阻原因', String(blocked)]);
      for (const [label, value] of rows) {
        const row = el('div', 'tool-details-row');
        row.append(el('span', 'tool-details-label', label), el('span', 'tool-details-value', value));
        card.append(row);
      }
      if (!objective && !rows.length) card.append(el('pre', 'tool-output', output || '没有目标'));
    } else card.append(el('pre', 'tool-output', output || '没有目标'));
  } else if (kind === 'subagent') {
    card = el('div', 'tool-details-card');
    const head = el('div', 'tool-details-head');
    head.append(iconNode('bot', { size: 14 }), el('span', undefined, '创建子智能体'));
    card.append(head);
    const started = /started (background )?subagent(?: job)? (\S+)/i.exec(output);
    if (started) {
      const receipt = el('div', 'tool-receipt');
      receipt.append(el('span', 'tool-receipt-mark', '已启动'), el('span', 'tool-details-label', started[1] ? '任务 ID' : '智能体 ID'), el('span', 'tool-details-value', started[2]));
      card.append(receipt);
    } else {
      card.append(el('div', 'tool-details-primary', String(args?.prompt ?? args?.task ?? '子智能体')));
      card.append(el('pre', 'tool-output', output || '（无回复）'));
    }
  } else if (kind === 'job') {
    card = el('div', 'tool-details-card');
    const titles = { job_list: '查看后台任务', job_output: '读取任务输出', job_kill: '取消后台任务' };
    const head = el('div', 'tool-details-head');
    head.append(iconNode('clock', { size: 14 }), el('span', undefined, titles[tool.name] ?? '后台任务'));
    card.append(head);
    const status = /\[status:\s*([a-z_]+)\]/i.exec(output);
    if (status) card.append(el('span', 'tool-job-status', `状态：${status[1]}`));
    if (tool.name === 'job_kill') {
      const receipt = el('div', 'tool-receipt');
      receipt.append(el('span', 'tool-receipt-mark', tool.status === 'success' ? '已取消' : '未确认'));
      card.append(receipt);
    }
    card.append(el('pre', 'tool-output', output || '（无输出）'));
  } else if (kind === 'deliver') {
    card = el('div', 'tool-deliver-card');
    const head = el('div', 'tool-details-head');
    head.append(iconNode('upload', { size: 14 }), el('span', undefined, '交付文件'));
    head.append(el('span', 'tool-deliver-status', { running: '正在交付', success: '已交付', failed: '交付失败' }[tool.status] ?? '准备交付'));
    card.append(head);
    const files = (Array.isArray(args?.files) ? args.files : []).map(file => typeof file === 'string' ? file : file?.path).filter(Boolean);
    if (typeof args?.path === 'string') files.unshift(args.path);
    const listed = [...new Set(files)];
    for (const file of listed.slice(0, 4)) card.append(el('div', 'tool-deliver-file', String(file)));
    if (listed.length > 4) card.append(el('div', 'tool-deliver-more', `其余 ${listed.length - 4} 个文件`));
    if (output) card.append(el('pre', 'tool-output', output));
  } else if (kind === 'todo' && (Array.isArray(args?.todos) || Array.isArray(args?.items) || Array.isArray(args?.steps))) {
    card = el('div', 'tool-todo-card');
    const items = args.todos ?? args.items ?? args.steps;
    for (const item of items) {
      const text = typeof item === 'string' ? item : item?.content ?? item?.text ?? item?.description ?? '';
      const state = typeof item === 'object' ? item?.status ?? '' : '';
      const line = el('div', 'tool-todo-line');
      line.dataset.status = state;
      line.append(el('span', 'tool-todo-mark', { completed: '✓', done: '✓', in_progress: '●', running: '●' }[state] ?? '○'), el('span', undefined, String(text)));
      card.append(line);
    }
  } else {
    card = el('div', 'tool-io-card');
    for (const [label, text, error] of [['IN', argsRaw ?? '', false], ['OUT', output || '（无输出）', row.dataset.status === 'failed']]) {
      const line = el('div', 'tool-io-row');
      line.append(el('span', 'tool-io-label', label), el('pre', `tool-io-text${error ? ' error' : ''}`, text));
      card.append(line);
    }
  }
  if (output && kind === 'command') {
    detail.append(el('div', 'settings-note', tool.status === 'running' ? '实时输出尾部' : '输出预览，长输出可能被截断'));
  }
  if (canViewFullOutput(tool) && outputMayBeTruncated(tool)) {
    // The card's own text is the runtime's bounded preview. Only a preview
    // that proves it is partial earns the full-output entry; the actual
    // availability is answered by the Runtime, never assumed here.
    const bar = el('div', 'tool-output-action');
    const full = el('button', 'button secondary small', '查看完整结果');
    full.type = 'button';
    full.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      openToolOutput(tool);
    });
    bar.append(full, el('span', 'tool-output-hint', '从 Runtime 的调用记录读取'));
    detail.append(bar);
  }
  detail.append(card);
  if (Array.isArray(tool.images) && tool.images.length > 0) {
    detail.append(el('div', 'settings-note', '工具返回的图片（点击查看大图）'));
    detail.append(storedImageStrip(tool.images, 'tool-images'));
  }
  if (tool.imagesError) {
    // The model still received the image; this says the client could not
    // archive it, which is a different fact from a call that had no image.
    detail.append(el('div', 'tool-images-error', `图片无法在界面中显示：${tool.imagesError}`));
  }
  const raw = el('details', 'tool-raw');
  raw.append(el('summary', undefined, '技术详情'), el('pre', undefined, `工具：${tool.name}\n调用：${tool.id}\n参数：${argsRaw ?? ''}${tool.exit_code !== undefined ? `\n退出码：${tool.exit_code}` : ''}`));
  detail.append(raw);
}

function parseToolJson(output) {
  try { return JSON.parse(String(output ?? '')); } catch { return null; }
}

function searchDigest(output) {
  const lines = String(output ?? '').split('\n').filter(line => line.trim() !== '');
  const files = new Set();
  let matches = 0;
  for (const line of lines) {
    const located = /^([^:\n]+):(\d+)(?::|\s)/.exec(line);
    if (located) { files.add(located[1]); matches += 1; continue; }
    if (/^[^:\n]+\.[A-Za-z0-9]+$/.test(line.trim())) files.add(line.trim());
  }
  if (!matches && !files.size) return null;
  return { matches: matches || lines.length, files: files.size };
}

const workflowStatusLabels = {
  running: '运行中', completed: '已完成', failed: '失败', cancelled: '已取消', interrupted: '已中断',
};

function workflowRunPanel(tool, args, output) {
  const data = parseToolJson(output) ?? (typeof args === 'object' ? args : null);
  const run = data && Array.isArray(data.phases) ? data : null;
  const root = el('section', 'workflow-run-panel');
  root.dataset.status = run?.status ?? (tool.status === 'failed' ? 'failed' : 'running');
  const header = el('div', 'workflow-run-header');
  const chevron = el('button', 'workflow-run-toggle');
  chevron.type = 'button';
  chevron.setAttribute('aria-expanded', 'true');
  chevron.setAttribute('aria-label', '折叠工作流');
  chevron.append(iconNode('chevronUp', { size: 12 }));
  const members = run ? run.phases.reduce((sum, phase) => sum + (phase.members?.length ?? 0), 0) : 0;
  header.append(
    chevron,
    el('span', 'workflow-run-title', run?.name ?? String(toolLabel(tool) ?? '工作流')),
    el('span', 'workflow-run-separator'),
    el('span', 'workflow-run-summary', run ? `${members} 个成员` : '运行时未返回工作流结构'),
  );
  const status = el('span', 'workflow-run-status');
  status.dataset.status = run?.status ?? 'running';
  status.append(el('span', 'workflow-state-dot'), el('span', undefined, workflowStatusLabels[run?.status] ?? '运行中'));
  header.append(status);
  const body = el('div', 'workflow-run-phases');
  if (!run) body.append(el('pre', 'workflow-run-fallback', String(output ?? '（无输出）')));
  else if (!run.phases.length) body.append(el('span', 'workflow-run-empty', '没有启动成员'));
  else {
    for (const phase of run.phases) {
      const section = el('div', 'workflow-phase');
      const head = el('div', 'workflow-phase-header');
      head.append(
        iconNode('chevronDown', { size: 12 }),
        el('span', 'workflow-phase-title', phase.phase ?? '未分阶段'),
        el('span', 'workflow-run-separator'),
        el('span', 'workflow-phase-count', `${phase.members?.length ?? 0} 个成员`),
      );
      section.append(head);
      const list = el('div', 'workflow-members');
      for (const member of phase.members ?? []) {
        const row = el('div', 'workflow-member');
        const dot = el('span', 'workflow-state-dot');
        dot.dataset.status = member.status;
        row.append(dot, el('span', 'workflow-member-label', member.label || '空成员名'), el('span', 'workflow-member-status', workflowStatusLabels[member.status] ?? '未知'));
        list.append(row);
      }
      section.append(list);
      body.append(section);
    }
  }
  root.append(header, body);
  chevron.addEventListener('click', () => {
    const open = body.hidden;
    body.hidden = !open;
    chevron.setAttribute('aria-expanded', String(open));
    chevron.setAttribute('aria-label', open ? '折叠工作流' : '展开工作流');
    chevron.replaceChildren(iconNode(open ? 'chevronUp' : 'chevronDown', { size: 12 }));
  });
  return root;
}

function scheduleTurnCard(tool, args, output) {
  const data = parseToolJson(output) ?? (typeof args === 'object' ? args : null);
  const card = el('div', 'schedule-turn-card');
  card.dataset.tool = 'schedule_manage';
  const leading = el('span', 'schedule-turn-leading');
  leading.append(iconNode('clock', { size: 18 }));
  const body = el('span', 'schedule-turn-body');
  const title = typeof data?.name === 'string' && data.name ? data.name
    : typeof data?.title === 'string' && data.title ? data.title : '定时任务';
  body.append(el('span', 'schedule-turn-title', title));
  const trigger = data?.trigger;
  const legacy = data?.rule ?? data?.frequency ?? data?.cron;
  const frequency = trigger && typeof trigger === 'object' ? triggerLabel(trigger)
    : typeof legacy === 'string' ? legacy
      : legacy && typeof legacy === 'object' ? Object.entries(legacy).map(([key, value]) => `${key} ${value}`).join(' · ') : '';
  if (frequency) body.append(el('span', 'schedule-turn-frequency', frequency));
  const open = el('button', 'button secondary small', '打开自动化任务');
  open.type = 'button';
  open.title = '定义、运行记录与无人值守授权都在自动化任务页';
  open.addEventListener('click', () => openPage('automation'));
  card.append(leading, body, open);
  return card;
}

function syncChildren(host, children) {
  for (const child of [...host.children]) if (!children.includes(child)) child.remove();
  for (const child of children) if (child.parentNode !== host) host.append(child);
}

function executionFilesNode(view) {
  const host = el('div', 'execution-files');
  host.append(el('div', 'execution-files-head', '已确认改动'));
  if (!view.files?.length) {
    host.append(el('div', 'execution-files-empty', '运行时没有提供该操作的 Diff。'));
    return host;
  }
  for (const file of view.files) {
    const row = el('button', 'execution-file-row');
    row.type = 'button';
    row.title = `${file.path} · +${file.added} −${file.removed}`;
    const glyph = el('span', 'execution-file-icon');
    glyph.append(fileIcon(file.path));
    row.append(
      glyph,
      el('span', 'execution-file-path', file.path),
      el('span', 'execution-file-stat add', `+${file.added}`),
      el('span', 'execution-file-stat del', `−${file.removed}`),
    );
    row.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      openConfirmedChanges(view.toolIds, file.path);
    });
    host.append(row);
  }
  return host;
}

function fillExecutionBody(node, view, existing) {
  const body = node.querySelector('.execution-body');
  const children = [];
  if (view.variant === 'edit') {
    const signature = JSON.stringify(view.files?.map(file => [file.path, file.added, file.removed]) ?? []);
    let files = node.querySelector('.execution-files');
    if (!files || files.dataset.signature !== signature) {
      const fresh = executionFilesNode(view);
      fresh.dataset.signature = signature;
      if (files) files.replaceWith(fresh);
      files = fresh;
    }
    children.push(files);
  }
  for (const id of view.tools) {
    const tool = activeTranscriptState()?.tools.find(item => item.id === id);
    if (tool) children.push(toolNode(existing, tool));
  }
  syncChildren(body, children);
}

/** One execution group: a sibling of narration, collapsed by default even while
 * it runs. Opening it reveals the real tool rows; an edit's summary opens the
 * Workbench instead, because the full Diff is not conversation text. */
function executionNode(existing, item) {
  const view = item.execution;
  const key = `exec:${view.id}:${view.variant}`;
  let node = existing.get(key);
  if (!node) {
    node = el('details', `execution-group execution-${view.variant}`);
    node.dataset.key = key;
    node.dataset.groupId = view.id;
    node.dataset.variant = view.variant;
    // Seed new disclosures. Reused nodes retain their native state while
    // the browser's asynchronous toggle updates openExecution.
    node.open = openExecution.has(view.id);
    const summary = el('summary', 'execution-summary');
    summary.append(
      el('span', 'execution-glyph'),
      el('span', 'execution-label'),
      el('span', 'execution-action'),
      el('span', 'execution-status'),
      el('span', 'execution-duration'),
      el('span', 'execution-hint'),
    );
    node.append(summary, el('div', 'execution-body'));
    executionState.set(node, { view, existing });
    node.addEventListener('toggle', () => {
      const state = /** @type {{view:any,existing:Map<string,HTMLElement>}} */ (executionState.get(node));
      if (node.open) openExecution.add(state.view.id); else openExecution.delete(state.view.id);
      if (node.open) fillExecutionBody(node, state.view, state.existing);
      else node.querySelector('.execution-body').replaceChildren();
    });
    if (view.variant !== 'edit') {
      // Disclosure affordance: the row's leading mark names the activity, so
      // the fold arrow trails the summary instead of competing with it.
      const chevron = el('span', 'execution-chevron-wrap');
      chevron.append(iconNode('chevronDown', { size: 12 }));
      summary.append(chevron);
    } else {
      const toggle = el('button', 'execution-toggle');
      toggle.type = 'button';
      const syncToggle = () => {
        toggle.dataset.tooltip = node.open ? '收起修改详情' : '展开修改详情';
        toggle.setAttribute('aria-label', toggle.dataset.tooltip);
        toggle.setAttribute('aria-expanded', String(node.open));
      };
      syncToggle();
      node.addEventListener('toggle', syncToggle);
      toggle.append(iconNode('chevronDown', { size: 12, className: 'execution-chevron' }));
      summary.append(toggle);
      summary.addEventListener('click', event => {
        if (event.target.closest('.execution-toggle')) {
          event.preventDefault();
          node.open = !node.open;
          return;
        }
        event.preventDefault();
        const state = /** @type {{view:any,existing:Map<string,HTMLElement>}} */ (executionState.get(node));
        openConfirmedChanges(state.view.toolIds, null);
      });
    }
  }
  executionState.set(node, { view, existing });
  node.dataset.status = view.waiting ? 'waiting' : view.status;
  node.dataset.tone = view.waiting ? 'warning' : view.running ? 'active' : view.failed ? 'error' : view.cancelled || view.unknown ? 'warning' : '';
  const summary = node.querySelector('.execution-summary');
  // Keep the activity mark separate from the trailing disclosure control.
  const member = activeTranscriptState()?.tools.find(tool => tool.id === (view.liveToolId ?? view.tools[0]));
  const glyph = view.failed && !view.running && !view.waiting ? 'alert' : member ? toolIconName(member) : 'wrench';
  summary.querySelector('.execution-glyph').replaceChildren(iconNode(glyph, { size: 14 }));
  // Paint a trailing "+N / -M" diffstat in the add/delete tones.
  const labelNode = summary.querySelector('.execution-label');
  // The text stays exactly view.label; only the numbers are wrapped for tone.
  const stat = /^(.*?)(\s*·\s*)(\+\d+)(\s*\/\s*)(-\d+)$/.exec(String(view.label ?? ''));
  if (stat) labelNode.replaceChildren(stat[1], el('span', 'execution-stat-sep', stat[2]), el('span', 'execution-stat add', stat[3]), el('span', 'execution-stat-sep', stat[4]), el('span', 'execution-stat del', stat[5]));
  else labelNode.textContent = view.label;
  summary.querySelector('.execution-action').textContent = view.liveAction;
  summary.querySelector('.execution-status').replaceChildren(...executionStatusParts(view).flatMap((part, index) => {
    const status = el('span', `execution-${part.kind}`, part.label);
    return index === 0 ? [status] : [' · ', status];
  }));
  setToolDuration(summary.querySelector('.execution-duration'), view.liveToolId);
  summary.querySelector('.execution-hint').textContent = view.variant === 'edit' ? '查看变更' : '';
  // Collapsed means nothing inside is painted: the real tool rows still exist
  // in the model's ledger and are built the moment the reader opens the group.
  if (node.open) fillExecutionBody(node, view, existing);
  else node.querySelector('.execution-body').replaceChildren();
  return node;
}

function turnReceiptNode(existing, item) {
  const terminal = item.terminal;
  const key = `receipt:${item.seq}`;
  let row = existing.get(key);
  if (!row) {
    row = el('div', 'turn-receipt');
    row.dataset.key = key;
    row.append(
      el('span', 'turn-receipt-mark'),
      el('span', 'turn-receipt-label'),
      el('div', 'turn-receipt-detail'),
    );
  }
  row.dataset.status = terminal.status;
  row.dataset.tone = terminal.tone;
  row.hidden = terminal.hidden || (['answered', 'completed'].includes(terminal.status) && !terminal.detail);
  row.querySelector('.turn-receipt-mark').textContent = terminal.glyph;
  row.querySelector('.turn-receipt-label').textContent = terminal.label;
  const detail = row.querySelector('.turn-receipt-detail');
  detail.textContent = terminal.detail ?? '';
  detail.hidden = !terminal.detail;
  return row;
}

function openConfirmedChanges(toolIds, selected = null) {
  openRightbarTab('changes', { source: 'confirmed', toolIds, selected, title: '本次修改' });
}


const PLAN_MARKS = { completed: 'check', interrupted: 'alert', failed: 'alert', blocked: 'alert' };

function installConversationPlan() {
  const card = $('conversation-plan');
  card.querySelector('.conversation-plan-arrow').append(iconNode('arrowRight', { size: 14 }));
  card.addEventListener('click', event => {
    const tab = openRightbarTab('plan');
    if (event.detail === 0 && tab) {
      $('right-panes').querySelector(`[data-tab-id="${CSS.escape(tab.id)}"]`)?.focus({ preventScroll: true });
    }
  });
}

function visiblePlanDetail() {
  if (rightbarSessionKey !== current?.session.id) return false;
  return (rightbarOpen && rightbarPanes.some(pane => rightbarTabs[pane.activeId]?.kind === 'plan'))
    || rightbarFloats.some(float => rightbarTabs[float.tabId]?.kind === 'plan');
}

function displayedConversationPlan() {
  return openingTask || agentDrilldown || activeView !== 'chat' || !$('entry-page').hidden || visiblePlanDetail()
    ? null : conversationPlan(current);
}

function renderConversationPlan(plan = displayedConversationPlan()) {
  const card = $('conversation-plan');
  card.hidden = !plan;
  if (!plan) return;
  const { phase, done, total, current: step } = plan;
  if (card.dataset.state !== phase) {
    card.dataset.state = phase;
    card.querySelector('.conversation-plan-mark').replaceChildren(iconNode(PLAN_MARKS[phase] ?? 'list', { size: 15 }));
  }
  const label = phase === 'abandoned' ? '无待执行步骤' : LABELS[phase];
  const state = card.querySelector('.conversation-plan-state');
  state.hidden = !label || phase === 'completed' || phase === 'running';
  if (state.textContent !== label) state.textContent = label ?? '';
  const count = card.querySelector('.conversation-plan-count');
  const countText = total ? `${done}/${total}` : '';
  count.hidden = !total;
  if (count.textContent !== countText) count.textContent = countText;
  const progress = /** @type {HTMLProgressElement} */ (card.querySelector('.conversation-plan-progress'));
  progress.hidden = phase !== 'running';
  if (!progress.hidden) {
    progress.max = total;
    progress.value = done;
  }
  const currentStep = card.querySelector('.conversation-plan-current');
  currentStep.hidden = !step;
  const detail = step ? `正在执行：${step}` : '';
  if (currentStep.textContent !== detail) currentStep.textContent = detail;
  const name = ['查看执行计划', label, countText, detail].filter(Boolean).join('，');
  card.setAttribute('aria-label', name);
  card.title = name;
}

function presentedFiles() {
  const out = [];
  const seen = new Set();
  for (const tool of current?.tools ?? []) {
    if (toolKind(tool.name) !== 'deliver') continue;
    const args = toolArgs(tool) ?? {};
    const files = Array.isArray(args.files) ? [...args.files] : [];
    if (typeof args.path === 'string') files.unshift(args.path);
    for (const file of files) {
      const path = typeof file === 'string' ? file : file?.path;
      if (typeof path !== 'string' || !path || seen.has(path)) continue;
      seen.add(path);
      out.push({ path, status: tool.status });
    }
  }
  return out;
}

function presentedFilesCard() {
  const files = presentedFiles();
  if (!files.length) return null;
  const wrap = el('div', 'presented-files-card');
  wrap.dataset.key = 'presented-files';
  for (const file of files.slice(0, 4)) {
    const row = el('button', 'presented-file');
    row.type = 'button';
    const icon = el('span', 'presented-file-icon');
    icon.append(iconNode('fileText', { size: 18 }));
    const body = el('span', 'presented-file-body');
    body.append(
      el('span', 'presented-file-name', file.path.split(/[\\/]/).filter(Boolean).at(-1) ?? file.path),
      el('span', 'presented-file-status', { running: '正在交付', success: '在侧边栏预览', failed: '交付失败' }[file.status] ?? '已请求打开'),
    );
    row.append(icon, body);
    row.addEventListener('click', () => openPreviewForPath(file.path));
    wrap.append(row);
  }
  if (files.length > 4) wrap.append(el('div', 'presented-file-more', `其余 ${files.length - 4} 个文件`));
  return wrap;
}

function turnDeliveryPanel() {
  if (!current) return null;
  const delivery = turnDelivery(current);
  const report = current?.session?.completion_report ?? current?.completionReport ?? null;
  if (!delivery.terminal && !delivery.changed.length && !delivery.commands.length && !report) return null;
  const panel = el('div', 'turn-delivery');
  const head = el('div', 'turn-delivery-head');
  head.append(el('span', 'turn-delivery-title', '本轮执行'));
  if (delivery.terminal) {
    const marker = receiptMarker(delivery.terminal.status);
    const badge = el('span', 'turn-delivery-status');
    badge.dataset.tone = marker.tone;
    badge.textContent = `${marker.glyph} ${marker.label}`;
    head.append(badge);
  } else {
    head.append(el('span', 'turn-delivery-status', '尚未结束'));
  }
  panel.append(head);
  if (delivery.terminal?.detail) panel.append(el('div', 'turn-delivery-detail', delivery.terminal.detail));
  if (delivery.requirements.length) {
    const section = el('div', 'turn-delivery-section');
    section.append(el('div', 'turn-delivery-label', 'Runtime 报告未验证的要求'));
    const list = el('ul', 'turn-delivery-list');
    for (const item of delivery.requirements.slice(0, 8)) list.append(el('li', undefined, String(item)));
    section.append(list);
    panel.append(section);
  }
  if (delivery.changed.length) {
    const section = el('div', 'turn-delivery-section');
    section.append(el('div', 'turn-delivery-label', `本轮确认修改 ${delivery.changed.length} 个文件`));
    for (const file of delivery.changed.slice(0, 8)) {
      const row = el('button', 'turn-delivery-file');
      row.type = 'button';
      row.append(
        el('span', 'turn-delivery-path', file.path),
        el('span', 'tool-diffstat add', `+${file.added}`),
        el('span', 'tool-diffstat del', `−${file.removed}`),
      );
      row.addEventListener('click', () => {
        // Select the file in the confirmed-changes view when the workspace
        // diff no longer has it (the turn's applied_diff is the evidence), or
        // in the live workspace diff when that same path is still there.
        const live = (current?.diff?.files ?? []).some(item => item.path === file.path);
        const changes = openRightbarTab('changes', live ? {} : { source: 'confirmed', toolIds: delivery.confirmedToolIds, title: '本次修改' });
        if (!changes) return;
        changes.selected = file.path;
        persistRightbar();
        renderRightbar();
      });
      section.append(row);
    }
    section.append(el('div', 'turn-delivery-note', '来自工具确认的 applied_diff，是修改发生时的证据。'));
    panel.append(section);
  }
  if (delivery.commands.length) {
    const section = el('div', 'turn-delivery-section');
    section.append(el('div', 'turn-delivery-label', `本轮命令 ${delivery.commands.length} 条`));
    for (const command of delivery.commands.slice(0, 10)) {
      const row = el('button', 'turn-delivery-command');
      row.type = 'button';
      row.title = '查看这次调用记录的完整结果';
      row.addEventListener('click', () => {
        const tool = current?.tools.find(item => item.id === command.id);
        if (tool) openToolOutput(tool);
      });
      const exit = command.exit_code !== null ? `退出码 ${command.exit_code}`
        : command.status === 'running' ? '执行中'
          : command.status === 'cancelled' ? '已停止'
            : command.status === 'unknown' ? '结果未知' : '';
      row.append(el('span', 'turn-delivery-cmd', command.label), el('span', 'turn-delivery-exit', exit));
      section.append(row);
    }
    section.append(el('div', 'turn-delivery-note', '退出码来自真实执行；单条命令通过不代表项目验收通过。'));
    panel.append(section);
  }
  if (report) {
    // A legacy SessionCompleted report, when some runtime did produce one.
    // The live delivery facts above are the authority; this line never poses
    // as a second, conflicting verdict.
    panel.append(el('div', 'turn-delivery-note', `Runtime 完成报告（旧版事件）：${report.files_changed ?? 0} 个文件变更 · +${report.added ?? 0} −${report.removed ?? 0}`));
  }
  return panel;
}

function renderConversation() {
  const list = $('conversation');
  const scroller = $('conversation-scroll');
  const nearBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 120;
  renderConversationPlan();
  if (openingTask) {
    document.body.classList.remove('home', 'blank-session');
    const status = el('div', 'conversation-loading', `正在加载 ${openingTask.title || '会话'}…`);
    status.setAttribute('role', 'status');
    list.replaceChildren(status);
    hideTurnRail();
    updateScrollBottom();
    return;
  }
  if (current?.historyPending) {
    document.body.classList.remove('home', 'blank-session');
    const status = el('div', 'conversation-loading', `正在加载 ${botSessionTitle(current.session.title) || '会话'}…`);
    status.setAttribute('role', 'status');
    list.replaceChildren(status);
    hideTurnRail();
    updateScrollBottom();
    return;
  }
  const drilldown = !!(agentDrilldown && current && agentDrilldown.parentSessionId === current.session.id);
  if (drilldown) {
    document.body.classList.remove('home', 'blank-session');
    if (agentDrilldown.historyError) {
      const status = el('div', 'conversation-loading child-history-notice', `子 Agent 历史加载失败：${agentDrilldown.historyError}`);
      status.setAttribute('role', 'alert');
      list.replaceChildren(status);
      hideTurnRail();
      updateScrollBottom();
      return;
    }
    if (!agentDrilldown.historyLoaded) {
      const status = el('div', 'conversation-loading', '正在读取子 Agent 独立会话历史…');
      status.setAttribute('role', 'status');
      list.replaceChildren(status);
      hideTurnRail();
      updateScrollBottom();
      return;
    }
    if (!agentDrilldown.history.length) {
      list.replaceChildren(el('div', 'conversation-loading', '该子 Agent 尚无持久化对话历史。'));
      hideTurnRail();
      updateScrollBottom();
      return;
    }
  }
  if (!current) {
    list.replaceChildren();
    // No session owns a live clock; leaving the old start behind makes the
    // next turn's elapsed time inherit the previous one.
    if (runClockTimer) { clearInterval(runClockTimer); runClockTimer = null; }
    runStartedAt = null;
    document.body.classList.toggle('home', true);
    document.body.classList.toggle('blank-session', true);
    hideTurnRail();
    updateScrollBottom();
    return;
  }
  const home = isHome();
  document.body.classList.toggle('home', home);
  document.body.classList.toggle('blank-session', home);
  const state = drilldown ? activeTranscriptState() : current;
  const existing = new Map([...list.querySelectorAll('[data-key]')].map(node => [node.dataset.key, node]));
  const nodes = [];
  // The renderer paints the presentation projection; it does not decide what
  // a message is, where a group begins, or whether a turn answered.
  const items = conversationItems({ ...state, approvals: state.approvals ?? [] });
  const binding = drilldown ? null : botNav.active();
  const peers = binding ? botNav.messages().filter(m => m.member !== binding.member) : [];
  let peer = 0;
  function appendPeers(until) {
    while (peer < peers.length && Date.parse(peers[peer].created_at) <= until) {
      const m = peers[peer++];
      const node = el('article', m.from_user ? 'message user flow-turn' : 'message assistant final flow-response');
      const label = botNav.memberName(m.member);
      if (!m.from_user) nodes.push(el('div', 'group-speaker', label));
      node.append(el('div', m.from_user ? 'bubble group-text' : 'group-text', (m.from_user ? '@' + label + '  ' : '') + m.text));
      nodes.push(node);
    }
  }
  const trailing = [];
  while (items.at(-1)?.kind === 'live_thought') trailing.unshift(items.pop());
  const approvalIds = new Set((state.approvals ?? []).map(item => String(item.call_id ?? '')));
  let hasLiveTool = false;
  let hasInlineToolStatus = false;
  let showsCommandProgress = false;
  const turnEntries = [];
  for (let index = 0; index < items.length; index += 1) {
    const item = items[index];
    if (item.kind === 'thought') continue;
    if (binding && item.message) appendPeers(Date.parse(messageTime(item.message)) || Infinity);
    if (item.kind === 'user') {
      turnEntries.push({
        id: String(item.message.id ?? ''),
        question: String(item.message.text ?? ''),
        finalText: '',
        narrationText: '',
      });
      const node = userMessageNode(existing, item.message);
      const bubble = node.querySelector('.bubble');
      if (binding) bubble.dataset.recipient = '@' + botNav.memberName(binding.member);
      else delete bubble.dataset.recipient;
      node.classList.add('flow-turn');
      nodes.push(node);
    } else if (item.kind === 'clarification_answer') {
      nodes.push(clarificationAnswerNode(existing, item));
    } else if (item.kind === 'narration' || item.kind === 'final') {
      if (turnEntries.length) {
        const turn = turnEntries.at(-1);
        if (item.kind === 'final') turn.finalText = String(item.text ?? '');
        else turn.narrationText = String(item.text ?? '');
      }
      if (binding) nodes.push(el('div', 'group-speaker', botNav.memberName(binding.member)));
      const node = assistantTextNode(existing, item);
      node.classList.add('flow-response');
      nodes.push(node);
    } else if (item.kind === 'notice' || item.kind === 'summary') {
      nodes.push(runtimeNoticeNode(existing, item));
    } else if (item.kind === 'review') {
      // The runtime's own review card. It is not a turn and owns no receipt.
      nodes.push(reviewCardNode(existing, item));
    } else if (item.kind === 'execution') {
      // Model steps do not create reader-visible headers: consecutive blocks of
      // one run paint as a single process row, like the reference transcript.
      // A call waiting for approval keeps its own visible row, so it is never
      // folded into a neighbour.
      const run = [item.execution];
      while (!run.at(-1).waiting && items[index + 1]?.kind === 'execution' && !items[index + 1].execution.waiting) {
        run.push(items[++index].execution);
      }
      const view = run.length > 1 ? mergeExecutionViews(run, state.tools, approvalIds) : item.execution;
      hasLiveTool ||= view.running;
      hasInlineToolStatus ||= view.running || view.waiting;
      showsCommandProgress ||= !!view.liveToolId && view.liveToolId === state.commandProgressCallId;
      if (view.variant === 'tool') {
        const tool = state.tools.find(candidate => candidate.id === view.tools[0]);
        if (tool) nodes.push(toolNode(existing, tool));
      } else {
        nodes.push(executionNode(existing, { ...item, execution: view }));
      }
    } else if (item.kind === 'turn_receipt') {
      if (!drilldown) nodes.push(turnReceiptNode(existing, item));
    } else if (item.kind === 'turn_error') {
      nodes.push(turnErrorNode(existing, item.error));
    }
  }
  appendPeers(Infinity);
  if (!nodes.length && !items.length && botNav.owner() && !drilldown) nodes.push(botNav.welcome());
  if (binding) nodes.push(...botNav.handoffs());
  if ((binding || botNav.owner()) && !drilldown) nodes.push(botTasks.cards());
  if (drilldown && agentDrilldown.historyReadOnly) {
    nodes.push(el('div', 'conversation-loading child-history-notice', agentDrilldown.historyReason || '该子 Agent 没有独立会话历史或输入接口；此视图只读。'));
  }
  const maxTokens = drilldown ? null : maxTokensNode(); if (maxTokens) nodes.push(maxTokens);
  const goal = drilldown ? null : currentGoalStatus();
  const active = !drilldown && state.status === 'running' && !stateSyncing;
  const running = active && !goal;
  const activity = showsCommandProgress && state.activityElapsedMs != null ? '' : String(state.activity ?? '').trim();
  const showThoughtElapsed = running && trailing.length > 0 && !hasInlineToolStatus && !activity && !modelRetry;
  const showRunningRow = running && (activity || modelRetry || (!hasInlineToolStatus && !showThoughtElapsed));
  let runningRow = null;
  if (running) runStartedAt ??= Date.now();
  else runStartedAt = null;
  if (showRunningRow) {
    let row = existing.get('running');
    if (!row) {
      row = el('div', 'running-row');
      row.dataset.key = 'running';
      const content = el('span', 'running-content');
      content.append(el('span', 'running-dot'), el('span', 'running-text'));
      row.append(el('span', 'running-divider'), content);
    }
    row.dataset.activity = activity;
    runningRow = row;
  }
  const clockNeeded = running || (active && hasLiveTool);
  if (clockNeeded && !runClockTimer) {
    runClockTimer = setInterval(() => {
      for (const node of list.querySelectorAll('[data-live-tool-clock]')) {
        node.textContent = liveToolElapsed(node.dataset.liveToolClock);
      }
      updateRunningClock(list);
    }, 1000);
  }
  if (!clockNeeded && runClockTimer) { clearInterval(runClockTimer); runClockTimer = null; }
  if (!drilldown) {
    for (const shell of current.session.user_shells ?? []) nodes.push(userShellNode(shell));
    const presented = presentedFilesCard(); if (presented) nodes.push(presented);
  }
  // Live analysis takes the place of generic progress, after the answer.
  for (const item of trailing) nodes.push(liveThoughtNode(existing, item.text, showThoughtElapsed));
  if (runningRow) nodes.push(runningRow);
  const keep = new Set(nodes);
  for (const child of [...list.children]) if (!keep.has(child)) child.remove();
  for (let i = 0; i < nodes.length; i += 1) if (list.children[i] !== nodes[i]) list.insertBefore(nodes[i], list.children[i] ?? null);
  if (running) updateRunningClock(list);
  if (pendingReturnScroll && selectedTask(pendingReturnScroll)) {
    scroller.scrollTop = pendingReturnScroll.scroll;
    pendingReturnScroll = null;
  } else if (nearBottom) scroller.scrollTop = scroller.scrollHeight;
  if (!$('find-bar').hidden) updateFind();
  renderTurnRail(turnEntries);
  updateScrollBottom();
}

function maxTokensNode() {
  if (current?.lastTerminal !== 'truncated') return null;
  const row = el('div', 'turn-max-tokens-row');
  row.dataset.key = 'max-tokens';
  const copy = el('div', 'turn-max-tokens-copy');
  copy.append(
    el('span', 'turn-max-tokens-text', '发送“继续”可让模型继续处理。'),
  );
  row.append(el('span', 'turn-max-tokens-dot'), copy);
  return row;
}

function turnErrorNode(existing, error) {
  const key = `turn-error:${error.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('div', 'turn-error-row');
    row.dataset.key = key;
    const copy = el('div', 'turn-error-copy');
    const heading = el('div', 'turn-error-heading');
    if (error.live) heading.setAttribute('role', 'alert');
    heading.append(el('span', 'turn-error-title', '本轮执行失败'), el('span', 'turn-error-text'));
    copy.append(heading);
    row.append(iconNode('alert', { size: 14, className: 'turn-error-dot' }), copy);
  }
  if (!error.live) row.querySelector('.turn-error-heading').removeAttribute('role');
  const text = row.querySelector('.turn-error-text');
  if (text.textContent !== error.text) text.textContent = error.text;
  text.hidden = !error.text;
  let details = row.querySelector('.turn-error-details');
  if (error.detail) {
    if (!details) {
      details = el('details', 'turn-error-details');
      details.append(el('summary', 'turn-error-toggle', '查看详情'), el('pre', 'turn-error-diagnostic'));
      row.querySelector('.turn-error-copy').append(details);
    }
    const diagnostic = details.querySelector('.turn-error-diagnostic');
    if (diagnostic.textContent !== error.detail) diagnostic.textContent = error.detail;
  } else {
    details?.remove();
  }
  return row;
}

function updateRunningClock(list) {
  const elapsed = runStartedAt ? Math.max(0, Math.floor((Date.now() - runStartedAt) / 1000)) : 0;
  const thought = list.querySelector('.thought-live .thought-elapsed:not([hidden])');
  if (thought) {
    thought.textContent = `用时 ${elapsed}s`;
    return;
  }
  const text = list.querySelector('.running-row .running-text');
  if (!text) return;
  const clock = elapsed >= 1 ? `，用时 ${elapsed}s ···` : ' ···';
  const activity = text.closest('.running-row').dataset.activity;
  const retry = modelRetry && `正在重试模型请求（${modelRetry.attempt}/${modelRetry.max}）`;
  text.textContent = `${activity || retry || '正在处理'}${clock}${activity && retry ? ` ${retry}` : ''}`;
}

function activityPill() {
  const { rounds, steps } = conversationActivity();
  const rate = current.outputRate;
  const reading = [rounds > 0 ? `${rounds} 轮 ${steps} 步` : null, rate ? `≈${rate} tok/s` : null].filter(Boolean).join(' · ');
  if (!reading) return null;
  const pill = el('span', 'context-pill activity-pill');
  pill.append(iconNode('clock', { size: 14 }), el('span', 'telemetry-reading', reading));
  pill.dataset.tooltip = `${reading} · 轮数与模型步骤按会话轨迹统计${rate ? '；速率按最近一次流式输出估算' : ''}`;
  return pill;
}

function usagePill() {
  const { session, goal } = telemetryProjection(current);
  const usage = goal ?? session;
  const button = el('button', 'context-pill usage-pill');
  button.type = 'button';
  const cache = cacheHitReading(current.sessionUsage);
  const cacheLabel = cache && `${goal ? '会话缓存命中' : '缓存命中'} ${cache}`;
  const label = [usage.short, cacheLabel].filter(Boolean).join(' · ');
  button.append(iconNode('layers', { size: 14 }), el('span', 'usage-summary', label));
  if (goal?.warning) button.append(el('span', 'usage-warning', '接近预算'));
  button.dataset.tooltip = `${goal ? '目标' : '会话'} Token ${usage.tokens} · ${usage.cost}${cacheLabel ? ` · ${cacheLabel}` : ''}${goal?.warning ? ' · 接近预算，执行继续' : ''}`;
  button.setAttribute('aria-label', `${button.dataset.tooltip}，查看用量明细`);
  button.setAttribute('aria-haspopup', 'dialog');
  button.addEventListener('click', () => openTokenStats('usage'));
  return button;
}

function tokenStatsRows(rows, className = 'token-stats-values') {
  const list = el('dl', className);
  for (const [label, value] of rows) {
    const row = el('div', 'token-stats-row');
    row.append(el('dt', undefined, label), el('dd', undefined, value));
    list.append(row);
  }
  return list;
}

function tokenContextPanel(accounting) {
  if (!accounting) return [el('p', 'token-stats-empty', '暂无上下文统计。组装模型请求时会生成输入占用数据。')];
  const effectiveUsed = contextEffectiveUsed(accounting);
  const percent = contextUtilizationPercent(accounting);
  const countKind = { exact: '精确分词', estimated: '估算', mixed: '总量由模型报告，分类为估算' }[accounting.token_count_kind];
  const fold = { none: '正常', soft: '达到软压缩阈值', hard_required: '达到硬容量' }[accounting.fold_state];
  const summary = el('div', 'token-stats-summary');
  const label = el('div', 'token-context-label');
  label.append(el('span', undefined, '输入占用'));
  if (percent !== null) {
    label.append(el('strong', undefined, `${percent}%`));
    const meter = el('progress', 'token-context-meter');
    meter.max = accounting.input_capacity_tokens;
    meter.value = effectiveUsed;
    meter.setAttribute('aria-label', '有效输入容量占用');
    summary.append(label, meter);
  } else {
    label.append(el('span', 'token-stats-note', '有效输入容量未提供'));
    summary.append(label);
  }
  const estimatedUsed = accounting.used_tokens;
  const primaryRows = [
    ['已用输入', formatTokenCount(effectiveUsed)],
    ['有效输入容量（压缩口径）', formatTokenCount(accounting.input_capacity_tokens)],
  ];
  if (Number.isFinite(estimatedUsed) && estimatedUsed !== effectiveUsed) {
    primaryRows.push(['估算分类合计', formatTokenCount(estimatedUsed)]);
  }
  summary.append(tokenStatsRows(primaryRows, 'token-stats-primary'));
  const outputBudget = Number.isFinite(accounting.output_budget_tokens)
    ? accounting.output_budget_tokens : accounting.output_reservation_tokens;
  const safety = Number.isFinite(accounting.safety_margin_tokens)
    ? accounting.safety_margin_tokens : accounting.headroom_tokens;
  const rows = [
    ['模型窗口（仅展示口径）', formatTokenCount(accounting.context_window_tokens)],
    ['软压缩阈值', formatTokenCount(accounting.compact_at_tokens)],
    ['输出预算', formatTokenCount(outputBudget)],
    ['输出上限', formatTokenCount(accounting.output_limit_tokens)],
    ['安全余量', formatTokenCount(safety)],
    ['压缩预留', formatTokenCount(accounting.compaction_reserve_tokens)],
    ['压缩状态', fold ?? accounting.fold_state ?? '未提供'],
    ['统计方式', countKind ?? accounting.token_count_kind ?? '未提供'],
  ];
  return [summary, tokenStatsRows(rows)];
}

function tokenUsagePanel(usage) {
  const { session, goal } = telemetryProjection(current);
  const parts = [];
  if (goal) {
    const budget = goal.budget;
    const limits = budget?.limits;
    const rows = [['Token', goal.tokens], ['费用', goal.cost]];
    if (Number.isFinite(budget?.duration_ms)) rows.push(['时长', budgetDurationText(budget.duration_ms)]);
    if (limits?.max_model_tokens != null) rows.push(['Token 上限', formatTokenCount(limits.max_model_tokens)]);
    if (limits?.max_cost_usd_micros != null) rows.push(['费用上限', budgetCostText(limits.max_cost_usd_micros)]);
    if (limits?.max_duration_ms != null) rows.push(['时长上限', budgetDurationText(limits.max_duration_ms)]);
    parts.push(el('p', 'token-stats-note', '目标累计'), tokenStatsRows(rows));
  }
  parts.push(
    el('p', 'token-stats-note', '会话累计'),
    tokenStatsRows([['Token', session.tokens], ['费用', session.cost]]),
  );
  if (usage) parts.push(
    el('p', 'token-stats-note', '最近一次模型请求'),
    tokenStatsRows([
      ['输入', formatTokenCount(usage.input_tokens)],
      ['输出', formatTokenCount(usage.output_tokens)],
      ['缓存读（计入输入）', formatTokenCount(usage.cached_input_tokens)],
      ['推理（计入输出）', usage.reasoning_tokens == null ? '未上报' : formatTokenCount(usage.reasoning_tokens)],
    ]),
  );
  return parts;
}

function paintTokenStats(dialog) {
  if (dialog.dataset.owner !== current?.session.id) { dialog.close(); return; }
  const mode = dialog.dataset.section;
  for (const tab of dialog.querySelectorAll('[role="tab"]')) {
    const active = tab.dataset.section === mode;
    tab.setAttribute('aria-selected', String(active));
    tab.tabIndex = active ? 0 : -1;
  }
  const panel = dialog.querySelector('[role="tabpanel"]');
  panel.setAttribute('aria-labelledby', `token-stats-tab-${mode}`);
  panel.replaceChildren(...(mode === 'context' ? tokenContextPanel(current.contextUsage) : tokenUsagePanel(current.usage)));
}

function openTokenStats(section) {
  if (!current) return;
  const existing = $('token-stats-dialog');
  if (existing?.open) {
    if (existing.dataset.owner !== current.session.id) existing.close();
    else {
      existing.dataset.section = section;
      paintTokenStats(existing);
      $(`token-stats-tab-${section}`).focus();
      return;
    }
  }
  const anchor = document.activeElement;
  const dialog = el('dialog', 'modal token-stats-dialog');
  dialog.id = 'token-stats-dialog';
  dialog.dataset.owner = current.session.id;
  dialog.dataset.section = section;
  dialog.setAttribute('aria-labelledby', 'token-stats-title');
  const card = el('div', 'modal-card');
  const head = el('header', 'modal-head token-stats-head');
  const title = el('h2', undefined, '模型统计');
  title.id = 'token-stats-title';
  const close = iconButton('close', '关闭模型统计', { size: 16 });
  head.append(title, close);
  const tabs = el('div', 'token-stats-tabs');
  tabs.setAttribute('role', 'tablist');
  tabs.setAttribute('aria-label', '统计类型');
  const panel = el('section', 'token-stats-panel');
  panel.id = 'token-stats-panel';
  panel.setAttribute('role', 'tabpanel');
  panel.tabIndex = 0;
  const select = mode => {
    dialog.dataset.section = mode;
    paintTokenStats(dialog);
    panel.scrollTop = 0;
  };
  for (const [mode, label] of [['context', '上下文'], ['usage', 'Token 用量']]) {
    const tab = el('button', undefined, label);
    tab.type = 'button';
    tab.id = `token-stats-tab-${mode}`;
    tab.dataset.section = mode;
    tab.setAttribute('role', 'tab');
    tab.setAttribute('aria-controls', panel.id);
    tab.addEventListener('click', () => select(mode));
    tabs.append(tab);
  }
  tabs.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const mode = event.key === 'Home' || (event.key !== 'End' && dialog.dataset.section === 'usage') ? 'context' : 'usage';
    select(mode);
    $(`token-stats-tab-${mode}`).focus();
  });
  card.append(head, tabs, panel);
  dialog.append(card);
  document.body.append(dialog);
  dialog.addEventListener('close', () => {
    dialog.remove();
    if (anchor?.isConnected) anchor.focus();
    else $('message').focus();
    window.dispatchEvent(new Event('ui-overlay-change'));
  }, { once: true });
  close.addEventListener('click', () => dialog.close());
  paintTokenStats(dialog);
  dialog.showModal();
  $(`token-stats-tab-${section}`).focus();
  window.dispatchEvent(new Event('ui-overlay-change'));
}

/** Read the runtime's structured health report. The event is the answer; a
 *  query that never answers rejects instead of showing invented health. */
const diagnosticRequests = new Map(); // query_id -> {resolve, reject, timer}
function requestDiagnostics() {
  const sessionId = current?.session?.id;
  if (!sessionId) return Promise.reject(new Error('没有选中的会话'));
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      diagnosticRequests.delete(queryId);
      reject(new Error('15 秒内没有收到 Runtime 诊断结果'));
    }, 15000);
    diagnosticRequests.set(queryId, { resolve, reject, timer });
    deliver({
      type: 'query_diagnostics',
      requester_session_id: sessionId,
      query_id: queryId,
      locale: 'zh',
    }).catch(error => {
      const pending = diagnosticRequests.get(queryId);
      if (pending) { clearTimeout(pending.timer); diagnosticRequests.delete(queryId); }
      reject(error);
    });
  });
}

const DIAGNOSTIC_STATUS_LABELS = {
  pass: '通过', warn: '警告', fail: '失败', unknown: '未知',
  not_checked: '未检查', not_applicable: '不适用',
};

function openDiagnosticsDialog(report) {
  const dialog = el('dialog', 'modal diagnostics-dialog');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '诊断'));
  const close = iconButton('close', '关闭诊断', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'diagnostics-body');
  const findings = Array.isArray(report?.findings) ? report.findings : [];
  if (!findings.length) body.append(el('p', 'settings-note', 'Runtime 没有返回诊断发现。'));
  for (const finding of findings) {
    const row = el('div', 'diagnostic-row');
    row.dataset.status = String(finding.status ?? 'unknown');
    const title = el('div', 'diagnostic-title');
    title.append(
      el('span', 'diagnostic-status', DIAGNOSTIC_STATUS_LABELS[finding.status] ?? String(finding.status ?? '未知')),
      el('span', 'diagnostic-id', [finding.id, finding.subject].filter(Boolean).join(' · ')),
      el('span', 'diagnostic-severity', ({ info: '信息', warning: '警告', error: '错误' })[finding.severity] ?? ''),
    );
    row.append(title);
    for (const line of finding.evidence ?? []) row.append(el('pre', 'diagnostic-evidence', line));
    body.append(row);
  }
  if (report?.generated_at) body.append(el('p', 'settings-note', `生成时间：${report.generated_at}`));
  card.append(head, body, el('div', 'modal-actions'));
  const actions = card.querySelector('.modal-actions');
  const done = el('button', 'button primary small', '关闭');
  done.type = 'button';
  actions.append(done);
  dialog.append(card);
  document.body.append(dialog);
  done.addEventListener('click', () => dialog.close());
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => dialog.remove(), { once: true });
  dialog.showModal();
  done.focus();
}

function openCheckpointDialog() {
  const checkpoints = current?.session?.checkpoints ?? [];
  if (!checkpoints.length) { composerError('当前会话没有可恢复的检查点'); return; }
  const dialog = el('dialog', 'modal checkpoint-dialog');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '恢复检查点'));
  const close = iconButton('close', '关闭检查点', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'checkpoint-list');
  body.append(el('p', 'settings-note', '恢复会截断此后的对话记录，并保留当前工作区文件。'));
  for (const checkpoint of [...checkpoints].reverse()) {
    const row = el('div', 'checkpoint-row');
    row.append(
      el('span', 'checkpoint-label', checkpoint.label || checkpoint.id),
      el('span', 'checkpoint-ordinal', `${checkpoint.ordinal} 条消息`),
    );
    const restore = el('button', 'button secondary small', '恢复');
    restore.type = 'button';
    restore.addEventListener('click', () => {
      dialog.close();
      action(async () => {
        const ok = await confirmDialog({
          title: '恢复检查点',
          body: `将对话恢复到「${checkpoint.label || checkpoint.id}」。之后的对话记录会被截断，工作区文件不会被还原。`,
          confirm: '恢复', danger: true,
        });
        if (!ok) return;
        await deliver({ type: 'restore_checkpoint', session_id: current.session.id, checkpoint_id: checkpoint.id });
        await refreshMetadata();
        reloadHistory();
        toast('已请求恢复检查点', { tone: 'success', holdMs: 2400 });
      }, { onError: composerError, clearGlobal: false });
    });
    row.append(restore);
    body.append(row);
  }
  card.append(head, body);
  dialog.append(card);
  document.body.append(dialog);
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => dialog.remove(), { once: true });
  dialog.showModal();
}

async function openRecoveryDialog() {
  let calls = current?.session?.interrupted_tool_calls ?? [];
  if (!calls.length) {
    // This view's snapshot can predate a rejection the runtime refused after
    // it was taken. The runtime is the authority for the gate, so ask it once
    // before telling the person there is nothing to confirm.
    await refreshMetadata();
    calls = current?.session?.interrupted_tool_calls ?? [];
  }
  if (!calls.length) { composerError('当前没有需要确认的中断调用'); return; }
  const dialog = el('dialog', 'modal recovery-dialog');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '确认中断的调用'));
  const close = iconButton('close', '关闭恢复确认', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'recovery-body');
  body.append(el('p', 'settings-note', '这些调用在运行时崩溃时没有结果。确认表示你承认它们的结果未知；Runtime 之后才允许继续。'));
  for (const call of calls) {
    const row = el('div', 'recovery-row');
    row.append(
      el('code', 'recovery-tool', call.tool || '工具'),
      el('span', 'recovery-call', call.call_id),
      el('span', 'recovery-state', call.pending_approval ? '等待批准时中断' : String(call.state ?? 'unknown')),
    );
    body.append(row);
  }
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary small', '取消');
  cancel.type = 'button';
  const confirm = el('button', 'button danger small', '确认结果未知');
  confirm.type = 'button';
  actions.append(cancel, confirm);
  card.append(head, body, actions);
  dialog.append(card);
  document.body.append(dialog);
  cancel.addEventListener('click', () => dialog.close());
  close.addEventListener('click', () => dialog.close());
  confirm.addEventListener('click', () => {
    dialog.close();
    action(async () => {
      await deliver({ type: 'acknowledge_crash_window', session_id: current.session.id });
      await refreshMetadata();
      reloadHistory();
      toast('已确认中断调用的结果未知', { tone: 'success', holdMs: 2600 });
    }, { onError: composerError, clearGlobal: false });
  });
  dialog.addEventListener('close', () => dialog.remove(), { once: true });
  dialog.showModal();
}

/* ------------------------------------------------------- cross-session memory */

const MEMORY_SCOPE_LABELS = { global: '全局', workspace: '工作区' };
const MEMORY_KIND_LABELS = { manifest: '索引', topic: '主题', observation: '观察', archive: '归档', other: '文件' };
const MEMORY_ACTIVITY_LABELS = { idle: '空闲', capturing: '正在捕获', dreaming: '正在整理', failed: '上次记忆任务失败' };
/** The runtime answers a memory query immediately; a missed answer is unknown. */
const MEMORY_STATUS_TIMEOUT_MS = 15000;
const MEMORY_POLL_INTERVAL_MS = 4000;

function memorySessionId() {
  return current?.session?.id ?? null;
}

function memoryFileFor(scope, path) {
  const status = memoryView.status;
  const bucket = status ? (scope === 'global' ? status.global : status.workspace) : null;
  return bucket?.files?.find(file => file.scope === scope && file.path === path) ?? null;
}

function clearMemoryTimers() {
  if (memoryView.statusTimer) { clearTimeout(memoryView.statusTimer); memoryView.statusTimer = null; }
}

function stopMemoryPolling() {
  if (!memoryView.pollTimer) return;
  clearInterval(memoryView.pollTimer);
  memoryView.pollTimer = null;
}

/**
 * Drop the projection when the selected session changes. A memory answer is
 * bound to one session's stream, so it cannot paint another session's page.
 */
function resetMemoryForSessionChange() {
  stopMemoryPolling();
  clearMemoryTimers();
  if (memoryActions.drop()) {
    // The outcome arrives on the old session's stream; this page can no longer
    // observe it, so it is unknown here rather than assumed to have finished.
    clearTimeout(memoryActionTimer);
    memoryActionTimer = null;
    toast('已切换会话；上一个记忆操作的结果未在本页确认。', { tone: 'warning', holdMs: 5000 });
  }
  if (memoryView.dialog) {
    const dialog = memoryView.dialog;
    dialog.close();
    // The close event lands on a later task; clear the projection now so a
    // stale answer cannot paint a dialog that belongs to the old session.
    memoryView = emptyMemoryView();
    dialog.remove();
    return;
  }
  memoryView = emptyMemoryView();
}

function openMemoryDialog() {
  if (!memorySessionId()) { composerError('请先选择或新建会话'); return; }
  if (memoryView.dialog) { requestMemoryStatus({ silent: true }); return; }
  const dialog = el('dialog', 'modal memory-dialog');
  dialog.id = 'memory-dialog';
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '跨会话记忆'));
  const close = iconButton('close', '关闭记忆', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'memory-body');
  const actions = el('div', 'memory-actions');
  card.append(head, body, actions);
  dialog.append(card);
  document.body.append(dialog);
  memoryView.dialog = dialog;
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => {
    dialog.remove();
    // A session switch may already have replaced this projection; only the
    // dialog that still owns it may reset its state.
    if (memoryView.dialog !== dialog) return;
    stopMemoryPolling();
    clearMemoryTimers();
    memoryView = emptyMemoryView();
  }, { once: true });
  memoryView.loading = true;
  paintMemoryDialog({ force: true });
  dialog.showModal();
  requestMemoryStatus();
  startMemoryPolling();
}

function startMemoryPolling() {
  if (memoryView.pollTimer) return;
  memoryView.pollTimer = setInterval(() => {
    // Capture and Dream advance asynchronously. The runtime is the only
    // authority for both, so the open page re-reads its projection instead of
    // extrapolating from an earlier answer.
    if (!memoryView.dialog || document.hidden || memoryView.statusQuery) return;
    requestMemoryStatus({ silent: true });
  }, MEMORY_POLL_INTERVAL_MS);
}

function requestMemoryStatus({ silent = false } = {}) {
  const sessionId = memorySessionId();
  if (!sessionId || !memoryView.dialog || memoryView.statusQuery) return;
  const queryId = crypto.randomUUID();
  memoryView.statusQuery = queryId;
  if (!silent) {
    memoryView.loading = true;
    memoryView.error = null;
    paintMemoryDialog();
  }
  memoryView.statusTimer = setTimeout(() => {
    if (memoryView.statusQuery !== queryId) return;
    memoryView.statusQuery = null;
    memoryView.statusTimer = null;
    memoryView.loading = false;
    memoryView.error = '15 秒内没有收到运行时记忆状态。';
    paintMemoryDialog();
  }, MEMORY_STATUS_TIMEOUT_MS);
  deliver({ type: 'query_memory', session_id: sessionId, query_id: queryId }).catch(error => {
    if (memoryView.statusQuery !== queryId) return;
    clearTimeout(memoryView.statusTimer);
    memoryView.statusTimer = null;
    memoryView.statusQuery = null;
    memoryView.loading = false;
    memoryView.error = error.message;
    paintMemoryDialog();
  });
}

function onMemoryLoaded(queryId, status) {
  if (memoryView.statusQuery !== queryId) return; // a stale answer never paints
  clearTimeout(memoryView.statusTimer);
  memoryView.statusTimer = null;
  memoryView.statusQuery = null;
  memoryView.status = status ?? null;
  memoryView.loading = false;
  // An action's failure detail outlives this poll; only a refresh or the next
  // action clears it. Painting a successful status must not erase it.
  // A file the new listing no longer has cannot stay selected or previewed.
  if (memoryView.selected && !memoryFileFor(memoryView.selected.scope, memoryView.selected.path)) {
    memoryView.selected = null;
    memoryView.preview = null;
    memoryView.previewLoading = false;
    memoryView.previewError = null;
    memoryView.previewQuery = null;
  }
  paintMemoryDialog();
}

function readMemoryPreview(scope, path) {
  const sessionId = memorySessionId();
  if (!sessionId) return;
  memoryView.selected = { scope, path };
  memoryView.preview = null;
  memoryView.previewLoading = true;
  memoryView.previewError = null;
  paintMemoryDialog();
  const queryId = crypto.randomUUID();
  memoryView.previewQuery = queryId;
  deliver({
    type: 'read_memory_file',
    session_id: sessionId,
    query_id: queryId,
    scope,
    path,
  }).catch(error => {
    if (memoryView.previewQuery !== queryId) return;
    memoryView.previewQuery = null;
    memoryView.previewLoading = false;
    memoryView.previewError = error.message;
    paintMemoryDialog();
  });
}

function onMemoryFileLoaded(queryId, file) {
  if (memoryView.previewQuery !== queryId) return; // a stale read never paints
  memoryView.previewQuery = null;
  memoryView.previewLoading = false;
  if (memoryView.selected?.scope !== file.scope || memoryView.selected?.path !== file.path) return;
  memoryView.preview = file.error ? null : file;
  memoryView.previewError = file.error ?? null;
  paintMemoryDialog();
}

/**
 * Send one typed management command. The runtime's `MemoryActionFinished` is
 * the only outcome; the pending label never states that the work succeeded.
 */
function sendMemoryAction(command, label) {
  const sessionId = memorySessionId();
  if (!sessionId) { composerError('请先选择或新建会话'); return; }
  if (memoryActions.current()) {
    const busy = '上一个记忆操作仍在进行，请稍候。';
    memoryView.error = busy;
    if (memoryView.dialog) paintMemoryDialog(); else composerError(busy);
    return;
  }
  const queryId = crypto.randomUUID();
  memoryActions.begin(queryId, label);
  memoryActionTimer = setTimeout(() => {
    // The bound is a report, not a cancellation: the tracker keeps the action
    // pending until the runtime answers, and a late answer is still real.
    if (!memoryActions.expired()) return;
    memoryActions.drop();
    memoryActionTimer = null;
    const unknown = '长时间未收到运行结果，结果未知。请刷新记忆状态确认。';
    if (memoryView.dialog) { memoryView.notice = null; memoryView.error = unknown; paintMemoryDialog(); }
    toast(unknown, { tone: 'warning', holdMs: 6000 });
  }, MEMORY_ACTION_SETTLE_MS);
  toast(`已提交${label}，等待运行时结果…`, { tone: 'info', holdMs: 2600 });
  if (memoryView.dialog) paintMemoryDialog();
  deliver({ ...command, session_id: sessionId, query_id: queryId }).catch(error => {
    const pending = memoryActions.current();
    if (pending?.queryId !== queryId) return;
    memoryActions.settle(queryId);
    clearTimeout(memoryActionTimer);
    memoryActionTimer = null;
    toast(`记忆操作未送达：${error.message}`, { tone: 'error', holdMs: 5000 });
    if (memoryView.dialog) { memoryView.notice = null; memoryView.error = error.message; paintMemoryDialog(); }
  });
}

function onMemoryActionFinished(queryId, result) {
  const settled = memoryActions.settle(queryId);
  if (settled?.duplicate) return; // one outcome per command, even on a repeat
  if (settled) {
    clearTimeout(memoryActionTimer);
    memoryActionTimer = null;
  }
  const label = settled?.label ?? '记忆操作';
  const message = `${label}${result.ok ? '完成' : '失败'} · ${result.message}`;
  toast(message, { tone: result.ok ? 'success' : 'error', holdMs: result.ok ? 3800 : 6500 });
  if (!memoryView.dialog) return;
  // Every management action can rewrite the files around the selection; drop
  // the preview so the page paints the store's current bytes instead of the
  // copy it read before the action settled.
  memoryView.preview = null;
  memoryView.previewLoading = false;
  memoryView.previewError = null;
  memoryView.selected = null;
  memoryView.error = result.ok ? null : result.message;
  memoryView.notice = result.ok ? message : null;
  requestMemoryStatus({ silent: true });
  paintMemoryDialog();
}

function consumeMemoryEvent(frame) {
  if (frame?.event !== 'runtime') return false;
  const type = String(frame.data?.type ?? '');
  if (!type.startsWith('memory_')) return false;
  // A memory answer belongs to the session whose stream carried it. Another
  // session's answer is still not conversation state; consume it either way.
  if (frame.session_id !== memorySessionId()) return true;
  const data = frame.data;
  if (type === 'memory_loaded') { onMemoryLoaded(data.query_id, data.status); return true; }
  if (type === 'memory_file_loaded') { onMemoryFileLoaded(data.query_id, data.file); return true; }
  if (type === 'memory_action_finished') { onMemoryActionFinished(data.query_id, data.result); return true; }
  return true;
}

function toggleMemorySession() {
  const status = memoryView.status;
  if (!status) return;
  if (status.rollout === 'off') {
    memoryView.error = `记忆已被配置关闭（rollout = "off"）。配置文件：${status.config_path}`;
    paintMemoryDialog();
    return;
  }
  sendMemoryAction({ type: 'toggle_memory', enabled: !status.enabled }, status.enabled ? '暂停记忆' : '恢复记忆');
}

function runMemoryDreamNow(batch) {
  const status = memoryView.status;
  if (!status?.enabled) {
    memoryView.error = '记忆当前未启用，无法执行该操作。';
    paintMemoryDialog();
    return;
  }
  sendMemoryAction({ type: 'run_memory_dream', batch }, batch ? '批量记忆整理' : '记忆整理');
}

function flushMemoryNow() {
  const status = memoryView.status;
  if (!status?.enabled) {
    memoryView.error = '记忆当前未启用，无法执行该操作。';
    paintMemoryDialog();
    return;
  }
  sendMemoryAction({ type: 'flush_memory' }, '记忆捕获刷新');
}

function forgetMemoryFile() {
  const selected = memoryView.selected;
  const preview = memoryView.preview;
  const file = selected ? memoryFileFor(selected.scope, selected.path) : null;
  if (!file || !file.deletable) {
    memoryView.error = '这个文件不能在此遗忘：索引与受保护文件只能由运行时维护。';
    paintMemoryDialog();
    return;
  }
  if (!preview || preview.error || preview.truncated || !preview.content_hash) {
    memoryView.error = '请先完整读取所选文件再遗忘。';
    paintMemoryDialog();
    return;
  }
  void (async () => {
    const ok = await confirmDialog({
      title: '遗忘记忆文件',
      body: `将从${MEMORY_SCOPE_LABELS[file.scope] ?? file.scope}作用域遗忘「${file.path}」。运行时先写入遗忘记录再移除文件；已提交的内容无法恢复。`,
      confirm: '遗忘', danger: true,
    });
    if (!ok) return;
    // The digest binds the tombstone to exactly the bytes that were shown; a
    // file that changed since then is refused by the store instead of deleted.
    sendMemoryAction({
      type: 'forget_memory',
      scope: file.scope,
      path: file.path,
      content_hash: preview.content_hash,
    }, '遗忘');
  })();
}

function memoryButton(label, onClick, { disabled = false, title } = {}) {
  const button = el('button', 'button secondary small', label);
  button.type = 'button';
  button.disabled = !!disabled;
  if (title) button.title = title;
  if (!disabled) button.addEventListener('click', onClick);
  return button;
}

function memoryScopesText(scope) {
  return [
    `待捕获 ${scope.pending_capture_jobs}`,
    `运行 ${scope.running_capture_jobs}`,
    `重试 ${scope.retry_capture_jobs}`,
    `失败 ${scope.failed_capture_jobs}`,
    `已完成 ${scope.completed_capture_jobs}`,
    `待整理 ${scope.pending_observations}`,
    `归档 ${scope.archive_count}`,
    `已遗忘 ${scope.tombstone_count}`,
    `Dream ${scope.dream_lease}`,
  ].join(' · ');
}

/**
 * The inputs the page renders from. Polling repaints only when one of them
 * changed, so a quiet store does not reset the reader's preview scroll every
 * four seconds.
 */
function currentMemorySignature() {
  const view = memoryView;
  return JSON.stringify({
    status: view.status,
    loading: view.loading,
    error: view.error,
    notice: view.notice,
    selected: view.selected,
    preview: view.preview ? {
      scope: view.preview.scope,
      path: view.preview.path,
      hash: view.preview.content_hash,
      truncated: view.preview.truncated,
      total: view.preview.total_bytes,
    } : null,
    previewLoading: view.previewLoading,
    previewError: view.previewError,
    action: memoryActions.current()?.queryId ?? null,
  });
}

function paintMemoryDialog({ force = false } = {}) {
  const dialog = memoryView.dialog;
  if (!dialog) return;
  const signature = currentMemorySignature();
  if (!force && signature === memoryView.paintSignature) return;
  memoryView.paintSignature = signature;
  const body = dialog.querySelector('.memory-body');
  const actions = dialog.querySelector('.memory-actions');
  const status = memoryView.status;
  body.replaceChildren();
  actions.replaceChildren();

  if (!status) {
    body.append(el('div', 'memory-empty', memoryView.loading ? '正在读取记忆…' : '尚未取得运行时记忆状态。'));
  } else {
    const summary = el('div', 'memory-summary');
    summary.append(el('span', 'memory-rollout', `rollout: ${status.rollout}`));
    summary.append(el('span', 'memory-state', status.enabled ? '本会话已开启' : (status.rollout === 'off' ? '配置已关闭' : '本会话已暂停')));
    summary.append(el('span', 'memory-note', `捕获 ${status.capture_enabled ? '开' : '关'} · 自动整理 ${status.automatic_dream_enabled ? '开' : '关'} · 手动整理 ${status.manual_dream_enabled ? '开' : '关'} · 批量整理 ${status.batch_dream_enabled ? '开' : '关'}`));
    if (status.activity?.active) {
      summary.append(el('span', 'memory-activity', MEMORY_ACTIVITY_LABELS[status.activity.kind] ?? status.activity.kind));
    }
    if (status.activity?.last_error) {
      summary.append(el('span', 'memory-error', `上次记忆任务失败：${status.activity.last_error}`));
    }
    if (status.workspace_ephemeral) summary.append(el('span', 'memory-note', '临时工作目录不保存工作区记忆。'));
    if (status.session) {
      summary.append(el('span', 'memory-note', `本会话：已捕获 ${status.session.captured} · 待处理 ${status.session.pending} · 失败 ${status.session.failed}`));
    }
    body.append(summary);

    const panes = el('div', 'memory-panes');
    const list = el('div', 'memory-list');
    for (const scope of [status.global, status.workspace]) {
      const group = el('div', 'memory-scope');
      const heading = el('div', 'memory-scope-head');
      heading.append(
        el('span', undefined, MEMORY_SCOPE_LABELS[scope.scope] ?? scope.scope),
        el('span', 'memory-scope-root', scope.root),
      );
      group.append(heading);
      group.append(el('div', 'memory-counters', memoryScopesText(scope)));
      if (scope.error) {
        group.append(el('div', 'memory-scope-error', `无法读取该作用域：${scope.error}`));
      } else if (!scope.files.length) {
        group.append(el('div', 'memory-empty', '暂无记忆'));
      }
      let lastKind = null;
      for (const file of scope.files) {
        if (file.kind !== lastKind) {
          lastKind = file.kind;
          group.append(el('div', 'memory-kind', MEMORY_KIND_LABELS[file.kind] ?? file.kind));
        }
        const button = el('button', 'memory-file');
        button.type = 'button';
        const selected = memoryView.selected?.scope === file.scope && memoryView.selected?.path === file.path;
        button.setAttribute('aria-selected', String(selected));
        button.append(
          el('span', 'memory-file-path', file.path),
          el('span', 'memory-file-meta', `${file.bytes} B`),
        );
        button.title = `${file.scope} · ${file.path}`;
        button.addEventListener('click', () => { if (!selected) readMemoryPreview(file.scope, file.path); });
        group.append(button);
      }
      list.append(group);
    }
    const previewPane = el('div', 'memory-preview');
    paintMemoryPreview(previewPane);
    panes.append(list, previewPane);
    body.append(panes);
  }

  if (memoryView.error) body.append(el('div', 'memory-error', memoryView.error));
  else if (memoryView.notice) body.append(el('div', 'memory-notice', memoryView.notice));
  const pendingMemoryAction = memoryActions.current();
  if (pendingMemoryAction) body.append(el('div', 'memory-notice', `正在等待运行时完成${pendingMemoryAction.label}…`));

  const busy = !!memoryActions.current();
  const statusKnown = !!status;
  const canAct = !!status?.enabled && !busy;
  const refresh = memoryButton('刷新', () => requestMemoryStatus(), { disabled: memoryView.loading || busy });
  const dream = memoryButton('整理', () => runMemoryDreamNow(false), {
    disabled: !canAct || !status?.manual_dream_enabled,
    title: !status?.manual_dream_enabled ? '当前配置未启用手动整理' : '运行一次 Dream 整理',
  });
  const batch = memoryButton('批量整理', () => runMemoryDreamNow(true), {
    disabled: !canAct || !status?.batch_dream_enabled,
    title: status && !status.batch_dream_enabled ? '当前配置未启用批量整理' : '运行有界的批量 Dream',
  });
  const flush = memoryButton('立即捕获', () => flushMemoryNow(), {
    disabled: !canAct || !status?.capture_enabled,
    title: status && !status.capture_enabled ? '当前配置未启用自动捕获' : '立即捕获本会话已结算的回合',
  });
  const toggle = memoryButton(status?.enabled ? '暂停本会话记忆' : '恢复本会话记忆', () => toggleMemorySession(), {
    disabled: !statusKnown || busy || status?.rollout === 'off',
    title: status?.rollout === 'off' ? `记忆已被配置关闭；修改 ${status?.config_path ?? 'config.toml'} 后运行 /reload` : undefined,
  });
  const close = memoryButton('关闭', () => memoryView.dialog?.close());
  actions.append(refresh, dream, batch, flush, toggle, close);
  if (status) actions.title = `配置文件：${status.config_path}`;
}

function paintMemoryPreview(host) {
  const selected = memoryView.selected;
  host.append(el('div', 'memory-preview-head', selected ? `${MEMORY_SCOPE_LABELS[selected.scope] ?? selected.scope} · ${selected.path}` : '记忆内容'));
  if (!selected) {
    host.append(el('div', 'memory-empty', '选择一个记忆查看内容。记忆文件是普通 Markdown；运行时只读取当前作用域内的文件。'));
    return;
  }
  if (memoryView.previewLoading) {
    host.append(el('div', 'memory-empty', '正在读取…'));
    return;
  }
  if (memoryView.previewError) {
    host.append(el('div', 'memory-error', memoryView.previewError));
    return;
  }
  const preview = memoryView.preview;
  if (!preview) {
    host.append(el('div', 'memory-empty', '尚未读取该文件。'));
    return;
  }
  // Memory content is untrusted input. It is painted as text, never parsed as
  // HTML or promoted to a control instruction.
  host.append(el('pre', 'memory-content', preview.content));
  if (preview.truncated) {
    host.append(el('div', 'memory-note', `文件较大（${preview.total_bytes} 字节），仅显示前一部分；截断的预览不能用于遗忘。`));
  }
  const file = memoryFileFor(selected.scope, selected.path);
  if (file?.deletable && !preview.truncated && preview.content_hash) {
    const forget = memoryButton('遗忘此文件', () => forgetMemoryFile(), { disabled: !!memoryActions.current() });
    host.append(forget);
  }
}

async function confirmPermissionContract() {
  const ok = await confirmDialog({
    title: '迁移到权限契约 V2',
    body: '此会话之后的执行将按 V2 的资源边界和审批语义运行。已有批准不会自动扩展。',
    confirm: '迁移到 V2', danger: true,
  });
  if (!ok) return;
  await deliver({
    type: 'set_permission_profile',
    session_id: current.session.id,
    mode: current.session.mode,
    contract: 'v2',
  });
  await refreshMetadata();
  toast('已迁移到权限契约 V2', { tone: 'success', holdMs: 2400 });
}

/** The side-question surface. It is chrome, never transcript: a side answer
 *  has its own lifecycle and stopping it must not stop the main turn. */
function renderBtw() {
  const panel = $('btw-panel');
  if (!panel) return;
  const btw = current?.btw ?? null;
  panel.hidden = !btw;
  if (!btw) return;
  $('btw-question').textContent = btw.question || '侧边提问';
  const answer = $('btw-answer');
  answer.replaceChildren();
  const body = el('div', 'markdown');
  const text = btw.text || (btw.status === 'running' ? '' : '（无回答）');
  if (text) renderMarkdown(body, text);
  answer.append(body);
  const status = btw.status === 'running' ? '思考中…'
    : btw.status === 'cancelled' ? '已停止（保留已有回答）'
      : btw.status === 'failed' ? `失败：${btw.error ?? '未知错误'}` : '';
  if (status) answer.append(el('p', 'btw-status', status));
  const tools = (btw.tools ?? []).map(tool => `${tool.tool}${tool.status === 'running' ? ' · 运行中' : tool.status === 'failed' ? ' · 失败' : ''}`).join('，');
  if (tools) answer.append(el('p', 'btw-tools', `工具：${tools}`));
  $('btw-stop').hidden = btw.status !== 'running';
}

function userShellNode(shell) {
  const row = el('div', 'user-shell-row');
  row.dataset.key = `shell:${shell.id}`;
  row.dataset.status = shell.status ?? 'unknown';
  // The durable row carries the exact command and cwd; a hover keeps the
  // working directory inspectable without widening the header.
  row.title = [shell.command, shell.cwd].filter(Boolean).join('\n');
  const running = ['running', 'background'].includes(shell.status);
  const head = el('div', 'user-shell-head');
  head.append(iconNode('terminal', { size: 14 }),
    el('span', 'user-shell-label', 'Ran (user)'),
    el('code', 'user-shell-command', shell.command || '（空命令）'));
  const labels = { running: '运行中', background: '后台运行', success: '成功', failed: '失败', cancelled: '已取消', unknown: '未知' };
  head.append(el('span', 'user-shell-status', labels[shell.status] ?? shell.status ?? 'unknown'));
  if (shell.exit_code !== null && shell.exit_code !== undefined) head.append(el('span', 'user-shell-exit', `exit ${shell.exit_code}`));
  if (running) {
    const stop = el('button', 'user-shell-action', '停止');
    stop.type = 'button';
    stop.addEventListener('click', () => {
      stop.disabled = true;
      Promise.resolve(api.cancelUserShell({ session_id: current.session.id, execution_id: shell.id }))
        .catch(error => toast(error.message, { tone: 'warning', holdMs: 4200 }));
    });
    head.append(stop);
  } else if (shell.command) {
    // A pipe-run command that turned out to need a terminal is recoverable
    // without the model and without guessing from its output.
    const again = el('button', 'user-shell-action', '在终端中运行');
    again.type = 'button';
    again.addEventListener('click', () => rerunUserShellInTerminal(shell.command));
    head.append(again);
  }
  row.append(head);
  const output = sanitizeOutputText(shell.output_tail ?? '');
  if (output) {
    const details = el('details', 'user-shell-output');
    details.open = true;
    details.append(el('summary', undefined, '输出'), el('pre', undefined, output));
    if (shell.output_truncated) details.append(el('p', 'user-shell-truncated', '较早输出已丢弃'));
    row.append(details);
  }
  return row;
}

let turnRailSignature = '';
let turnRailTurns = [];
let turnRailAnchors = [];
let turnRailActive = -1;

function hideTurnRail() {
  turnRailSignature = '';
  turnRailTurns = [];
  turnRailAnchors = [];
  turnRailActive = -1;
  const rail = $('turn-rail');
  if (!rail) return;
  rail.hidden = true;
  const list = rail.querySelector('.turn-rail-list');
  if (list) {
    list.replaceChildren();
    list.scrollTop = 0;
  }
  const question = rail.querySelector('.turn-rail-preview-question');
  const reply = rail.querySelector('.turn-rail-preview-reply');
  if (question) question.textContent = '';
  if (reply) {
    reply.textContent = '';
    reply.hidden = true;
  }
}

function turnPreviewQuestion(text) {
  return String(text ?? '').replace(/\s+/g, ' ').trim();
}

function turnPreviewExcerpt(text) {
  return String(text ?? '')
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, ' ')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^\s{0,3}(?:#{1,6}|>)\s+/gm, '')
    .replace(/^\s*(?:[-*+]|\d+\.)\s+/gm, '')
    .replace(/[*_~]+/g, '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 180);
}

function setActiveTurnRail(index) {
  const rail = $('turn-rail');
  if (!rail || turnRailActive === index) return;
  turnRailActive = index;
  let activeButton = null;
  rail.querySelectorAll('.turn-rail-dot').forEach((button, at) => {
    if (at === index) {
      button.setAttribute('aria-current', 'true');
      activeButton = button;
    } else button.removeAttribute('aria-current');
  });
  const list = rail.querySelector('.turn-rail-list');
  if (!list || !activeButton) return;
  const listRect = list.getBoundingClientRect();
  const buttonRect = activeButton.getBoundingClientRect();
  // Only the rail list scrolls: never scroll ancestors or the conversation body.
  if (buttonRect.top < listRect.top) list.scrollTop -= listRect.top - buttonRect.top;
  else if (buttonRect.bottom > listRect.bottom) list.scrollTop += buttonRect.bottom - listRect.bottom;
}

function updateTurnRailActive() {
  const rail = $('turn-rail');
  if (!rail || rail.hidden || !turnRailAnchors.length) return;
  const scroller = $('conversation-scroll');
  if (!scroller) return;
  const rect = scroller.getBoundingClientRect();
  const line = rect.top + Math.min(48, rect.height * 0.2);
  let active = 0;
  for (let index = 0; index < turnRailAnchors.length; index += 1) {
    const node = turnRailAnchors[index];
    if (!node?.isConnected) continue;
    if (node.getBoundingClientRect().top <= line) active = index;
    else break;
  }
  if (scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2) active = turnRailAnchors.length - 1;
  setActiveTurnRail(active);
}

function positionTurnRailPreview(button) {
  const rail = $('turn-rail');
  const preview = rail?.querySelector('.turn-rail-preview');
  const viewport = $('conversation-viewport');
  if (!rail || !preview || !viewport || !button) return;
  const railRect = rail.getBoundingClientRect();
  const dotRect = button.getBoundingClientRect();
  const viewportRect = viewport.getBoundingClientRect();
  const height = preview.offsetHeight;
  const margin = 12;
  const minCenter = viewportRect.top + margin + height / 2;
  const maxCenter = viewportRect.bottom - margin - height / 2;
  const dotCenter = dotRect.top + dotRect.height / 2;
  const center = minCenter <= maxCenter
    ? Math.min(Math.max(dotCenter, minCenter), maxCenter)
    : (viewportRect.top + viewportRect.bottom) / 2;
  preview.style.top = `${center - railRect.top}px`;
}

function showTurnRailPreview(index, button) {
  const rail = $('turn-rail');
  const preview = rail?.querySelector('.turn-rail-preview');
  const turn = turnRailTurns[index];
  if (!preview || !turn) return;
  const question = preview.querySelector('.turn-rail-preview-question');
  const reply = preview.querySelector('.turn-rail-preview-reply');
  if (question) question.textContent = turn.question || `第 ${index + 1} 轮`;
  if (reply) {
    reply.textContent = turn.reply || '';
    reply.hidden = !turn.reply;
  }
  positionTurnRailPreview(button);
}

function renderTurnRail(turnEntries = []) {
  const rail = $('turn-rail');
  if (!rail) return;
  const active = !!current && !isHome() && $('entry-page').hidden && activeView === 'chat' && !agentDrilldown;
  if (!active) { hideTurnRail(); return; }
  const anchors = new Map([...$('conversation').querySelectorAll('.message.user[data-message-id]')]
    .map(node => [node.dataset.messageId, node]));
  const turns = [];
  for (const entry of turnEntries) {
    const node = anchors.get(entry.id);
    if (!node) continue;
    turns.push({
      id: entry.id,
      question: turnPreviewQuestion(entry.question),
      reply: turnPreviewExcerpt(entry.finalText || entry.narrationText),
      node,
    });
  }
  if (turns.length < 2) { hideTurnRail(); return; }
  const list = rail.querySelector('.turn-rail-list');
  if (!list) { hideTurnRail(); return; }
  turnRailAnchors = turns.map(turn => turn.node);
  const signature = turns.map(turn => `${turn.id}\u0000${turn.question}`).join('\u0001');
  if (signature !== turnRailSignature || list.children.length !== turns.length) {
    list.replaceChildren();
    turns.forEach((turn, index) => {
      const button = el('button', 'turn-rail-dot');
      button.type = 'button';
      button.setAttribute('aria-label', `跳转到第 ${index + 1} 轮：${turn.question || `第 ${index + 1} 轮`}`);
      button.addEventListener('click', () => {
        setActiveTurnRail(index);
        turnRailAnchors[index]?.scrollIntoView({ block: 'start', behavior: 'smooth' });
      });
      const show = () => showTurnRailPreview(index, button);
      button.addEventListener('pointerenter', show);
      button.addEventListener('focus', show);
      list.append(button);
    });
    turnRailSignature = signature;
    turnRailActive = -1;
  }
  turnRailTurns = turns;
  rail.hidden = false;
  updateTurnRailActive();
}

function updateScrollBottom() {
  const button = $('scroll-bottom');
  if (!button) return;
  const scroller = $('conversation-scroll');
  const active = !!current && !isHome() && $('entry-page').hidden && activeView === 'chat' && !agentDrilldown;
  const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
  button.hidden = !active || distance < 160;
}

function updateConversationScrollChrome() {
  updateScrollBottom();
  updateTurnRailActive();
}

const scrollBottomObserver = typeof ResizeObserver === 'function' ? new ResizeObserver(updateConversationScrollChrome) : null;

/* ------------------------------------------------------------- trajectory */

const TRAJECTORY_IGNORED_EVENTS = new Set([
  'token_usage', 'context_usage', 'context_loaded', 'budget_loaded',
  'session_opened', 'session_updated', 'session_history_loaded',
  'skills_loaded', 'skill_loaded', 'global_tasks_loaded',
  'observability_loaded', 'session_list', 'runtime_ready', 'model_retrying',
  'turn_finalizing', 'diff_updated', 'diff_failed', 'attachment_added',
  'attachment_processing_failed', 'prompt_suggestion', 'project_rules_loaded',
  'context_updated', 'background_tasks_reconciled',
  'unfinished_goals_loaded', 'child_contribution_loaded',
  'child_history_loaded', 'child_history_appended', 'child_input_accepted',
  'child_followup_started', 'child_followup_finished',
]);

/**
 * A frame without `last_sequence` is UNKNOWN, not older: the client protocol
 * says the anchor is absent when unknown. Discarding such a frame silently
 * drops the runtime's settled status. Only a KNOWN, older anchor is stale.
 * @param {unknown} sequence
 */
function staleSequence(sequence) {
  return typeof sequence === 'number' && sequence < lastEventSeq;
}

function recordLiveTrajectory(event) {
  if (!current || !event) return;
  if (event.type === 'session_history_loaded') { liveTrajectory = []; liveTurnStartAt = null; liveTurnClosed = false; return; }
  if (TRAJECTORY_IGNORED_EVENTS.has(event.type)) return;
  const seed = event.type === 'user_message_added' && event.message?.kind == null;
  const startsTurn = seed && (liveTurnClosed || !liveTrajectory.some(entry => entry.turn_start));
  if (seed && liveTurnClosed) {
    liveTrajectory = [];
    liveTurnStartAt = null;
    liveTurnClosed = false;
  }
  if (liveTurnStartAt === null) liveTurnStartAt = Date.now();
  liveTrajectory.push({
    turn_elapsed_ms: Math.max(0, Date.now() - liveTurnStartAt),
    turn_start: startsTurn,
    event,
  });
  if (terminalEvents.has(event.type) || event.type === 'session_completed') liveTurnClosed = true;
  if (activeView === 'trajectory') scheduleTrajectory();
}

let trajectoryPaintPending = false;
function scheduleTrajectory() {
  if (trajectoryPaintPending) return;
  trajectoryPaintPending = true;
  requestAnimationFrame(() => {
    trajectoryPaintPending = false;
    if (activeView === 'trajectory') renderTrajectory();
  });
}

function trajectoryProjection() {
  return projectTrajectory(mergeTrajectoryEntries(history, liveTrajectory), { usage: current?.usage });
}

let activityProjection = null;
function conversationActivity() {
  const id = current.session.id;
  const settled = liveTurnClosed;
  const liveLength = settled ? liveTrajectory.length : 0;
  if (activityProjection?.id === id && activityProjection.history === history
    && activityProjection.live === liveTrajectory && activityProjection.liveLength === liveLength) return activityProjection.value;
  const entries = settled ? mergeTrajectoryEntries(history, liveTrajectory) : history;
  const value = settledTrajectoryActivity(projectTrajectory(entries).records);
  activityProjection = { id, history, live: liveTrajectory, liveLength, value };
  return value;
}

function trajectorySummary(record) {
  if (record.kind === 'tool') {
    const args = String(record.arguments ?? '').replace(/\s+/g, ' ').trim();
    const result = String(record.preview ?? '').replace(/\s+/g, ' ').trim();
    return `${record.toolName || '工具'} ${args}`.trim() + (result ? `  →  ${result}` : '');
  }
  if (record.kind === 'assistant') return record.text;
  return record.text;
}

function ensureTrajectoryDom() {
  const root = $('trajectory-root');
  if (root.dataset.ready === '1') return root;
  root.replaceChildren();
  const toolbar = el('div', 'trajectory-toolbar');
  toolbar.setAttribute('role', 'toolbar');
  toolbar.setAttribute('aria-label', '轨迹工具栏');
  const actions = el('div', 'trajectory-actions');
  const duration = el('button', 'trajectory-toggle');
  duration.type = 'button';
  duration.dataset.trajectoryAction = 'duration';
  duration.setAttribute('aria-label', '使用实际时长');
  duration.append(iconNode('clock', { size: 16 }), el('span', undefined, '时长'));
  duration.addEventListener('click', () => {
    trajectoryActualDuration = !trajectoryActualDuration;
    renderTrajectory();
  });
  const turns = el('button', 'trajectory-action');
  turns.type = 'button';
  turns.dataset.trajectoryAction = 'turns';
  turns.addEventListener('click', () => {
    trajectoryCollapseTurns = !trajectoryCollapseTurns;
    renderTrajectory();
  });
  const calls = el('button', 'trajectory-action');
  calls.type = 'button';
  calls.dataset.trajectoryAction = 'calls';
  calls.addEventListener('click', () => {
    trajectoryCollapseCalls = !trajectoryCollapseCalls;
    renderTrajectory();
  });
  actions.append(duration, turns, calls);
  const search = el('label', 'trajectory-search');
  search.append(iconNode('search', { size: 12 }));
  const input = el('input');
  input.type = 'search';
  input.id = 'trajectory-search';
  input.placeholder = '搜索';
  input.setAttribute('aria-label', '搜索轨迹');
  input.addEventListener('input', () => { trajectoryQuery = input.value; renderTrajectory(); });
  search.append(input);
  toolbar.append(actions, search);
  const timeline = el('div', 'trajectory-timeline');
  timeline.setAttribute('aria-label', '时间线概览；水平拖动可聚焦事件');
  const range = el('div', 'trajectory-range');
  range.hidden = true;
  const timeCursor = el('span', 'trajectory-time-cursor');
  timeCursor.hidden = true;
  timeline.append(range, timeCursor);
  const fractionAt = clientX => {
    const track = timeline.querySelector('.trajectory-lane-track');
    if (!track) return 0;
    const rect = track.getBoundingClientRect();
    return Math.max(0, Math.min(1, (clientX - rect.left) / Math.max(1, rect.width)));
  };
  const updateRange = (startFraction, endFraction) => {
    const domain = timelineDomain(timeline);
    const low = Math.min(startFraction, endFraction);
    const high = Math.max(startFraction, endFraction);
    trajectoryRange = high - low < 0.002 ? null : { start: domain.start + low * domain.duration, end: domain.start + high * domain.duration };
    range.hidden = trajectoryRange === null;
    if (trajectoryRange) {
      const track = timeline.querySelector('.trajectory-lane-track');
      const trackRect = track.getBoundingClientRect();
      const hostRect = timeline.getBoundingClientRect();
      range.style.left = `${trackRect.left - hostRect.left + low * trackRect.width}px`;
      range.style.width = `${Math.max(2, (high - low) * trackRect.width)}px`;
    }
    applyTrajectoryRange();
  };
  timeline.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    if (event.target.closest('.trajectory-range')) return;
    event.preventDefault();
    trajectoryRangeDrag = fractionAt(event.clientX);
    timeline.setPointerCapture(event.pointerId);
    updateRange(trajectoryRangeDrag, trajectoryRangeDrag);
  });
  timeline.addEventListener('pointermove', event => {
    if (trajectoryRangeDrag === null) return;
    updateRange(trajectoryRangeDrag, fractionAt(event.clientX));
  });
  const endDrag = event => {
    if (trajectoryRangeDrag === null) return;
    updateRange(trajectoryRangeDrag, fractionAt(event.clientX));
    trajectoryRangeDrag = null;
  };
  timeline.addEventListener('pointerup', endDrag);
  timeline.addEventListener('pointercancel', endDrag);
  timeline.addEventListener('contextmenu', event => {
    event.preventDefault();
    if (trajectoryPanMoved) { trajectoryPanMoved = false; return; }
    if (trajectoryViewport) return;
    trajectoryRange = null;
    range.hidden = true;
    applyTrajectoryRange();
  });
  timeline.addEventListener('pointerdown', event => {
    if (event.button !== 2 || !trajectoryViewport || !trajectoryActualDuration) return;
    event.preventDefault();
    trajectoryPanDrag = { pointerId: event.pointerId, anchorX: event.clientX, anchorStart: timelineDomain(timeline).start };
    trajectoryPanMoved = false;
    timeline.setPointerCapture(event.pointerId);
    timeline.classList.add('panning');
  });
  timeline.addEventListener('pointermove', event => {
    if (trajectoryActualDuration) {
      const domain = timelineDomain(timeline);
      const track = timeline.querySelector('.trajectory-lane-track');
      if (track) {
        const trackRect = track.getBoundingClientRect();
        const fraction = Math.max(0, Math.min(1, (event.clientX - trackRect.left) / Math.max(1, trackRect.width)));
        timeCursor.textContent = formatDuration(domain.start + fraction * domain.duration) ?? '';
        timeCursor.style.left = `${trackRect.left - timeline.getBoundingClientRect().left + fraction * trackRect.width}px`;
        timeCursor.hidden = false;
      }
    }
    if (!trajectoryPanDrag) return;
    trajectoryPanMoved = true;
    const track = timeline.querySelector('.trajectory-lane-track');
    if (!track) return;
    const domain = timelineDomain(timeline);
    const delta = (event.clientX - trajectoryPanDrag.anchorX) / Math.max(1, track.getBoundingClientRect().width);
    const fullStart = domain.fullStart;
    const maxStart = domain.fullStart + domain.fullDuration - domain.duration;
    const start = Math.min(Math.max(trajectoryPanDrag.anchorStart - delta * domain.duration, fullStart), maxStart);
    trajectoryViewport = { start, end: start + domain.duration };
    renderTrajectoryTimeline(timeline, timeline._records ?? []);
    applyTrajectoryRange();
  });
  const endPan = event => {
    if (!trajectoryPanDrag || trajectoryPanDrag.pointerId !== event.pointerId) return;
    trajectoryPanDrag = null;
    timeline.classList.remove('panning');
  };
  timeline.addEventListener('pointerup', endPan);
  timeline.addEventListener('pointercancel', endPan);
  timeline.addEventListener('pointerleave', () => { timeCursor.hidden = true; });
  timeline.addEventListener('wheel', event => {
    if (!trajectoryActualDuration || !timeline._records?.length) return;
    event.preventDefault();
    const domain = timelineDomain(timeline);
    const track = timeline.querySelector('.trajectory-lane-track');
    if (!track) return;
    const trackRect = track.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (event.clientX - trackRect.left) / Math.max(1, trackRect.width)));
    const nextDuration = Math.min(domain.fullDuration, Math.max(Math.min(20, domain.fullDuration), domain.duration * Math.exp(event.deltaY * 0.0015)));
    if (nextDuration >= domain.fullDuration * 0.999) {
      trajectoryViewport = null;
      renderTrajectoryTimeline(timeline, timeline._records);
      applyTrajectoryRange();
      return;
    }
    const anchorTime = domain.start + fraction * domain.duration;
    const start = Math.min(Math.max(anchorTime - fraction * nextDuration, domain.fullStart), domain.fullStart + domain.fullDuration - nextDuration);
    trajectoryViewport = { start, end: start + nextDuration };
    renderTrajectoryTimeline(timeline, timeline._records);
    applyTrajectoryRange();
  }, { passive: false });
  const body = el('div', 'trajectory-body');
  const ledger = el('div', 'trajectory-ledger');
  ledger.tabIndex = 0;
  ledger.addEventListener('scroll', () => {
    trajectoryPinned = ledger.scrollHeight - ledger.scrollTop - ledger.clientHeight < 80;
  });
  ledger.addEventListener('keydown', event => {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End', 'Enter'].includes(event.key)) return;
    const rows = [...ledger.querySelectorAll('.trajectory-row[data-id]')];
    if (!rows.length) return;
    if (event.key === 'Enter') {
      if (trajectorySelectedId) { event.preventDefault(); renderTrajectory(); }
      return;
    }
    event.preventDefault();
    const currentIndex = rows.findIndex(row => row.dataset.id === trajectorySelectedId);
    const index = event.key === 'Home' ? 0
      : event.key === 'End' ? rows.length - 1
      : Math.max(0, Math.min(rows.length - 1, (currentIndex < 0 ? 0 : currentIndex) + (event.key === 'ArrowDown' ? 1 : -1)));
    trajectorySelectedId = rows[index].dataset.id;
    trajectoryDetailTab = 'overview';
    renderTrajectory();
    requestAnimationFrame(() => $('trajectory-root')?.querySelector(`.trajectory-row[data-id="${trajectorySelectedId}"]`)?.focus());
  });
  const separator = el('div', 'trajectory-detail-resize');
  separator.setAttribute('role', 'separator');
  separator.setAttribute('aria-label', '调整事件详情宽度');
  separator.setAttribute('aria-orientation', 'vertical');
  separator.tabIndex = 0;
  separator.hidden = true;
  const detail = el('div', 'trajectory-detail');
  detail.hidden = true;
  body.append(ledger, separator, detail);
  root.append(toolbar, timeline, body);
  separator.addEventListener('pointerdown', event => {
    if (detail.hidden) return;
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = trajectoryDetailWidth;
    separator.setPointerCapture(event.pointerId);
    const move = moveEvent => {
      trajectoryDetailWidth = Math.max(240, Math.min(Math.round(root.clientWidth * 0.6), startWidth + startX - moveEvent.clientX));
      detail.style.width = `${trajectoryDetailWidth}px`;
    };
    const up = () => {
      separator.removeEventListener('pointermove', move);
      separator.removeEventListener('pointerup', up);
    };
    separator.addEventListener('pointermove', move);
    separator.addEventListener('pointerup', up);
  });
  root.dataset.ready = '1';
  return root;
}

function renderTrajectoryTimeline(host, records) {
  for (const child of [...host.querySelectorAll('.trajectory-lane')]) child.remove();
  const timeline = buildTimeline(records, trajectoryActualDuration);
  host._records = records;
  let fullStart = Infinity;
  let fullEnd = 0;
  for (const item of timeline.items) {
    fullStart = Math.min(fullStart, item.start);
    fullEnd = Math.max(fullEnd, item.end);
  }
  if (!timeline.items.length || !Number.isFinite(fullStart)) { fullStart = 0; fullEnd = timeline.total; }
  const fullDuration = Math.max(1, fullEnd - fullStart);
  host.dataset.fullStart = String(fullStart);
  host.dataset.fullDuration = String(fullDuration);
  host.dataset.total = String(timeline.total);
  if (trajectoryActualDuration && trajectoryViewport) {
    const start = Math.max(fullStart, Math.min(trajectoryViewport.start, fullEnd - 1));
    const end = Math.min(fullEnd, Math.max(start + 1, trajectoryViewport.end));
    if (end - start >= fullDuration * 0.999) trajectoryViewport = null;
    else trajectoryViewport = { start, end };
  }
  const domainStart = trajectoryActualDuration && trajectoryViewport ? trajectoryViewport.start : fullStart;
  const domainDuration = trajectoryActualDuration && trajectoryViewport ? trajectoryViewport.end - trajectoryViewport.start : fullDuration;
  host.dataset.domainStart = String(domainStart);
  host.dataset.domainDuration = String(domainDuration);
  const lanes = [['input', '输入'], ['model', '模型'], ['tool', '工具']];
  for (const [laneId, label] of lanes) {
    const row = el('div', 'trajectory-lane');
    row.append(el('span', 'trajectory-lane-label', label));
    const track = el('div', 'trajectory-lane-track');
    for (const item of timeline.items.filter(entry => entry.lane === laneId)) {
      if (item.end < domainStart || item.start > domainStart + domainDuration) continue;
      const bar = el('span', 'trajectory-bar');
      bar.dataset.kind = item.kind;
      bar.dataset.start = String(item.start);
      bar.dataset.end = String(item.end);
      bar.style.left = `${((item.start - domainStart) / domainDuration) * 100}%`;
      bar.style.width = `max(2px, calc(${((item.end - item.start) / domainDuration) * 100}% - 2px))`;
      const record = records.find(entry => entry.id === item.id);
      bar.title = record ? `${record.label} · ${formatDuration(record.startedMs) ?? '计时不可用'}` : '';
      track.append(bar);
    }
    row.append(track);
    host.append(row);
  }
}

function timelineDomain(timeline) {
  return {
    start: Number(timeline?.dataset.domainStart) || 0,
    duration: Math.max(1, Number(timeline?.dataset.domainDuration) || 1),
    fullStart: Number(timeline?.dataset.fullStart) || 0,
    fullDuration: Math.max(1, Number(timeline?.dataset.fullDuration) || 1),
  };
}

function applyTrajectoryRange() {
  const root = $('trajectory-root');
  if (!root) return;
  const timelineEl = root.querySelector('.trajectory-timeline');
  const domain = timelineDomain(timelineEl);
  const overlay = root.querySelector('.trajectory-range');
  if (overlay) {
    overlay.hidden = trajectoryRange === null;
    if (trajectoryRange) {
      const timeline = timelineEl;
      const track = timeline?.querySelector('.trajectory-lane-track');
      if (timeline && track) {
        const trackRect = track.getBoundingClientRect();
        const hostRect = timeline.getBoundingClientRect();
        const low = Math.max(0, Math.min((trajectoryRange.start - domain.start) / domain.duration, (trajectoryRange.end - domain.start) / domain.duration));
        const high = Math.min(1, Math.max((trajectoryRange.start - domain.start) / domain.duration, (trajectoryRange.end - domain.start) / domain.duration));
        overlay.style.left = `${trackRect.left - hostRect.left + low * trackRect.width}px`;
        overlay.style.width = `${Math.max(2, (high - low) * trackRect.width)}px`;
      }
    }
  }
  for (const row of root.querySelectorAll('.trajectory-row[data-start]')) {
    const start = Number(row.dataset.start);
    const end = Number(row.dataset.end);
    row.toggleAttribute('data-outside', !!trajectoryRange && (end < trajectoryRange.start || start > trajectoryRange.end));
  }
  for (const bar of root.querySelectorAll('.trajectory-bar')) {
    const start = Number(bar.dataset.start);
    const end = Number(bar.dataset.end);
    bar.toggleAttribute('data-outside', !!trajectoryRange && (end < trajectoryRange.start || start > trajectoryRange.end));
  }
}

function trajectoryDetailTabs(record) {
  if (record.kind === 'tool') {
    const tabs = [['overview', '概述'], ['payload', '参数'], ['result', '结果']];
    if (record.appliedDiff) tabs.push(['diff', '差异']);
    tabs.push(['schema', 'Schema'], ['timing', '计时']);
    return tabs;
  }
  if (record.kind === 'assistant') {
    const tabs = [['overview', '概述'], ['preview', '预览']];
    if (record.usage) tabs.push(['usage', '用量']);
    tabs.push(['raw', '原始内容']);
    return tabs;
  }
  return [['overview', '概述'], ['raw', '原始内容']];
}

function detailCodeBlock(text, { empty = '不可用' } = {}) {
  if (!text) return el('div', 'trajectory-detail-empty', empty);
  const pre = el('pre', 'trajectory-code');
  pre.textContent = text;
  return pre;
}

function detailRow(label, value, { tone = '' } = {}) {
  const row = el('div', 'trajectory-detail-row');
  row.append(el('span', 'trajectory-detail-label', label));
  const cell = el('span', 'trajectory-detail-value', value);
  if (tone) cell.dataset.tone = tone;
  row.append(cell);
  return row;
}

function renderTrajectoryDetail(host, record, projection) {
  if (!record) { host.hidden = true; return; }
  const root = $('trajectory-root');
  host.hidden = false;
  host.style.width = `${trajectoryDetailWidth}px`;
  const separator = root.querySelector('.trajectory-detail-resize');
  if (separator) separator.hidden = false;
  const head = el('div', 'trajectory-detail-head');
  const title = el('div', 'trajectory-detail-title');
  title.append(el('span', 'trajectory-detail-kind', record.label));
  title.append(el('span', 'trajectory-detail-context', `第 ${record.turn} 轮${record.request ? ` · 第 ${record.request} 步` : ''}`));
  const close = iconButton('close', '关闭详情', { size: 15, tooltip: '关闭详情' });
  close.addEventListener('click', () => {
    trajectorySelectedId = null;
    renderTrajectory();
  });
  head.append(title, close);
  const tabs = el('div', 'trajectory-detail-tabs');
  const tabsSpec = trajectoryDetailTabs(record);
  if (!tabsSpec.some(([id]) => id === trajectoryDetailTab)) trajectoryDetailTab = 'overview';
  for (const [id, label] of tabsSpec) {
    const button = el('button', 'trajectory-detail-tab', label);
    button.type = 'button';
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', String(trajectoryDetailTab === id));
    button.addEventListener('click', () => { trajectoryDetailTab = id; renderTrajectory(); });
    tabs.append(button);
  }
  const body = el('div', 'trajectory-detail-body');
  const usage = record.usage;
  if (trajectoryDetailTab === 'overview') {
    const layer = record.kind === 'user' ? '用户消息' : record.kind === 'tool' || record.kind === 'assistant' ? '助手消息' : record.kind === 'context' ? '上下文' : record.label;
    body.append(detailRow('层级', layer));
    body.append(detailRow('状态', trajectoryStatusLabel(record.status)));
    if (record.kind === 'tool') {
      body.append(trajectorySection('参数', detailCodeBlock(record.arguments, { empty: '参数不可用' })));
      body.append(trajectorySection('结果', detailCodeBlock(record.preview, { empty: '结果不可用' })));
      body.append(trajectorySection('Schema', el('div', 'trajectory-detail-empty', 'Schema 不可用：Runtime 未记录工具 schema')));
    } else {
      if (record.kind === 'user') body.append(detailRow('图片', String(record.images ?? 0)));
      body.append(detailRow('Token 用量', usage ? `输入 ${usage.input ?? '?'} · 输出 ${usage.output ?? '?'}${usage.cached ? ` · 缓存 ${usage.cached}` : ''}` : '不可用（Runtime 未持久化用量）'));
      body.append(detailRow('时长', formatDuration(record.durationMs) ?? '不可用'));
      const markdown = el('div', 'markdown trajectory-detail-markdown');
      renderMarkdown(markdown, record.text || '（无文本）', { onLink: openMessageLink });
      body.append(trajectorySection('预览', markdown));
    }
    const timing = el('div', 'trajectory-detail-timing');
    timing.append(
      detailRow('轮内偏移', formatDuration(record.startedMs) ?? '不可用'),
      detailRow('总时长', formatDuration(record.durationMs) ?? '不可用'),
      detailRow('首 token 延迟', record.kind === 'assistant' ? (formatDuration(record.ttftMs) ?? '不可用') : '不适用于此记录'),
      detailRow('生成', record.kind === 'assistant' ? (formatDuration(record.durationMs) ?? '不可用') : '不适用于此记录'),
      detailRow('吞吐量', usage && record.durationMs ? '不可用（Runtime 未记录生成 token 时间）' : '不可用'),
    );
    body.append(trajectorySection('请求计时', timing));
  } else if (trajectoryDetailTab === 'payload') {
    body.append(detailCodeBlock(record.arguments, { empty: '参数不可用' }));
  } else if (trajectoryDetailTab === 'result') {
    body.append(detailCodeBlock(record.preview, { empty: '结果不可用' }));
  } else if (trajectoryDetailTab === 'diff') {
    body.append(detailCodeBlock(record.appliedDiff, { empty: '差异不可用' }));
  } else if (trajectoryDetailTab === 'usage') {
    const value = record.usage;
    if (!value) body.append(el('div', 'trajectory-detail-empty', 'Token 用量不可用：Runtime 未持久化该请求的用量'));
    else {
      body.append(
        detailRow('输入', value.input === null ? '未知' : String(value.input)),
        detailRow('输出', value.output === null ? '未知' : String(value.output)),
        detailRow('缓存读', String(value.cached ?? 0)),
        ...(value.reasoning === undefined ? [] : [detailRow('推理', String(value.reasoning))]),
      );
    }
  } else if (trajectoryDetailTab === 'schema') {
    body.append(el('div', 'trajectory-detail-empty', 'Schema 不可用：Runtime 未记录工具 schema'));
  } else if (trajectoryDetailTab === 'timing') {
    body.append(
      detailRow('开始时间', `${formatDuration(record.startedMs) ?? '不可用'}（轮内偏移）`),
      detailRow('总时长', formatDuration(record.durationMs) ?? '不可用'),
      detailRow('首 token 延迟', formatDuration(record.ttftMs) ?? '不可用'),
      detailRow('生成', record.kind === 'assistant' ? (formatDuration(record.durationMs) ?? '不可用') : '不适用'),
    );
  } else if (trajectoryDetailTab === 'preview') {
    const markdown = el('div', 'markdown trajectory-detail-markdown');
    renderMarkdown(markdown, record.text || '（无文本）', { onLink: openMessageLink });
    body.append(markdown);
  } else if (trajectoryDetailTab === 'raw') {
    body.append(detailCodeBlock(JSON.stringify({
      kind: record.kind, subtype: record.subtype, status: record.status,
      text: record.text, tool: record.toolName, arguments: record.arguments,
      result: record.preview, usage: record.usage, timing: {
        startedMs: record.startedMs, durationMs: record.durationMs, ttftMs: record.ttftMs,
      },
    }, null, 2), { empty: '原始内容不可用' }));
  }
  host.replaceChildren(head, tabs, body);
}

function trajectoryStatusLabel(status) {
  return {
    success: '已完成', completed: '已完成', failed: '失败', running: '进行中',
    stopped: '已停止', interrupted: '已中断', recorded: '已记录', yielded: '已交接',
    info: '信息', warning: '警告', error: '错误',
  }[status] ?? status ?? '未知';
}

function trajectorySection(title, content) {
  const section = el('section', 'trajectory-detail-section');
  const heading = el('h3', 'trajectory-detail-heading');
  heading.append(el('span', undefined, title), iconNode('chevronRight', { size: 12 }));
  section.append(heading, content);
  return section;
}

function renderTrajectory() {
  const root = ensureTrajectoryDom();
  const active = !!current && !isHome() && $('entry-page').hidden && activeView === 'trajectory' && !agentDrilldown;
  root.hidden = !active;
  $('conversation-viewport').hidden = active;
  if (!active) {
    const separator = root.querySelector('.trajectory-detail-resize');
    if (separator) separator.hidden = true;
    return;
  }
  const projection = trajectoryProjection();
  const records = projection.records;
  const windowed = trajectoryWindow(records, trajectoryNodeLimit);
  const windowIds = new Set(windowed.records.map(record => record.id));
  const duration = root.querySelector('[data-trajectory-action="duration"]');
  duration.setAttribute('aria-pressed', String(trajectoryActualDuration));
  duration.title = trajectoryActualDuration ? '使用等宽时长' : '使用实际时长';
  const turns = root.querySelector('[data-trajectory-action="turns"]');
  turns.setAttribute('aria-label', trajectoryCollapseTurns ? '展开所有轮次' : '收起所有轮次');
  turns.setAttribute('aria-pressed', String(trajectoryCollapseTurns));
  turns.replaceChildren(iconNode(trajectoryCollapseTurns ? 'plus' : 'minus', { size: 12 }), el('span', undefined, '轮次'));
  const calls = root.querySelector('[data-trajectory-action="calls"]');
  calls.setAttribute('aria-label', trajectoryCollapseCalls ? '展开所有调用' : '收起所有调用');
  calls.setAttribute('aria-pressed', String(trajectoryCollapseCalls));
  calls.replaceChildren(iconNode(trajectoryCollapseCalls ? 'plus' : 'minus', { size: 12 }), el('span', undefined, '调用'));
  const search = root.querySelector('#trajectory-search');
  if (search.value !== trajectoryQuery) search.value = trajectoryQuery;
  renderTrajectoryTimeline(root.querySelector('.trajectory-timeline'), records);
  const ledger = root.querySelector('.trajectory-ledger');
  const matches = searchTrajectory(records, trajectoryQuery);
  const filtering = trajectoryQuery.trim() !== '';
  const table = el('table', 'trajectory-table');
  table.setAttribute('role', 'grid');
  const colgroup = el('colgroup');
  const eventCol = el('col', 'trajectory-event-column');
  const contentCol = el('col');
  colgroup.append(eventCol, contentCol);
  table.append(colgroup);
  const tbody = el('tbody');
  const selected = records.find(record => record.id === trajectorySelectedId) ?? null;
  if (!selected && trajectorySelectedId) trajectorySelectedId = null;
  let rendered = 0;
  if (!filtering && windowed.hasOlder) {
    const row = el('tr', 'trajectory-history-row');
    const cell = el('td');
    cell.colSpan = 2;
    const button = el('button', 'trajectory-history-button');
    button.type = 'button';
    button.append(iconNode('chevronUp', { size: 12 }), el('span', undefined, `加载更早（已显示最近 ${windowed.records.length} / ${windowed.total} 条）`));
    button.addEventListener('click', () => {
      trajectoryPinned = false;
      trajectoryNodeLimit += 50;
      renderTrajectory();
    });
    cell.append(button);
    row.append(cell);
    tbody.append(row);
  }
  const systemVisible = !filtering;
  if (systemVisible) {
    const row = el('tr', 'trajectory-row trajectory-system-row');
    row.dataset.kind = 'system';
    const typeCell = el('td', 'trajectory-type-cell');
    const chip = el('span', 'trajectory-kind', '系统');
    chip.dataset.kind = 'system';
    typeCell.append(chip);
    const contentCell = el('td', 'trajectory-content-cell');
    contentCell.append(el('span', 'trajectory-summary', '初始系统提示词 · 不可用：Runtime 未记录系统提示词'));
    row.append(typeCell, contentCell);
    tbody.append(row);
  }
  for (const turn of projection.turns) {
    const visible = turn.records.filter(record => filtering ? matches.has(record.id) : windowIds.has(record.id));
    if (filtering && visible.length === 0) continue;
    if (trajectoryCollapseTurns) {
      // Collapsed turns keep one summary row; the expanded ledger carries the
      // turn label inside the first row's gutter like the reference.
      const group = el('tr', 'trajectory-group-row');
      const groupCell = el('td');
      groupCell.colSpan = 2;
      const groupButton = el('button', 'trajectory-group-toggle');
      groupButton.type = 'button';
      groupButton.setAttribute('aria-expanded', 'false');
      groupButton.append(el('span', 'trajectory-turn-label', `第 ${turn.index} 轮`));
      groupButton.append(el('span', 'trajectory-turn-summary', `${visible.length} 条记录`));
      groupButton.addEventListener('click', () => { trajectoryCollapseTurns = false; renderTrajectory(); });
      groupCell.append(groupButton);
      group.append(groupCell);
      tbody.append(group);
      rendered += 1;
      continue;
    }
    let firstShown = true;
    let priorRequest = null;
    for (const record of visible) {
      if (trajectoryCollapseCalls && record.kind === 'tool') continue;
      const row = el('tr', 'trajectory-row');
      row.tabIndex = record.id === trajectorySelectedId ? 0 : -1;
      row.setAttribute('role', 'row');
      row.dataset.id = record.id;
      row.dataset.kind = record.kind;
      row.dataset.start = String(record.startedMs ?? 0);
      row.dataset.end = String(record.endedMs ?? record.startedMs ?? 0);
      if (record.id === trajectorySelectedId) row.setAttribute('aria-selected', 'true');
      const typeCell = el('td', 'trajectory-type-cell');
      if (firstShown) {
        typeCell.append(el('span', 'trajectory-turn-label', `第 ${turn.index} 轮`));
      } else if (record.request && record.request !== priorRequest) {
        const requestButton = el('button', 'trajectory-request-button', `#${record.request}`);
        requestButton.type = 'button';
        requestButton.setAttribute('aria-label', `请求 #${record.request}`);
        requestButton.title = `请求 #${record.request}`;
        requestButton.addEventListener('click', event => {
          event.stopPropagation();
          trajectorySelectedId = record.id;
          trajectoryDetailTab = 'overview';
          renderTrajectory();
        });
        typeCell.append(requestButton);
      }
      priorRequest = record.request || priorRequest;
      const chip = el('span', 'trajectory-kind', record.label);
      chip.dataset.kind = record.kind;
      typeCell.append(chip);
      const contentCell = el('td', 'trajectory-content-cell');
      contentCell.append(el('span', 'trajectory-summary', trajectorySummary(record) || '（空）'));
      if (record.kind === 'user' && record.images > 0) contentCell.append(el('span', 'trajectory-status', `图片 × ${record.images}`));
      if (record.kind === 'tool' && record.status !== 'success') contentCell.append(el('span', 'trajectory-status', record.status === 'running' ? '运行中' : record.status === 'failed' ? '失败' : record.status === 'stopped' ? '已停止' : '未知'));
      row.append(typeCell, contentCell);
      row.addEventListener('click', () => {
        trajectorySelectedId = record.id;
        trajectoryDetailTab = 'overview';
        renderTrajectory();
      });
      tbody.append(row);
      firstShown = false;
      rendered += 1;
    }
  }
  if (filtering && rendered === 0) {
    const row = el('tr', 'trajectory-empty-row');
    const cell = el('td');
    cell.colSpan = 2;
    cell.textContent = '无匹配记录';
    row.append(cell);
    tbody.append(row);
  }
  if (!records.length) {
    const row = el('tr', 'trajectory-empty-row');
    const cell = el('td');
    cell.colSpan = 2;
    cell.textContent = '暂无轨迹记录。Runtime 还没有为这个会话记录事件。';
    row.append(cell);
    tbody.append(row);
  }
  table.append(tbody);
  const scrollTop = ledger.scrollTop;
  ledger.replaceChildren(table);
  applyTrajectoryRange();
  if (trajectoryPinned) ledger.scrollTop = ledger.scrollHeight;
  else ledger.scrollTop = scrollTop;
  const detailHost = root.querySelector('.trajectory-detail');
  renderTrajectoryDetail(detailHost, selected, projection);
  if (!selected) {
    detailHost.hidden = true;
    const separator = root.querySelector('.trajectory-detail-resize');
    if (separator) separator.hidden = true;
  }
}

/* ----------------------------------------------------------- interactions */

function shortDigest(value) {
  const text = String(value ?? '');
  const body = text.startsWith('sha256:') ? text.slice(7) : text;
  return body.length > 12 ? `${body.slice(0, 12)}…` : body;
}

function renderInteractions() {
  const host = $('takeover');
  const cards = [];
  if (uncertain) {
    const confirming = deliveryConfirming === uncertain.command_id;
    const card = el('div', 'interaction-card retry-card');
    card.append(el('h3', undefined, confirming ? '正在确认发送结果' : '发送结果未知'));
    card.append(el('p', undefined, confirming
      ? 'Runtime 可能已经接收此操作；正在用同一 command_id 向 Runtime 核对回执，不会重复执行。'
      : 'Runtime 可能已经接收此操作。重试将复用同一 command_id，避免重复执行。'));
    const actions = el('div', 'interaction-actions');
    const retry = el('button', 'button primary', confirming ? '正在确认…' : '重试原操作');
    retry.disabled = loading || confirming;
    retry.addEventListener('click', () => action(async () => { await deliver(uncertain.command, uncertain); await refreshSnapshot(); }));
    actions.append(retry);
    card.append(actions);
    cards.push(card);
  }
  const planAxis = (current?.session.collaboration ?? 'chat') === 'plan';
  const planKey = planAxis && current?.plan?.steps?.length
    ? `${current.session.id}:${planApprovalKey(current.plan)}` : '';
  if (planKey && !['running', 'waiting_user'].includes(current.status)
    && !dismissedPlanApprovals.has(planKey)) {
    const card = el('div', 'interaction-card plan-approval-card');
    card.dataset.planApproval = planKey;
    card.append(el('h3', undefined, '确认实施计划'));
    card.append(el('p', undefined, `当前计划包含 ${current.plan.steps.length} 个步骤。批准后 Runtime 会将会话切换到对话模式并开始实施；拒绝后仍停留在计划模式。`));
    const actions = el('div', 'interaction-actions');
    const approve = el('button', 'button primary', '批准实施');
    const reject = el('button', 'button secondary', '拒绝实施');
    approve.disabled = loading;
    reject.disabled = loading;
    approve.addEventListener('click', () => action(async () => {
      for (const item of actions.querySelectorAll('button')) item.disabled = true;
      await deliver({ type: 'confirm_plan', session_id: current.session.id, content: planConfirmationText(current.plan) });
      await refreshMetadata();
      await refreshSnapshot();
    }));
    reject.addEventListener('click', () => {
      dismissedPlanApprovals.add(planKey);
      toast('已拒绝实施，会话保持在计划模式', { tone: 'info', holdMs: 2600 });
      renderInteractions();
    });
    actions.append(approve, reject);
    card.append(actions);
    cards.push(card);
  }
  for (const request of current?.approvals ?? []) {
    const card = el('div', 'interaction-card approval-card');
    card.append(el('h3', undefined, '等待审批'));
    if (request.tool) card.append(el('div', 'approval-tool', request.tool));
    card.append(el('p', undefined, request.summary ?? ''));
    if (request.command) card.append(el('div', 'interaction-command', request.command));
    if (request.risks?.length) {
      const risks = el('ul', 'interaction-risks');
      for (const risk of request.risks) risks.append(el('li', undefined, risk));
      card.append(risks);
    }
    if (request.grant) {
      const details = el('details', 'interaction-details');
      details.append(
        el('summary', undefined, '技术详情'),
        el('pre', undefined, JSON.stringify({ tool: request.tool, grant: request.grant }, null, 2)),
      );
      card.append(details);
    }
    const actions = el('div', 'interaction-actions');
    for (const decision of approvalDecisions(request)) {
      const label = { approve_once: '允许一次', approve_session: '本会话允许', approve_always: '始终允许', deny: '拒绝' }[decision];
      const button = el('button', `button ${decision === 'deny' ? 'secondary' : 'primary'}`, label);
      button.disabled = loading;
      button.addEventListener('click', () => action(async () => {
        for (const item of actions.querySelectorAll('button')) item.disabled = true;
        await deliver({ type: 'approval_decision', request_id: request.id, decision, session_id: current.session.id });
        await refreshMetadata();
      }));
      actions.append(button);
    }
    card.append(actions);
    cards.push(card);
  }
  for (const request of current?.definitionTrust ?? []) {
    const skillRequest = request.kind === 'skill';
    const card = el('div', 'interaction-card definition-trust-card');
    card.dataset.requestId = request.id;
    card.append(el('h3', undefined, skillRequest ? `需要信任技能 ${request.display}` : '需要信任一个定义'));
    card.append(el('p', undefined, skillRequest
      ? 'Runtime 已暂停当前任务，直到你决定是否允许这个技能的定义内容进入执行上下文。批准前它的正文不会发给模型。'
      : '运行时已暂停一个工具调用，直到你决定是否允许下面的定义内容进入执行上下文。'));
    const meta = el('dl', 'definition-trust-meta');
    const stateLabels = { unapproved: '未批准', changed: '内容已变更', store_unavailable: '信任存储不可用', other: '其他状态' };
    for (const [label, value] of [
      [skillRequest ? '技能' : '定义', request.display],
      ['类型', skillRequest ? `技能（${request.kind}）` : request.kind],
      ['范围', request.scope],
      ['来源', request.source],
      ['位置', request.location],
      ['状态', stateLabels[request.state] ?? request.state],
    ]) if (value) meta.append(el('dt', undefined, label), el('dd', undefined, String(value)));
    card.append(meta);
    const digests = [];
    if (request.current_digest) digests.push(`当前 ${shortDigest(request.current_digest)}`);
    if (request.approved_digest) digests.push(`已批准 ${shortDigest(request.approved_digest)}`);
    if (digests.length) {
      const line = el('p', 'definition-trust-digest', digests.join(' · '));
      line.title = `当前 ${request.current_digest ?? ''}${request.approved_digest ? `\n已批准 ${request.approved_digest}` : ''}`;
      card.append(line);
    }
    const content = el('details', 'interaction-details definition-trust-content');
    content.append(el('summary', undefined, '查看当前内容'), el('pre', undefined, request.current_content ?? ''));
    card.append(content);
    if (typeof request.approved_content === 'string') {
      const approved = el('details', 'interaction-details definition-trust-content');
      approved.append(el('summary', undefined, '查看已批准的版本'), el('pre', undefined, request.approved_content));
      card.append(approved);
    }
    if (request.content_truncated) card.append(el('p', 'definition-trust-note', '内容预览已被截断；决定只针对运行时的当前完整内容。'));
    card.append(el('p', 'definition-trust-note', '允许本次使用只影响本会话；信任当前版本会为这份精确内容写入持久批准；拒绝不会写入信任。'));
    const actions = el('div', 'interaction-actions');
    const buttons = [];
    for (const [decision, label, title] of [
      ['allow_once', '允许本次使用', '仅本次会话使用这份精确内容'],
      ['trust_current_version', '信任当前版本', '持久批准这份精确内容'],
      ['deny', '拒绝', '不使用这份定义'],
    ]) {
      const button = el('button', `button ${decision === 'deny' ? 'secondary' : 'primary'}`, label);
      button.type = 'button';
      button.title = title;
      button.addEventListener('click', () => {
        // The card is not removed optimistically: it disappears only when the
        // Runtime resolves the waiter and the next snapshot (or event) says so.
        for (const item of buttons) item.disabled = true;
        action(async () => {
          await deliver({ type: 'definition_trust_decision', request_id: request.id, decision, session_id: current.session.id });
          await refreshMetadata();
          // A persistent approval changes what the registry admits; the
          // settings page must not keep showing the previous trust state.
          requestSkills({ force: true });
        }).finally(() => {
          // A failed decision leaves the waiter live; let the person retry
          // instead of stranding a disabled card.
          for (const item of buttons) if (item.isConnected) item.disabled = false;
        });
      });
      buttons.push(button);
    }
    actions.append(...buttons);
    card.append(actions);
    cards.push(card);
  }
  // A question that resolved elsewhere no longer owns staged pictures.
  const liveClarifications = new Set((current?.clarifications ?? []).map(request => request.id));
  for (const requestId of [...clarificationAttachments.keys()]) {
    if (!liveClarifications.has(requestId)) clarificationAttachments.delete(requestId);
  }
  for (const requestId of [...clarificationDrafts.keys()]) {
    if (!liveClarifications.has(requestId)) clarificationDrafts.delete(requestId);
  }
  for (const requestId of [...clarificationCollapsed]) {
    if (!liveClarifications.has(requestId)) clarificationCollapsed.delete(requestId);
  }
  for (const request of current?.clarifications ?? []) {
    const collapsed = clarificationCollapsed.has(request.id);
    const card = el('div', 'interaction-card clarification-card');
    card.dataset.requestId = request.id;
    if (collapsed) card.classList.add('collapsed');
    const head = el('div', 'clarification-head');
    const kind = el('span', 'clarification-kind');
    kind.append(iconNode('question', { size: 15 }), document.createTextNode('问题'));
    const toggle = el('button', 'clarification-collapse', '×');
    toggle.type = 'button';
    toggle.setAttribute('aria-label', collapsed ? '展开问题' : '收起问题');
    toggle.setAttribute('aria-expanded', String(!collapsed));
    toggle.addEventListener('click', () => {
      if (clarificationCollapsed.has(request.id)) clarificationCollapsed.delete(request.id);
      else clarificationCollapsed.add(request.id);
      renderInteractions();
    });
    head.append(kind, toggle);
    card.append(head);
    const body = el('div', 'clarification-body');
    body.hidden = collapsed;
    const questions = request.questions?.length ? request.questions : [{ question: request.question, options: request.options, kind: 'single', allow_other: true }];
    // A single question is already the fieldset legend; repeating the same
    // headline above it reads as two questions.
    if (request.question && (questions.length > 1 || questions[0]?.question !== request.question)) {
      body.append(el('p', undefined, request.question));
    }
    const fields = [];
    const draft = clarificationDrafts.get(request.id) ?? { texts: {}, picks: {} };
    clarificationDrafts.set(request.id, draft);
    let submit = null;
    const answerPresent = () => fields.some(({ input, picks }) =>
      picks.some(item => item.checked) || String(input?.value ?? '').trim() !== '')
      || clarificationItems(request.id).some(item => item.status === 'ready');
    const refreshSend = () => {
      if (!submit) return;
      const uploadBlocked = clarificationItems(request.id).some(item => item.status === 'uploading');
      const noAnswer = !answerPresent();
      submit.dataset.uploadBlocked = String(uploadBlocked);
      submit.dataset.noAnswer = String(noAnswer);
      submit.disabled = loading || !!uncertain || uploadBlocked || noAnswer;
    };
    const singleQuestion = questions.length === 1;
    let singleOtherRow = null;
    for (const [index, question] of questions.entries()) {
      const group = el('fieldset', 'interaction-question');
      group.append(el('legend', undefined, question.question));
      const picks = [];
      for (const [optionIndex, option] of (question.options ?? []).entries()) {
        const label = el('label', 'choice-row');
        const input = el('input');
        input.type = question.kind === 'multi' ? 'checkbox' : 'radio';
        input.name = `clarification-${request.id}-${index}`;
        input.value = option;
        input.checked = (draft.picks[index] ?? []).includes(option);
        input.addEventListener('change', () => {
          draft.picks[index] = picks.filter(item => item.checked).map(item => item.value);
          refreshSend();
        });
        label.append(input, el('span', 'choice-number', String(optionIndex + 1)), el('span', 'choice-label', option));
        group.append(label);
        picks.push(input);
      }
      let input = null;
      if (question.kind === 'text' || question.allow_other) {
        const otherRow = el('div', 'clarification-other-row');
        input = el('input', 'interaction-other');
        input.type = 'text';
        input.setAttribute('aria-label', question.question);
        input.placeholder = question.kind === 'text' ? '输入回答' : '或自行撰写回复';
        input.value = draft.texts[index] ?? '';
        input.addEventListener('input', () => {
          draft.texts[index] = input.value;
          refreshSend();
        });
        otherRow.append(iconNode('edit', { size: 14, className: 'clarification-edit-icon' }), input);
        if (singleQuestion) singleOtherRow = otherRow;
        else group.append(otherRow);
      }
      body.append(group);
      fields.push({ question, input, picks });
    }
    // Pictures are part of this answer. They are staged per request, shown
    // beside the question, and travel with the answer command; they never
    // fall back to the composer behind the card.
    const staged = clarificationItems(request.id);
    const attachRow = el('div', 'clarification-attachments');
    const pickImage = el('button', 'icon-button clarification-add-image');
    pickImage.type = 'button';
    pickImage.setAttribute('aria-label', '添加图片');
    pickImage.title = '添加图片';
    pickImage.disabled = loading;
    pickImage.append(iconNode('image', { size: 16 }));
    pickImage.addEventListener('click', () => void addClarificationImage(request.id));
    if (!singleQuestion) attachRow.append(pickImage);
    for (const item of staged) {
      const chip = el('span', 'clarification-attachment');
      chip.append(el('span', undefined, item.attachment?.name ?? (item.status === 'uploading' ? '上传中…' : '图片')));
      if (item.status === 'failed') chip.append(el('span', 'clarification-attachment-error', item.error?.message ?? '上传失败'));
      const remove = el('button', 'attachment-remove', '×');
      remove.type = 'button';
      remove.setAttribute('aria-label', '移除图片');
      remove.addEventListener('click', () => removeClarificationImage(request.id, item.key));
      chip.append(remove);
      attachRow.append(chip);
    }
    if (!singleQuestion || staged.length) body.append(attachRow);
    body.addEventListener('paste', event => {
      const files = [...(event.clipboardData?.files ?? [])];
      if (files.length) {
        event.preventDefault();
        for (const [index, file] of files.slice(0, 16).entries()) {
          void fileBase64(file).then(data => addClarificationImage(request.id, {
            name: file.name || `粘贴图片-${index + 1}.png`, data_base64: data,
          })).catch(error => composerError(error.message));
        }
        return;
      }
      if (![...(event.clipboardData?.types ?? [])].length) {
        event.preventDefault();
        void api.clipboardImage().then(image => image ? addClarificationImage(request.id, image) : null)
          .catch(error => composerError(`粘贴图片失败：${error.message}`));
      }
    });
    const actions = el('div', 'interaction-actions');
    const skip = el('button', 'button secondary clarification-skip', '跳过');
    skip.type = 'button';
    skip.title = '跳过这个问题，让 Agent 按当前信息继续';
    skip.dataset.uploadBlocked = String(staged.some(item => item.status === 'uploading'));
    skip.disabled = loading || skip.dataset.uploadBlocked === 'true' || !!uncertain;
    skip.addEventListener('click', () => action(async () => {
      if (clarificationItems(request.id).length) {
        composerError('请先移除已添加的图片后再跳过');
        return;
      }
      // Empty answer with no pictures is the explicit skip — the same wire
      // contract as the TUI's Esc. It is not a user answer.
      await deliver({ type: 'answer_clarification', request_id: request.id, answer: '', attachments: [] });
      clarificationAttachments.delete(request.id);
      clarificationDrafts.delete(request.id);
      clarificationCollapsed.delete(request.id);
      await refreshMetadata();
    }));
    submit = el('button', 'button primary clarification-send', '发送');
    submit.dataset.uploadBlocked = String(staged.some(item => item.status === 'uploading'));
    submit.dataset.noAnswer = String(!answerPresent());
    submit.disabled = loading || !!uncertain || submit.dataset.uploadBlocked === 'true' || submit.dataset.noAnswer === 'true';
    submit.addEventListener('click', () => action(async () => {
      const items = clarificationItems(request.id);
      if (items.some(item => ['uploading', 'queued', 'unknown'].includes(item.status))) {
        composerError('请先等待图片上传完成'); return;
      }
      const refs = items.filter(item => item.status === 'ready').map(item => item.attachment);
      const allowEmpty = refs.length > 0 && questions.length === 1;
      const answers = fields.map(({ question, input, picks }) => clarificationAnswer(question, {
        picks: picks.filter(item => item.checked).map(item => item.value), text: input?.value ?? '', allowEmpty,
      }));
      const answer = request.questions?.length
        ? fields.map(({ question }, index) => `${question.header || question.question}: ${answers[index]}`).join('\n')
        : answers[0];
      await deliver({ type: 'answer_clarification', request_id: request.id, answer, attachments: refs });
      clarificationAttachments.delete(request.id);
      clarificationDrafts.delete(request.id);
      clarificationCollapsed.delete(request.id);
      await refreshMetadata();
    }));
    if (singleQuestion) {
      actions.append(pickImage, skip, submit);
      const footer = el('div', 'clarification-footer');
      if (singleOtherRow) footer.append(singleOtherRow);
      footer.append(actions);
      body.append(footer);
    } else {
      actions.append(skip, submit);
      body.append(actions);
    }
    card.append(body);
    cards.push(card);
  }
  host.replaceChildren(...cards);
  host.hidden = !cards.length;
  const clarificationOnly = cards.length > 0 && cards.every(card => card.classList.contains('clarification-card'));
  document.body.classList.toggle('composer-takeover', cards.length > 0);
  document.body.classList.toggle('clarification-only', clarificationOnly);
  const composerStack = $('composer-stack');
  if (composerStack) composerStack.inert = clarificationOnly;
  controls();
}

/* ---------------------------------------------------------- secret custody */

const SECRET_LEVEL_LABELS = { high_confidence: '高置信', ambiguous: '疑似' };

function secretFindingLabel(finding) {
  const key = finding?.key ? String(finding.key) : String(finding?.kind ?? '凭据');
  return `${SECRET_LEVEL_LABELS[finding?.level] ?? '疑似'} · ${key}`;
}

async function submitSecretCommand(command, { original, refs = [], steer }) {
  await deliver(command);
  const key = draftKey();
  if ($('message').value.trim() === original) { $('message').value = ''; resizeComposer(); }
  drafts.delete(key);
  cleanDrafts.delete(key);
  draftScan = { key: null, text: '', status: 'idle', findings: [], useTargets: [], useFields: [], error: null };
  saveDrafts();
  const sent = new Set(refs.map(ref => ref.id));
  if (sent.size) {
    attachmentDrafts.set(key, attachments().filter(item => !sent.has(item.attachment?.id)));
    renderAttachments();
  }
  if (steer) toast('已插话：将在当前回合的下一次模型调用中送达', { tone: 'info', holdMs: 2800 });
  else pendingSubmit = true;
  controls();
  await refreshMetadata();
}

function openSecretReview({ original, refs = [], scan, complement = false }) {
  if (document.querySelector('.secret-review-modal')) return;
  const dialog = el('dialog', 'modal secret-review-modal');
  const card = el('div', 'secret-review-card');
  card.setAttribute('aria-label', '凭据审查');
  const head = el('div', 'secret-review-head');
  head.append(el('h2', undefined, '检测到疑似凭据'));
  const close = iconButton('close', '关闭凭据审查', { size: 16, tooltip: '关闭' });
  head.append(close);
  const findings = el('div', 'secret-review-findings');
  for (const finding of scan.findings) {
    findings.append(el('div', 'secret-review-finding', `${secretFindingLabel(finding)} ${finding.masked ?? ''}`.trim()));
  }
  const scope = [];
  if (scan.useTargets?.length) scope.push(`目标：${scan.useTargets.join(', ')}`);
  if (scan.useFields?.length) scope.push(`字段：${scan.useFields.join(', ')}`);
  const copy = el('div', 'secret-review-copy');
  copy.append(
    el('p', undefined, '发送前请选择如何处理这段内容。'),
    findings,
    el('p', 'secret-review-scope', scope.length ? scope.join(' · ') : '消息没有声明 dotenv 目标或字段。'),
    el('p', 'secret-review-note', '安全接管：值交给 Runtime 保管，消息里只出现引用，模型与 Provider 不会收到明文。'),
    el('p', 'secret-review-warning', '明文发送：模型与 Provider 会看到这些字节，并可能被其保存。只有你明确选择时才会这样发送。'),
  );
  const error = el('p', 'secret-review-error', '');
  error.hidden = true;
  const actions = el('div', 'secret-review-actions');
  const capture = el('button', 'button primary', '安全接管并发送');
  const plaintext = el('button', 'button secondary', '明文发送（模型与 Provider 可见）');
  const back = el('button', 'button secondary', '返回');
  const buttons = [capture, plaintext, back];
  for (const button of buttons) button.type = 'button';
  back.addEventListener('click', () => dialog.close());
  const send = async plaintextAck => {
    for (const button of buttons) button.disabled = true;
    error.hidden = true;
    try {
      if (!current) await createTask();
      const sessionId = current.session.id;
      const running = ['running', 'waiting_user'].includes(current.status);
      const steer = running && (complement ? settings.busySend !== 'steer' : settings.busySend === 'steer');
      // A client-side queued message would later be delivered through a path
      // that cannot carry captures; blocking is the honest outcome.
      if (running && !steer) throw new Error('回合仍在运行：排队发送不支持凭据接管；请选择插话发送或等待回合结束');
      let content = original;
      let secret_captures = [];
      if (!plaintextAck) {
        const captured = captureDraft(original, scan.findings, () => crypto.randomUUID());
        content = captured.content;
        secret_captures = captured.captures;
      }
      const command = steer
        ? { type: 'steer_user_input', session_id: sessionId, content, attachments: refs, secret_captures, plaintext_secret_ack: plaintextAck }
        : { type: 'submit_user_input', session_id: sessionId, content, attachments: refs, secret_captures, plaintext_secret_ack: plaintextAck };
      await submitSecretCommand(command, { original, refs, steer });
      dialog.close();
    } catch (sendError) {
      error.textContent = sendError?.message ?? '发送失败';
      error.hidden = false;
      for (const button of buttons) button.disabled = false;
    }
  };
  capture.addEventListener('click', () => void send(false));
  plaintext.addEventListener('click', () => void send(true));
  actions.append(capture, plaintext, back);
  card.append(head, copy, error, actions);
  dialog.append(card);
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => { dialog.remove(); window.dispatchEvent(new Event('ui-overlay-change')); }, { once: true });
  document.body.append(dialog);
  dialog.showModal();
  window.dispatchEvent(new Event('ui-overlay-change'));
  capture.focus();
}

function openSecretPaste() {
  if (!current) { composerError('请先选择或新建会话，再粘贴凭据'); return; }
  if (document.querySelector('.secret-paste-modal')) return;
  const sessionId = current.session.id;
  const dialog = el('dialog', 'modal secret-paste-modal');
  const card = el('div', 'secret-paste-card');
  card.setAttribute('aria-label', '安全粘贴凭据');
  const head = el('div', 'secret-review-head');
  head.append(el('h2', undefined, '安全粘贴凭据'));
  const close = iconButton('close', '关闭安全粘贴', { size: 16, tooltip: '关闭' });
  head.append(close);
  const input = el('input', 'secret-paste-input');
  input.type = 'password';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.setAttribute('aria-label', '凭据值');
  input.placeholder = '粘贴凭据';
  const status = el('p', 'secret-paste-status', '值只会交给 Runtime 保管；消息与日志中只出现引用。');
  const actions = el('div', 'secret-review-actions');
  const submit = el('button', 'button primary', '接管并插入');
  const cancel = el('button', 'button secondary', '取消');
  submit.type = 'button'; cancel.type = 'button';
  cancel.addEventListener('click', () => dialog.close());
  submit.addEventListener('click', () => {
    const value = input.value;
    if (!value) { status.textContent = '请输入凭据'; return; }
    submit.disabled = true;
    input.disabled = true;
    const requestId = crypto.randomUUID();
    pendingSecretPaste.set(requestId, { sessionId, dialog, input, status, submit });
    // The plaintext leaves the DOM field immediately; the command object is
    // the only copy in this renderer.
    input.value = '';
    status.textContent = '正在接管…';
    deliver({ type: 'capture_secret', session_id: sessionId, request_id: requestId, value })
      .catch(error => {
        pendingSecretPaste.delete(requestId);
        status.textContent = error?.message ?? '接管失败';
        submit.disabled = false;
        input.disabled = false;
      });
    setTimeout(() => {
      const pending = pendingSecretPaste.get(requestId);
      if (!pending) return;
      pendingSecretPaste.delete(requestId);
      // A command receipt is not custody. Without the structured event the
      // outcome is unknown; do not insert a reference that may not exist.
      pending.status.textContent = '接管结果未知：未收到 Runtime 确认，未插入引用';
      pending.submit.disabled = false;
      pending.input.disabled = false;
    }, 20000);
  });
  actions.append(submit, cancel);
  card.append(head, input, status, actions);
  dialog.append(card);
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('close', () => {
    // A closed dialog cannot receive its own capture answer; dropping the
    // pending entry keeps the late event from writing into the composer.
    for (const [id, pending] of pendingSecretPaste) if (pending.dialog === dialog) pendingSecretPaste.delete(id);
    dialog.remove();
    window.dispatchEvent(new Event('ui-overlay-change'));
  }, { once: true });
  document.body.append(dialog);
  dialog.showModal();
  window.dispatchEvent(new Event('ui-overlay-change'));
  input.focus();
}

function applySecretCaptureEvent(event) {
  const pending = pendingSecretPaste.get(event.request_id);
  if (!pending || pending.sessionId !== event.session_id) return;
  pendingSecretPaste.delete(event.request_id);
  if (event.type === 'secret_captured') {
    const input = $('message');
    const token = `[secret:${event.secret_ref}]`;
    const prefix = input.value && !input.value.endsWith('\n') ? ' ' : '';
    input.value += prefix + token;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    pending.dialog.close();
    toast(`已安全接管：${event.masked ?? ''}`, { tone: 'success', holdMs: 3200 });
    return;
  }
  pending.status.textContent = event.error || '接管失败';
  pending.submit.disabled = false;
  pending.input.disabled = false;
}

/* ------------------------------------------------------- user direct shell */

/** `!command` is the person's own execution. It never becomes a model
 * message, never waits behind message delivery, and its command text is only
 * ever sent to the Runtime that owns the session's host execution. */
async function submitUserShellCommand(draftText, command) {
  if (composerSubmitting) return;
  if (agentDrilldown) { composerError('此子 Agent 只读：Runtime 未提供独立会话输入接口'); return; }
  if (!connectionUsable(connectionState)) { composerError('Runtime 连接不可用，命令未发送；请重试连接'); return; }
  if (!current) { composerError('请先打开或新建会话，再执行用户命令'); return; }
  if (uncertain) { composerError('上一个操作结果未知，请先刷新确认'); return; }
  composerError('');
  composerSubmitting = true;
  controls();
  try {
    if (classifyUserShell(command) === 'interactive') {
      openUserShellTerminal(draftText, command, current.session.id);
    } else {
      await startPlainUserShell(draftText, command);
    }
  } catch (error) {
    composerError(error.message);
  } finally {
    composerSubmitting = false;
    controls();
  }
}

async function startPlainUserShell(draftText, command) {
  const sessionId = current.session.id;
  const envelope = commandEnvelope(sessionId, { type: 'run_user_shell', session_id: sessionId, command }, null);
  let result;
  try { result = await api.deliver(envelope); }
  catch (error) { throw new Error(error.message); }
  if (!result.ok) {
    if (['outcome_unknown', 'transport'].includes(result.error.kind)) {
      // The command may be running. This client never replays it; the draft
      // leaves so a retry is not one keystroke away.
      uncertain = envelope;
      clearSubmittedUserShell(draftText);
      renderInteractions();
      throw new Error(`${result.error.message}（命令可能已开始，请先刷新确认）`);
    }
    throw new Error(result.error.message);
  }
  if (uncertain?.command_id === envelope.command_id) uncertain = null;
  clearSubmittedUserShell(draftText);
}

function openUserShellTerminal(draftText, command, sessionId) {
  const tab = openRightbarTab('terminal', {
    mode: 'user-shell',
    command,
    commandId: crypto.randomUUID(),
    draftText,
    title: `! ${command.length > 26 ? `${command.slice(0, 26)}…` : command}`,
  });
  if (!tab) return;
  tab.sessionId = sessionId;
  persistRightbar();
}

/** Called by the mounted terminal view once it has real dimensions. The
 * envelope identity is the correlation the Runtime echoes as
 * `origin_command_id`; command text is never the key. */
async function startUserShellTerminalExecution(tab, cols, rows) {
  const sessionId = tab.sessionId ?? current?.session.id;
  if (!sessionId) throw new Error('会话已关闭，命令未发送');
  const envelope = {
    command_id: tab.commandId,
    session_id: sessionId,
    expected_version: null,
    issued_at: new Date().toISOString(),
    command: { type: 'run_interactive_shell', session_id: sessionId, command: tab.command, cols, rows },
  };
  let result;
  try { result = await api.deliver(envelope); }
  catch (error) { throw new Error(error.message); }
  if (!result.ok) {
    if (['outcome_unknown', 'transport'].includes(result.error.kind)) {
      uncertain = envelope;
      clearSubmittedUserShell(tab.draftText);
      renderInteractions();
    }
    throw new Error(result.error.message);
  }
  if (uncertain?.command_id === envelope.command_id) uncertain = null;
  clearSubmittedUserShell(tab.draftText);
}

function clearSubmittedUserShell(draftText) {
  if (!draftText || $('message').value.trim() !== draftText) return;
  $('message').value = '';
  clearDraft();
  resizeComposer();
}

/** Keep every execution tab aligned with the Runtime's own snapshot and live
 * events. A missing execution after a reconnect is UNKNOWN, never a re-run. */
function reconcileUserShellTabs() {
  if (!current) return;
  const shells = current.session?.user_shells ?? [];
  for (const tab of Object.values(rightbarTabs)) {
    if (tab.mode !== 'user-shell') continue;
    const shell = shells.find(item => (tab.executionId && item.id === tab.executionId)
      || (!tab.executionId && item.origin_command_id && item.origin_command_id === tab.commandId));
    if (!shell) {
      if (tab.executionId && !tab.finished) terminals.markExecutionUnknown(tab, '执行状态未知');
      continue;
    }
    if (!tab.executionId) tab.executionId = shell.id;
    if (['running', 'background'].includes(shell.status)) {
      if (tab.finished) { tab.finished = false; delete tab.finishedStatus; delete tab.finishedDetail; }
      tab.running = true;
      terminals.bindExecution(tab.commandId, shell.id);
      continue;
    }
    tab.running = false;
    const status = shell.status === 'cancelled' ? 'killed' : shell.status === 'unknown' ? 'unknown' : 'exited';
    const detail = shell.status === 'unknown' ? '结果未知'
      : shell.status === 'cancelled' ? '已停止'
        : Number.isInteger(shell.exit_code) ? `退出码 ${shell.exit_code}` : '已结束';
    tab.finished = true;
    tab.finishedStatus = status;
    tab.finishedDetail = detail;
    terminals.applyFinished(tab, status, detail);
  }
}

function rerunUserShellInTerminal(command) {
  action(async () => {
    if (!current) throw new Error('请先打开或新建会话');
    openUserShellTerminal(`!${command}`, command, current.session.id);
  }, { onError: composerError, clearGlobal: false });
}

/* --------------------------------------------------------------- composer */

// The native picker is the only directory browser. An in-app shell with
// disabled navigation overstated what the bridge can read.
function openDirectoryPicker(onPicked = selectWorkspace) {
  action(async () => {
    const folder = await api.chooseFolder();
    if (folder) onPicked(folder);
  });
}

function openBotProjectMenu(anchor) {
  if (!current) return;
  const active = botNav.active();
  const owner = (active && botNav.bots().find(b => b.id === active.member))
    || botNav.sessionOwner(current.session.id);
  if (!owner) return;
  const group = active?.group || null;
  const entry = group || owner;
  const recipient = group ? active.member : null;
  const target = (workspace, extra = {}) => ({
    workspace: workspace || null,
    workspaceKind: workspace ? 'project' : 'projectless',
    ...extra,
  });
  const visitTarget = (workspace, extra) => botNav.visit(entry, recipient, undefined, false, target(workspace, extra));
  const spaces = recentWorkspaces(tasks).filter(space => !workspacePreference(space.path)?.removed);
  const checkedPath = current.session.repository || null;
  const managed = !!current.session.execution_workspace || currentExecutionKind === 'managed';
  const items = [{ heading: botText('当前对话的执行范围', 'Execution scope of this conversation') }];
  items.push({
    label: botText('无项目', 'No project'), icon: 'chat',
    checked: !checkedPath && !managed,
    onSelect: () => { void visitTarget(null); },
  });
  if (!managed) {
    items.push({
      label: botText('在当前范围新建对话', 'New conversation in current scope'), icon: 'plus',
      onSelect: () => { void visitTarget(checkedPath, { newSession: true, newConversation: true }); },
    });
  }
  for (const space of spaces.slice(0, 12)) {
    const name = workspaceDisplayName(space.path);
    items.push({
      label: name, icon: 'folder', checked: checkedPath === space.path,
      onSelect: () => { void visitTarget(space.path); },
    });
    if (checkedPath === space.path) {
      items.push({
        label: botText(`在 ${name} 新建对话`, `New conversation in ${name}`), icon: 'plus',
        onSelect: () => { void visitTarget(space.path, { newSession: true, newConversation: true }); },
      });
    }
  }
  items.push({ divider: true });
  items.push({
    label: botText('打开其他项目…', 'Open another project folder…'), icon: 'folderPlus',
    onSelect: () => action(async () => {
      const folder = await api.chooseFolder();
      if (!folder) return;
      chosenWorkspaces.set(workspaceKey(folder.path), folder);
      await visitTarget(folder.path);
    }),
  });
  if (!group) {
    items.push({
      label: botText('选择会话工作目录…', 'Choose a session folder…'), icon: 'folder',
      onSelect: () => action(async () => {
        const folder = await api.chooseFolder();
        if (!folder) return;
        await botNav.visit(entry, recipient, undefined, false, {
          workspace: null, workspaceKind: 'managed', managedBase: folder.path,
        });
      }),
    });
  }
  items.push({ divider: true });
  items.push({
    label: botText('查看历史会话…', 'View conversation history…'), icon: 'history',
    onSelect: () => botNav.manage({ selectedBot: owner.id, view: 'history' }),
  });
  openMenu({ anchor, items, width: 320, side: 'top' });
}

function openWorkspaceMenu(anchor) {
  const spaces = recentWorkspaces(tasks).filter(space => !workspacePreference(space.path)?.removed);
  const items = [];
  if (spaces.length) {
    items.push({ heading: '最近工作区' });
    for (const space of spaces.slice(0, 12)) {
      items.push({
        label: workspaceDisplayName(space.path),
        icon: 'folder',
        checked: current?.session.repository === space.path,
        onSelect: () => action(async () => {
          const folder = await api.chooseRecentWorkspace(space.path);
          if (folder) selectWorkspace(folder);
        }),
      });
    }
    items.push({ divider: true });
  }
  items.push({ label: '打开本地文件夹…', icon: 'folderPlus', onSelect: () => openDirectoryPicker() });
  items.push({ label: '使用会话工作目录', icon: 'chat', checked: !selection && !hasWorkspace(), onSelect: () => { selection = null; if (current && isHome()) current = null; requestHomeSkills({ force: true }); render(); } });
  openMenu({ anchor, items, width: 280, side: 'top' });
}

function selectWorkspace(folder) {
  const text = workspaceDraftText({ isHome: document.body.classList.contains('home'), text: $('message').value, homeDraft: drafts.get('new-session') });
  stashDraft();
  if (current) {
    drafts.set('new-session', text);
    current = null;
    history = [];
    $('conversation').replaceChildren();
  }
  selection = folder;
  requestHomeSkills({ force: true });
  if (folder?.path) {
    chosenWorkspaces.set(workspaceKey(folder.path), folder);
    if (workspacePreference(folder.path)?.removed) updateWorkspacePreference(folder.path, { removed: false });
  }
  currentSource = null;
  void refreshProviders();
  $('message').value = text;
  drafts.set('new-session', text);
  queueDraftScan('new-session', text);
  composerError('');
  render();
  $('message').focus();
}

function modelChoices(models, selected, choose) {
  return models.map(model => ({
    label: model.model, badge: model.provider, checked: sameModel(selected, model),
    onSelect: () => choose(model),
  }));
}

function openModelMenu(anchor) {
  if (current) {
    const models = current.session.available_models ?? [];
    const items = [];
    if (!models.length) {
      items.push({ heading: '暂无可用模型' });
      items.push({ label: '打开模型设置', icon: 'settings', onSelect: () => openSettings('models') });
    } else {
      items.push({ heading: '模型' });
      for (const model of models) {
        items.push({
          label: model.model,
          badge: model.provider,
          checked: sameModel(sessionModelState(current.session).configured, model),
          onSelect: () => action(async () => {
            if (uploadPending()) throw new Error('附件处理尚未完成，暂不能切换模型');
            await deliver({ type: 'select_model', session_id: current.session.id, model });
            await refreshMetadata();
            // The runtime's committed row is the confirmation; the model the
            // live turn is still sending to is NOT evidence the row moved.
            const selected = sessionModelState(current.session);
            if (!sameModel(selected.configured, model)) throw new Error('Runtime 尚未确认模型切换');
            if (selected.rejected) {
              // The running turn could not apply this committed choice; the
              // runtime's own notification carries the detailed result.
              awaitingSwitch = null;
            } else if (selected.waiting) {
              // Committed mid-turn: say what will happen, not what did.
              awaitingSwitch = { sessionId: current.session.id, model };
              toast(`将在下一次模型请求时切换至 ${model.model}`, { tone: 'info', holdMs: 2600 });
            } else {
              awaitingSwitch = null;
              toast(`已切换模型：${model.model}`, { tone: 'info', holdMs: 1800 });
            }
          }),
        });
      }
    }
    openMenu({ anchor, items, width: 280, side: 'top', align: 'end' });
    return;
  }
  // No session: read the configured models from the host. Selecting one is a
  // pending choice; the session is created only when the person actually
  // sends (or explicitly starts a new session).
  void (async () => {
    let models;
    try {
      models = (await api.listModels(selection?.id ?? null))?.models ?? [];
    } catch (error) {
      toast(`无法读取模型配置：${error?.message ?? '未知错误'}`, { tone: 'error', holdMs: 4200 });
      return;
    }
    const items = [];
    if (!models.length) {
      items.push({ heading: '暂无可用模型' });
      items.push({ label: '配置 Provider', icon: 'settings', onSelect: () => openProviderEditor({ mode: 'add' }) });
    } else {
      items.push({ heading: '模型（新会话使用）' });
      items.push(...modelChoices(models, pendingModel ?? providerState.data?.resolved_default_model, model => {
        pendingModel = { provider: model.provider, model: model.model };
        renderComposerMeta();
        controls();
        toast(`新会话将使用${model.model}`, { tone: 'info', holdMs: 1800 });
      }));
    }
    openMenu({ anchor, items, width: 280, side: 'top', align: 'end' });
  })();
}

function permissionChoices(selected, choose, localize) {
  return PERMISSION_MODES.map(([mode, label]) => ({
    label: localize ? localize(mode) : label,
    icon: mode === 'full_access' ? 'shieldCheck' : 'shield',
    checked: selected === mode, onSelect: () => choose(mode),
  }));
}

function openPermissionMenu(anchor) {
  action(async () => {
    if (!current) await createTask();
    openMenu({
      anchor, width: 300, side: 'top',
      items: permissionChoices(current.session.mode, mode => action(async () => {
        if (uploadPending() || uncertain) throw new Error('请先处理当前未完成的操作');
        const id = current.session.id;
        await deliver(permissionCommand(id, mode));
        await refreshMetadata();
        if (!permissionConfirmed(current, id, mode)) throw new Error('Runtime 尚未确认权限模式切换');
      })),
    });
  });
}

const COLLABORATION_MODES = [['chat', '对话'], ['plan', '计划'], ['goal', '目标']];
const COLLABORATION_HINTS = {
  chat: '对话：普通回合，回答即结束',
  plan: '计划：只读规划，写入需要审批；回答即结束',
  goal: '目标：由 Runtime 持续执行到完成或阻塞',
};
function collaborationIcon(axis) {
  return axis === 'goal' ? 'compass' : axis === 'plan' ? 'list' : 'chat';
}

/**
 * The execution-mode picker. Browsing is inert: it creates no session, starts
 * no Goal, clears no plan and does not interrupt a running turn. The choice
 * becomes a fact only through the create request (no session yet) or the
 * Runtime's snapshot after `set_product_axes`.
 */
function openCollaborationMenu(anchor) {
  const sessionAxis = current ? (current.session.collaboration ?? 'chat') : pendingCollaboration;
  const items = COLLABORATION_MODES.map(([axis, label]) => ({
    label,
    icon: collaborationIcon(axis),
    checked: axis === sessionAxis,
    title: COLLABORATION_HINTS[axis],
    onSelect: () => {
      if (!current) {
        pendingCollaboration = axis;
        renderComposerMeta();
        controls();
        toast(`新会话将使用${label}模式`, { tone: 'info', holdMs: 1800 });
        return;
      }
      if (axis === (current.session.collaboration ?? 'chat')) return;
      applyCollaboration(axis);
    },
  }));
  items.push({ divider: true });
  items.push({ label: current ? '切换只影响之后的回合' : '创建会话时生效', disabled: true });
  openMenu({ anchor, items, width: 260, side: 'top', align: 'start' });
}

/**
 * Ask the Runtime to change the session's axis and require its snapshot to
 * confirm. A refusal keeps the Runtime's value on screen; nothing here is
 * optimistically applied.
 */
function applyCollaboration(axis) {
  action(async () => {
    if (!current || !validCollaboration(axis)) return;
    if (uncertain) throw new Error('上一个操作结果未知，请先刷新确认');
    const id = current.session.id;
    const from = current.session.collaboration ?? 'chat';
    if (from === axis) return;
    collaborationSwitch = { sessionId: id, target: axis };
    renderComposerMeta();
    try {
      await deliver(collaborationCommand(id, axis));
      await refreshMetadata();
      if (!collaborationConfirmed(current, id, axis)) throw new Error('Runtime 尚未确认执行模式切换');
    } finally {
      if (collaborationSwitch?.sessionId === id) collaborationSwitch = null;
      renderComposerMeta();
      controls();
    }
  }, { onError: composerError, clearGlobal: false });
}


function skillRowsForSession() {
  const sessionId = current?.session.id;
  if (!sessionId || skillRead?.owner !== sessionId || skillRead.status !== 'confirmed') return [];
  return skillRead.data?.skills ?? [];
}

function composerSkillRows() {
  if (current?.session.id) return skillRowsForSession();
  return homeSkills.key === (selection?.id ?? '') ? homeSkills.skills : [];
}

function lastToolWithOutput() {
  return current?.tools.findLast(item => item.output || item.status === 'completed' || item.status === 'failed');
}

function thinkingUnavailableReason() {
  if (!current) return '请先选择或新建会话';
  const thinking = current.session.thinking;
  if (!thinking) return 'Runtime 未返回 Thinking 状态';
  if (thinking.access === 'unsupported') return '当前模型不进行思考';
  if (thinking.access === 'fixed' || !thinking.choices?.length) return '当前模型不能调整思考强度';
  return null;
}

function commandCatalog() {
  const session = !!current;
  const workspace = hasWorkspace();
  const running = ['running', 'waiting_user'].includes(current?.status);
  const review = reviewEntry();
  const thinkingReason = thinkingUnavailableReason();
  const sessionReason = '请先选择或新建会话';
  const idleReason = '等当前回合结束或停止后再试';
  const workspaceReason = session ? '当前会话没有工作区' : '请先打开有工作区的会话';
  const frozenReason = uncertain ? '上一个操作结果未知，请先刷新确认'
    : uploadPending() ? '请先处理当前的附件上传'
    : loading ? '请等待当前操作完成' : null;
  const usage = {
    goal: '/goal <任务> · /goal status · /goal clear',
    btw: '/btw <问题>',
    remember: '/remember <笔记>',
    dream: '/dream [batch]',
    jump: '/jump <轮次>',
    'permission-contract': '/permission-contract v2',
  };
  // Commands implemented here remain discoverable even when their context
  // requirements are unmet. Terminal-only commands keep their instructions.
  const entries = [
    ...(sideMode ? [
      ['add', 'side-parent', '发送到主会话', !!current, 'arrowUp', null, sessionReason],
      ['add', 'side-latest', '附加最新主进展', !!current, 'layers', null, sessionReason],
      ['add', 'side-context', '移除引用上下文', !!current, 'close', null, sessionReason],
    ] : []),
    ...(!botNav.owner() && !botNav.active() && current?.session.repository ? [
      ['add', 'bot-transfer', botText('交给 Bot', 'Hand off to a Bot'), true, 'bot', null, null],
    ] : []),
    ['add', 'file', '添加图片', true, 'paperclip', null, null, ['image', 'attach']],
    ['add', 'reference', '引用工作区文件', !!sessionFileRoot(), 'file', null, '请先打开有工作目录的会话'],
    ['add', 'secret', '安全粘贴凭据', session, 'shield', null, '请先选择或新建会话'],
    ['agent', 'model', '模型', true, 'layers', null, null],
    ['agent', 'permission', '权限', session, 'shield', null, '请先选择会话，或在设置中调整新会话的默认权限', ['mode']],
    ['agent', 'thinking', 'Thinking', !thinkingReason, 'sparkle', null, thinkingReason],
    ['agent', 'plan', '协作模式', true, 'compass', null, null, ['collab']],
    ['agent', 'goal', '目标', session, 'compass', null, '请先选择会话，或在协作模式中选择「目标」后发送首条任务', [], true],
    ['agent', 'review', '审查', review.enabled, 'review', null, review.reason],
    ['agent', 'compact', '压缩', session && !running, 'archive', null, session ? idleReason : sessionReason],
    ['agent', 'skills', '技能', true, 'sparkle', null, null],
    ['view', 'diff', '工作区变更', workspace, 'diff', null, workspaceReason],
    ['view', 'trace', '执行轨迹', session, 'pulse', null, sessionReason],
    ['view', 'context', '上下文占用', session, 'layers', null, sessionReason],
    ['view', 'usage', 'Token 用量', !!current?.usage, 'pulse', null, session ? '当前会话还没有用量数据' : sessionReason],
    ['view', 'find', '查找对话', session, 'search', null, sessionReason, ['search']],
    ['view', 'tasks', '会话列表', true, 'list', null, null, ['sessions']],
    ['session', 'new', '新会话', true, 'plus', null, null],
    ['session', 'rename', '重命名会话', session, 'edit', null, '请先选择或新建会话'],
    ['session', 'fork', '分叉会话', session, 'branch', null, '请先选择或新建会话'],
    ['session', 'copy', '复制最后回答', session, 'copy', null, '请先选择或新建会话'],
    ['session', 'output', '完整工具输出', !!lastToolWithOutput(), 'terminal', null, session ? '当前会话还没有可查看的工具输出' : sessionReason],
    ['session', 'export', '导出会话', false, 'download', true, '在设置 → 存储管理选择会话的「导出当前文本」', ['save']],
    ['system', 'settings', '设置', true, 'settings', null, null],
    ['system', 'mcp', 'MCP 服务', true, 'plugins', null, null],
    ['system', 'schedules', '自动化任务', true, 'automation', null, null],
    ['system', 'theme', '外观', true, 'sun', null, null],
    ['system', 'reload', '重新加载配置', true, 'refresh', null, null],
    ['system', 'help', '命令与快捷键', true, 'question', null, null],
    ['system', 'feedback', '意见反馈', true, 'feedback', null, null],
    ['system', 'btw', '侧边提问', session, 'chat', null, sessionReason, [], true],
    ['system', 'recap', '目标回顾', session, 'history', null, sessionReason],
    ['system', 'restore', '恢复检查点', !running && !!current?.session.checkpoints?.length, 'history', null,
      !session ? sessionReason : running ? idleReason : '当前会话没有可恢复的检查点', ['checkpoint', 'rewind']],
    ['system', 'recover', '确认中断调用', !running && !!session, 'refresh', null,
      !session ? sessionReason : running ? idleReason : null],
    ['system', 'doctor', '诊断', session, 'pulse', null, sessionReason],
    ['system', 'clean', '清理本地存储', false, 'trash', true, '在终端运行 leveler clean 查看清理计划'],
    ['system', 'trust', '定义信任', true, 'shield', null, null],
    // Cross-session memory. The runtime owns the store, the capture queue and
    // Dream; this page only projects its answers and sends typed commands.
    ['view', 'memory', '跨会话记忆', session, 'fileText', null, sessionReason],
    ['session', 'remember', '记住一条笔记', session, 'edit', null, sessionReason, [], true],
    ['session', 'dream', '立即整理记忆', session && !running, 'sparkle', null,
      session ? '回合运行中不能运行记忆整理，请先等待或停止' : sessionReason, [], true],
    ['session', 'flush', '刷新记忆索引', session && !running, 'refresh', null,
      session ? '回合运行中不能刷新记忆索引，请先等待或停止' : sessionReason],
    ['system', 'update', '检查 Runtime 更新', true, 'download', null, null, ['upgrade']],
    ['system', 'jump', '跳转回合', session, 'arrowDown', null, sessionReason, [], true],
    ['system', 'resume-claude', '继续 Claude 会话', false, 'download', true, '在 CodeLeveler 终端界面运行 /resume-claude [session-id]'],
    ['system', 'resume-codex', '继续 Codex 会话', false, 'download', true, '在 CodeLeveler 终端界面运行 /resume-codex [session-id]'],
    ['system', 'permission-contract', '权限契约', session, 'shield', null, sessionReason, [], true],
    ['system', 'exit', '退出桌面', true, 'logout', null, null, ['quit']],
  ];
  const base = entries.map(([group, id, label, available, icon, terminalOnly, reason, aliases, takesArgument]) => ({
    group, id, label, icon, terminalOnly: terminalOnly === true, badge: terminalOnly ? '终端专属' : null,
    aliases: aliases ?? [], takesArgument: !!takesArgument,
    optionalArgument: id === 'dream', usage: usage[id],
    enabled: available && !frozenReason,
    reason: available ? frozenReason : reason,
  }));
  // Skills come from the Runtime's own registry. A disabled Skill keeps its
  // reason so a typed `/name` is refused with the fact that made it unusable,
  // never with a generic "unknown command".
  const owned = new Set(base.flatMap(entry => [entry.id, ...entry.aliases]));
  const skills = skillCommandEntries(composerSkillRows(), owned).map(skill => ({
    ...skill,
    aliases: skill.aliases ?? [],
    // The composer is frozen while another send is unresolved, exactly like
    // every product command; the Runtime still re-resolves on submit.
    enabled: skill.enabled && !frozenReason,
    reason: skill.enabled ? frozenReason : skill.reason,
  }));
  return [...base, ...skills];
}

let commandPaletteEvents = null;
let composingCommand = false;

function positionCommandMenu(node) {
  const card = $('composer-card').getBoundingClientRect();
  const gap = 6;
  const viewportInset = 8;
  const above = Math.max(0, card.top - gap - viewportInset);
  const below = Math.max(0, innerHeight - card.bottom - gap - viewportInset);
  const placeBelow = above < 140 && below > above;
  const width = Math.min(364, card.width - 16, innerWidth - viewportInset * 2);
  node.style.width = `${Math.floor(width)}px`;
  node.style.maxHeight = `${Math.floor(Math.min(320, innerHeight * .44, placeBelow ? below : above))}px`;
  const left = Math.max(viewportInset, Math.min(card.left + 8, innerWidth - width - viewportInset));
  const top = placeBelow ? card.bottom + gap : card.top - gap - node.offsetHeight;
  node.style.left = `${Math.round(left)}px`;
  node.style.top = `${Math.round(top)}px`;
}

function completeCommandToken(command, withArgument) {
  closeComposerPopovers();
  const input = $('message');
  input.value = `/${command.id}${withArgument ? ' ' : ''}`;
  input.focus({ preventScroll: true });
  input.setSelectionRange(input.value.length, input.value.length);
  syncComposerDraft();
}

function desktopCommandCandidates() {
  return commandCatalog().filter(command => !command.terminalOnly && command.kind !== 'skill');
}

function slashCandidates(query) {
  return slashMenuCandidates(query, commandCatalog(), { hasSession: !!current });
}

function commandMenuSignature(candidates) {
  return JSON.stringify(candidates.map(command => [command.id, command.enabled, command.reason]));
}

function commandToken(command, query) {
  const canonical = `/${command.id}`;
  const prefix = query && query.length > 1 ? query : '';
  const alias = prefix && !canonical.startsWith(prefix)
    ? command.aliases?.find(name => `/${name}`.startsWith(prefix))
    : null;
  const value = alias ? `/${alias}` : canonical;
  const token = el('code', 'command-token');
  if (prefix && value.startsWith(prefix)) {
    token.append(el('mark', undefined, value.slice(0, prefix.length)), value.slice(prefix.length));
  } else token.textContent = value;
  return token;
}

function openCommandMenu(candidates = desktopCommandCandidates(), { query = null, previousId = null } = {}) {
  closeComposerPopovers({ notify: false });
  closeMenu();
  const input = $('message');
  const node = el('div', 'menu command-popover');
  node.id = 'command-popover';
  node.dataset.signature = commandMenuSignature(candidates);
  candidates = orderCommandGroups(candidates);
  if (query !== null) node.dataset.query = query;
  const list = el('div', 'command-options');
  list.id = 'command-options';
  list.setAttribute('role', 'listbox');
  list.setAttribute('aria-label', '指令候选');
  list.setAttribute('aria-keyshortcuts', 'ArrowUp ArrowDown Home End');
  const footer = el('div', 'command-footer');
  const detail = el('div', 'command-detail');
  detail.setAttribute('role', 'status');
  const shortcuts = el('div', 'command-shortcuts');
  const navigate = el('span', undefined, '↑↓ 选择');
  const accept = el('span');
  shortcuts.append(navigate, accept, el('span', undefined, 'Esc 关闭'));
  footer.append(detail, shortcuts);
  node.append(list, footer);

  const exact = candidates.find(command => query === `/${command.id}` || command.aliases?.some(alias => query === `/${alias}`));
  let selected = candidates.find(command => command.id === previousId) ?? exact ?? candidates.find(command => command.enabled) ?? candidates[0];
  const buttons = new Map();
  let section;
  let group;
  const requiresArgument = command => command.kind === 'skill' || (command.takesArgument && !command.optionalArgument);
  const apply = (command, keyboard) => {
    if (!command.enabled) return;
    const matchedName = command.id === exact?.id;
    if (requiresArgument(command) || (command.takesArgument && !(keyboard && matchedName))) {
      completeCommandToken(command, true);
      return;
    }
    closeComposerPopovers();
    void executeCommand(command.id, '', { preserveDraft: query === null });
  };

  for (const command of candidates) {
    if (command.group !== group) {
      group = command.group;
      const label = ({ add: '添加', agent: 'Agent', view: '查看', session: '会话', system: '系统', skills: '技能' })[group] ?? '指令';
      section = el('div');
      section.setAttribute('role', 'group');
      section.setAttribute('aria-label', label);
      const heading = el('div', 'menu-heading', label);
      heading.setAttribute('aria-hidden', 'true');
      section.append(heading);
      list.append(section);
    }
    const button = el('button', 'menu-item');
    button.type = 'button';
    button.tabIndex = -1;
    button.id = `command-option-${buttons.size}`;
    button.dataset.commandId = command.id;
    if (command.id === 'bot-transfer') button.id = command.id;
    button.setAttribute('role', 'option');
    button.setAttribute('aria-label', command.label);
    button.disabled = !command.enabled;
    const copy = el('span', 'command-copy');
    const label = el('span', 'command-label');
    const token = commandToken(command, query);
    token.id = `${button.id}-token`;
    button.setAttribute('aria-describedby', token.id);
    label.append(el('span', 'menu-label', command.label), token);
    copy.append(label);
    if (!command.enabled) {
      button.title = command.reason ?? '当前不可用';
      button.setAttribute('aria-disabled', 'true');
      const reason = el('span', 'command-unavailable', button.title);
      reason.id = `${button.id}-reason`;
      button.setAttribute('aria-describedby', `${token.id} ${reason.id}`);
      copy.append(reason);
      if (command.badge) label.append(el('span', 'badge-unconnected', command.badge));
    }
    button.append(iconNode(command.icon ?? 'command', { size: 14 }), copy);
    button.addEventListener('mousedown', event => event.preventDefault());
    button.addEventListener('pointermove', () => {
      if (selected !== command) select(command);
    });
    button.addEventListener('click', () => apply(command, false));
    section.append(button);
    buttons.set(command, button);
  }
  if (!candidates.length) list.append(el('p', 'command-empty', '没有匹配的指令'));

  function select(command, scroll = false) {
    selected = command;
    const active = buttons.get(command);
    node.dataset.selected = command?.id ?? '';
    for (const button of buttons.values()) button.setAttribute('aria-selected', String(button === active));
    if (active) input.setAttribute('aria-activedescendant', active.id);
    else input.removeAttribute('aria-activedescendant');
    detail.textContent = command?.enabled
      ? command.description || command.usage || (requiresArgument(command) ? `补全 /${command.id} 后输入内容` : `已选中 ${command.label}`)
      : command ? `/${command.id} 当前不可用` : '输入命令名称以搜索全部指令';
    accept.textContent = command?.enabled
      ? requiresArgument(command) ? 'Tab / Enter 补全' : 'Tab 补全 · Enter 执行'
      : '';
    navigate.hidden = candidates.length < 2;
    positionCommandMenu(node);
    if (scroll && command === candidates[0]) list.scrollTop = 0;
    else if (scroll) active?.scrollIntoView({ block: 'nearest' });
  }

  commandPaletteEvents = new AbortController();
  const { signal } = commandPaletteEvents;
  document.addEventListener('keydown', event => {
    if (event.target !== input || composingCommand || event.isComposing || event.keyCode === 229) return;
    if (document.querySelector('dialog[open]')) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeComposerPopovers();
      return;
    }
    if (event.shiftKey && event.key === 'Tab') { closeComposerPopovers(); return; }
    if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return;
    if (candidates.length && ['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
      event.preventDefault();
      const index = candidates.indexOf(selected);
      const offset = event.key === 'ArrowUp' ? -1 : 1;
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? candidates.length - 1
        : (index + offset + candidates.length) % candidates.length;
      select(candidates[next], true);
      return;
    }
    if (event.key === 'Tab' && !selected?.enabled) { closeComposerPopovers(); return; }
    if (!selected && event.key === 'Enter') { closeComposerPopovers(); return; }
    if (!selected || !['Tab', 'Enter'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.key === 'Tab') completeCommandToken(selected, requiresArgument(selected));
    else if (selected.enabled) apply(selected, true);
    else {
      composerError(selected.reason ?? '当前不可用');
      positionCommandMenu(node);
    }
  }, { capture: true, signal });
  window.addEventListener('resize', () => positionCommandMenu(node), { signal });
  document.body.append(node);
  input.setAttribute('aria-autocomplete', 'list');
  input.setAttribute('aria-controls', list.id);
  input.focus({ preventScroll: true });
  select(selected, true);
  window.dispatchEvent(new Event('ui-overlay-change'));
}

function openSlashMenu() {
  const query = $('message').value.trimStart();
  if (!/^\/[A-Za-z0-9._:-]*$/.test(query)) { closeComposerPopovers(); return; }
  const palette = $('command-popover');
  const previousId = palette?.dataset.query === query ? palette.dataset.selected : null;
  openCommandMenu(slashCandidates(query), { query, previousId });
  if (current) requestSkills({ quiet: true });
  else requestHomeSkills();
}

function refreshCommandMenu() {
  paintComposerCommand();
  const palette = $('command-popover');
  const input = $('message');
  if (!palette || document.activeElement !== input) return;
  const query = palette.dataset.query ?? null;
  if (query !== null && query !== input.value.trimStart()) return;
  const candidates = query === null ? desktopCommandCandidates() : slashCandidates(query);
  if (commandMenuSignature(candidates) === palette.dataset.signature) return;
  openCommandMenu(candidates, { query, previousId: palette.dataset.selected });
}

function closeComposerPopovers({ notify = true } = {}) {
  const node = $('command-popover');
  if (!node) return;
  commandPaletteEvents?.abort();
  commandPaletteEvents = null;
  const input = $('message');
  input.removeAttribute('aria-controls');
  input.removeAttribute('aria-activedescendant');
  input.removeAttribute('aria-autocomplete');
  node.remove();
  if (notify) window.dispatchEvent(new Event('ui-overlay-change'));
}

async function executeCommand(id, argument = '', { preserveDraft = false } = {}) {
  const command = commandCatalog().find(item => item.id === id);
  if (!command?.enabled) { composerError(command?.reason ?? '命令当前不可用'); return; }
  closeComposerPopovers();
  if (id === 'bot-transfer') {
    botNav.transferDraft({ id: current.session.id, source: currentSource, workspace: current.session.repository,
      text: preserveDraft ? $('message').value : argument, scroll: $('conversation-scroll').scrollTop, rightbarOpen });
    return;
  }
  if (command.kind === 'skill') {
    // A Skill takes optional arguments; insert the command and let the person
    // finish the instruction instead of sending a bare `/name` immediately.
    $('message').value = `/${id} `;
    $('message').focus();
    controls();
    return;
  }
  if (id === 'goal') {
    // A bare `/goal` edits the composer; `/goal <task>` is the Runtime's typed
    // RunGoal command, never a prose message that only looks like a command.
    const objective = argument.trim();
    if (!objective) { $('message').value = '/goal '; $('message').focus(); return; }
    const head = objective.split(/\s+/)[0].toLowerCase();
    if (head === 'status') {
      const execution = current.session.execution_task;
      const state = execution
        ? execution.user_paused ? '已暂停 · 等待你的指令' : execution.running ? '执行中' : '待继续'
        : collaborationLabel(current.session.collaboration);
      toast(`目标状态：${state}`, { tone: 'info', holdMs: 3200 });
      return;
    }
    if (['clear', 'cancel', 'stop'].includes(head)) {
      action(async () => {
        const wasGoal = (current.session.collaboration ?? 'chat') === 'goal';
        if (wasGoal) await deliver(collaborationCommand(current.session.id, 'chat'));
        if (current.session.execution_task || ['running', 'waiting_user'].includes(current.status)) {
          await deliver({ type: 'cancel_task', session_id: current.session.id });
        }
        await refreshMetadata();
        toast(wasGoal ? '已结束目标模式' : '当前没有进行中的目标', { tone: 'info', holdMs: 2400 });
      }, { onError: composerError, clearGlobal: false });
      return;
    }
    if (botNav.needsRecipient()) { botNav.pickRecipient(); return; }
    action(async () => {
      // A goal may open with pictures; they belong to its opening message.
      if (uploadPending()) { composerError('请先等待图片上传完成'); return; }
      const refs = attachments().filter(item => item.status === 'ready').map(item => item.attachment);
      await deliver({
        type: 'run_goal', session_id: current.session.id, content: objective,
        attachments: refs, require_new_turn: false,
      });
      const sent = new Set(refs.map(ref => ref.id));
      attachmentDrafts.set(draftKey(), attachments().filter(item => !sent.has(item.attachment?.id)));
      renderAttachments();
      pendingSubmit = true;
      $('message').value = '';
      clearDraft();
      resizeComposer();
      await refreshMetadata();
    }, { onError: composerError, clearGlobal: false });
    return;
  }
  if (id === 'btw' && botNav.needsRecipient()) { botNav.pickRecipient(); return; }
  if (id === 'side-parent') {
    openSideParentPreview($('message').value.trim());
    return;
  }
  if (id === 'side-latest') {
    action(async () => {
      await api.includeLatest();
      toast('下次发送将附带最新主进展', { tone: 'success', holdMs: 2200 });
    }, { onError: composerError, clearGlobal: false });
    return;
  }
  if (id === 'side-context') {
    action(async () => {
      const context = await api.sideContext();
      await api.removeSideContext();
      toast(context?.quote || context?.summary ? '已移除引用上下文' : '当前没有引用上下文', { tone: 'info', holdMs: 2200 });
    }, { onError: composerError, clearGlobal: false });
    return;
  }
  if (!preserveDraft) {
    $('message').value = '';
    clearDraft();
    resizeComposer();
  }
  composerError('');
  controls();
  if (id === 'file') { uploadAttachment(); return; }
  if (id === 'reference') { openRightbarTab('files'); return; }
  if (id === 'secret') { openSecretPaste(); return; }
  if (id === 'btw') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    const question = String(argument ?? '').trim();
    if (!question) { composerError('用法：/btw <问题>'); return; }
    action(async () => {
      await deliver({ type: 'btw', session_id: current.session.id, question });
      toast('侧边提问已发送（只读，不影响主任务）', { tone: 'info', holdMs: 2200 });
    }, { onError: composerError, clearGlobal: false });
    return;
  }
  if (id === 'recap') {
    action(() => deliver({ type: 'recap', session_id: current.session.id }), {
      onError: composerError, clearGlobal: false,
    });
    return;
  }
  if (id === 'restore') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(current.status)) { composerError('回合运行中不能恢复检查点，请先停止或等待结束'); return; }
    openCheckpointDialog();
    return;
  }
  if (id === 'recover') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(current.status)) { composerError('回合运行中不能确认中断调用，请先停止或等待结束'); return; }
    action(() => openRecoveryDialog(), { onError: composerError, clearGlobal: false });
    return;
  }
  if (id === 'doctor') {
    action(async () => {
      const report = await requestDiagnostics();
      openDiagnosticsDialog(report);
    }, { onError: composerError, clearGlobal: false });
    return;
  }
  // Cross-session memory: one read-only page plus the runtime's typed
  // management commands. None of these becomes a message to the model.
  if (id === 'memory') { openMemoryDialog(); return; }
  if (id === 'remember') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    const note = String(argument ?? '').trim();
    if (!note) {
      // A bare `/remember` primes the composer; the argument is the note.
      $('message').value = '/remember ';
      $('message').focus();
      controls();
      return;
    }
    if (new TextEncoder().encode(note).length > 64 * 1024) { composerError('内容超过 64 KiB 上限'); return; }
    sendMemoryAction({ type: 'remember_memory', content: note }, '记忆写入');
    return;
  }
  if (id === 'dream') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(current.status)) { composerError('回合运行中不能运行记忆整理，请先等待或停止'); return; }
    const mode = String(argument ?? '').trim().toLowerCase();
    if (mode && mode !== 'batch') { composerError('用法：/dream 或 /dream batch'); return; }
    if (mode === 'batch' && memoryView.status && !memoryView.status.batch_dream_enabled) {
      composerError('当前配置未启用批量整理');
      return;
    }
    sendMemoryAction({ type: 'run_memory_dream', batch: mode === 'batch' }, mode === 'batch' ? '批量记忆整理' : '记忆整理');
    return;
  }
  if (id === 'flush') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(current.status)) { composerError('回合运行中不能刷新记忆索引，请先等待或停止'); return; }
    sendMemoryAction({ type: 'flush_memory' }, '记忆捕获刷新');
    return;
  }
  if (id === 'trust') { presetPane = 'skills'; openSettings('presets'); return; }
  if (id === 'jump') {
    const requested = String(argument ?? '').trim();
    const turn = /^\d+$/.test(requested) ? Number(requested) : 0;
    const nodes = [...document.querySelectorAll('#conversation .message.user[data-message-id]')];
    if (!Number.isInteger(turn) || turn < 1 || turn > nodes.length) {
      composerError(nodes.length ? `用法：/jump <1-${nodes.length}>` : '当前对话还没有可跳转的回合');
      return;
    }
    nodes[turn - 1].scrollIntoView({ block: 'start', behavior: 'smooth' });
    return;
  }
  if (id === 'permission-contract') {
    if (!current) { composerError('请先选择或新建会话'); return; }
    const argumentText = String(argument ?? '').trim().toLowerCase();
    if (argumentText !== 'v2') { composerError('用法：/permission-contract v2'); return; }
    action(confirmPermissionContract, { onError: composerError, clearGlobal: false });
    return;
  }
  if (id === 'feedback') { openFeedbackDialog(); return; }
  if (id === 'diff') {
    if (!current?.session.repository) { composerError('当前会话没有工作区'); return; }
    openRightbarTab('changes');
    requestDiff();
    return;
  }
  if (id === 'review') { openReviewDialog(); return; }
  if (id === 'permission') { openPermissionMenu($('permission-picker')); return; }
  if (id === 'model') { openModelMenu($('model-picker')); return; }
  if (id === 'compact') {
    action(async () => {
      await deliver({ type: 'compact_context', session_id: current.session.id });
      toast('已请求压缩上下文', { tone: 'info', holdMs: 2200 });
    });
    return;
  }
  if (id === 'thinking') { openThinkingMenu($('model-picker')); return; }
  if (id === 'plan') { openCollaborationMenu($('mode-picker')); return; }
  if (id === 'skills') { presetPane = 'skills'; openSettings('presets'); return; }
  if (id === 'settings' || id === 'theme') { openSettings('general'); return; }
  if (id === 'update') {
    checkForUpdate();
    openSettings('general');
    $('settings-content').querySelector('.desktop-update-indicator')?.scrollIntoView({ block: 'nearest' });
    return;
  }
  if (id === 'exit') { window.close(); return; }
  if (id === 'mcp') { openSettings('mcp'); return; }
  if (id === 'schedules') { openSchedulesPage(); return; }
  if (id === 'help') { openCommandMenu(); return; }
  if (id === 'trace') { document.querySelector('#view-tabs [data-view="trajectory"]')?.click(); return; }
  if (id === 'context') { openTokenStats('context'); return; }
  if (id === 'usage') {
    if (!current?.usage && !(current?.sessionUsage?.requests > 0) && !telemetryProjection(current).goal) { composerError('当前会话还没有用量数据'); return; }
    openTokenStats('usage');
    return;
  }
  if (id === 'find') { openFind(); return; }
  if (id === 'tasks') { openSidebarSearch(); return; }
  if (id === 'new') { void newSession(); return; }
  if (id === 'rename') { beginTitleEdit(); return; }
  if (id === 'fork') {
    const task = tasks.find(selectedTask);
    if (!task) { composerError('当前会话尚未进入任务列表'); return; }
    await action(() => forkTask(task), { onError: composerError, clearGlobal: false });
    return;
  }
  if (id === 'copy') {
    const answers = [...document.querySelectorAll('#conversation .message.assistant .markdown')];
    const text = answers.at(-1)?.innerText ?? '';
    if (!text) { composerError('当前会话还没有可复制的回答'); return; }
    action(() => copyText(api, text));
    return;
  }
  if (id === 'output') {
    const tool = lastToolWithOutput();
    if (!tool) { composerError('当前会话还没有可查看的工具输出'); return; }
    openToolOutput(tool);
    return;
  }
  if (id === 'reload') {
    action(async () => {
      const result = await api.reloadRuntime();
      if (result?.requested) toast('已请求 Runtime 重新加载配置', { tone: 'success', holdMs: 2200 });
      else if (result?.reason === 'no_runtime') toast('当前没有运行中的 Runtime', { tone: 'info', holdMs: 2200 });
      else toast(`重新加载失败：${result?.message ?? '未知原因'}`, { tone: 'error', holdMs: 3600 });
    });
    return;
  }
  composerError(command.reason ?? '命令当前不可用');
}

// Sonnet 5.5's `off` is `between_tools`: only up-front thinking is off while
// thinking between tool calls remains available. Label it from the runtime's
// structured off mode instead of claiming a true disabled state.
function thinkingLabel(thinking, level) {
  return thinkingLevelLabel(level, thinking?.off_mode ?? null);
}

function openThinkingMenu(anchor) {
  // Thinking is session metadata from the Runtime snapshot; the projection
  // never keeps a second copy at the top level.
  const reason = thinkingUnavailableReason();
  if (reason) { composerError(reason); return; }
  const thinking = current.session.thinking;
  openMenu({
    anchor, align: 'end', width: 220,
    items: [
      { heading: 'Thinking' },
      ...thinking.choices.map(level => ({
        label: thinkingLabel(thinking, level),
        checked: thinking.current === level,
        onSelect: () => action(async () => {
          await deliver({ type: 'set_thinking_level', session_id: current.session.id, level });
          await refreshMetadata();
          toast(`Thinking：${thinkingLabel(thinking, level)}`, { tone: 'success', holdMs: 1800 });
        }),
      })),
    ],
  });
}

/* --------------------------------------------------------------- lifecycle */

function dismissPage() {
  if (sideMode) return;
  if (!entryPage && !botsPage.isManagerOpen()) return;
  if (entryPage === 'bots') {
    botsPage.close();
    $('entry-page').classList.remove('bot-entry');
  } else if (botsPage.isManagerOpen()) {
    botsPage.close();
  }
  entryPage = null;
  $('entry-page').hidden = true;
  stopSchedulePolling();
  for (const button of document.querySelectorAll('.panel-row')) button.setAttribute('aria-current', 'false');
}

async function newSession() {
  if (sideMode) return;
  await ensureProviderState();
  if (providerConfigurationBlocksStart()) {
    composerError(providerSetupMessage());
    render();
    return;
  }
  dismissPage();
  resetScheduleProjection();
  resetMcpForSessionChange();
  resetMemoryForSessionChange();
  if (!agentDrilldown) stashDraft();
  clearAgentDrilldown();
  selection = null;
  current = null;
  skillRead = null;
  skillDetail = null;
  history = [];
  historyLoaded = true;
  uncertain = null;
  pendingSubmit = false;
  activeView = 'chat';
  liveTrajectory = [];
  liveTurnStartAt = null;
  liveTurnClosed = false;
  trajectorySelectedId = null;
  trajectoryNodeLimit = 50;
  trajectoryRange = null;
  trajectoryViewport = null;
  $('message').value = drafts.get('new-session') ?? '';
  queueDraftScan('new-session', $('message').value);
  $('conversation').replaceChildren();
  render();
  action(createTask);
}

async function createTask() {
  await ensureProviderState();
  if (providerConfigurationBlocksStart()) throw new Error(providerSetupMessage());
  const draftText = $('message').value;
  const key = selection?.id ?? null;
  if (!pendingCreation || pendingCreation.key !== key) pendingCreation = { key, id: crypto.randomUUID() };
  const pinned = pendingModel ?? providerState.data?.resolved_default_model ?? null;
  const axis = validCollaboration(pendingCollaboration) ? pendingCollaboration : 'chat';
  const result = await api.createTask(key, pendingCreation.id, pinned ?? undefined, axis);
  pendingCreation = null;
  if (pendingModel) pendingModel = null;
  // The created session's axis is what the Runtime wrote; the pending choice
  // only stated the request.
  if (validCollaboration(result.session?.collaboration)) pendingCollaboration = result.session.collaboration;
  pendingCreation = null;
  history = [];
  historyLoaded = true;
  uncertain = null;
  resetSyncState();
  currentSource = result.source_id ?? null;
  current = attachExtras(projectSnapshot(result.session), result.session);
  resetScheduleProjection();
  resetMcpForSessionChange();
  resetMemoryForSessionChange();
  resetSkillsForSessionChange();
  lastEventSeq = result.session.last_sequence ?? 0;
  activeView = 'chat';
  liveTrajectory = [];
  liveTurnStartAt = null;
  liveTurnClosed = false;
  trajectorySelectedId = null;
  trajectoryNodeLimit = 50;
  trajectoryRange = null;
  trajectoryViewport = null;
  $('conversation').replaceChildren();
  revealSidebarProject(current.session.repository);
  loadRightbar(current.session.id);
  render();
  void refreshProviders({ quiet: true });
  if (draftText) {
    $('message').value = draftText;
    resizeComposer();
    drafts.delete('new-session');
    saveDrafts();
  }
  await refreshTasks();
  if (current?.session.id !== result.session.id) return;
  if (settings.defaultPermission && settings.defaultPermission !== 'assisted') {
    try {
      await deliver(permissionCommand(current.session.id, settings.defaultPermission));
      await refreshMetadata();
    } catch (error) {
      toast(`默认权限未应用：${error.message}`, { tone: 'warning', holdMs: 4000 });
    }
  }
  $('message').focus();
  setTimeout(refreshContextUsage, 80);
  setTimeout(refreshRunTelemetry, 100);
}

function revealSidebarProject(path) {
  const opened = foldedGroups.delete(path || '(loose)');
  const parentId = workspacePreference(path)?.workspaceId ?? 'default';
  if ((path && foldedGroups.delete('workspace:' + parentId)) || opened) saveSettings();
}

async function createTaskInWorkspace(path) {
  const draftText = drafts.get('new-session') ?? '';
  let folder = chosenWorkspaces.get(workspaceKey(path));
  if (!folder && tasks.some(task => task.primary_workspace === path)) folder = await api.chooseRecentWorkspace(path);
  if (!folder) {
    // Empty projects have no Runtime history to authorize a recent-folder selection after restart.
    folder = await api.chooseFolder();
    if (folder && workspaceKey(folder.path) !== workspaceKey(path)) throw new Error(`请选择原项目文件夹：${path}`);
    if (folder) chosenWorkspaces.set(workspaceKey(path), folder);
  }
  if (!folder) return;
  selection = folder;
  current = null;
  history = [];
  $('message').value = draftText;
  drafts.set('new-session', draftText);
  $('conversation').replaceChildren();
  await createTask();
}

async function openTask(task, { restoring = false, executionKind = null } = {}) {
  if (uploadPending()) throw new Error('附件处理尚未完成，请先处理当前上传');
  if (!sideMode) dismissPage();
  closeFind();
  if (!agentDrilldown) stashDraft();
  clearAgentDrilldown();
  const version = ++opening;
  const priorSession = current;
  pendingReturnScroll = null;
  openingTask = task;
  botNav.syncNavigation();
  activeView = 'chat';
  renderHeader();
  renderContextMeter();
  renderTrajectory();
  renderConversation();
  try {
    const result = await api.openTask({ id: task.id, source_id: task.source_id });
    if (version !== opening) return;
    const embedded = embeddedHistory(result.session);
    history = embedded ?? [];
    historyLoaded = embedded !== null;
    selection = null;
    uncertain = null;
    resetSyncState();
    pendingSubmit = false;
    if (!restoring) revealSidebarProject(task.primary_workspace);
    currentSource = result.source_id ?? task.source_id;
    currentExecutionKind = executionKind;
    if (priorSession && priorSession.session?.id !== result.session.id) suspendRunningState(priorSession);
    const replayed = projectSnapshot(result.session, history, { awaitingHistory: !historyLoaded });
    const suspended = suspendedSessions.get(result.session.id);
    suspendedSessions.delete(result.session.id);
    current = attachExtras(suspended && !replayed.historyPending
      ? mergeRestoredConversation(replayed, suspended) : replayed, result.session);
    current.session = replayed.session;
    current.status = replayed.status;
    current.plan = replayed.plan ?? current.plan;
    current.approvals = replayed.approvals;
    current.clarifications = replayed.clarifications;
    current.definitionTrust = replayed.definitionTrust;
    resetScheduleProjection();
    resetMcpForSessionChange();
    resetMemoryForSessionChange();
    resetSkillsForSessionChange();
    lastEventSeq = result.session.last_sequence ?? 0;
    activeView = 'chat';
    liveTrajectory = [];
    liveTurnStartAt = null;
    liveTurnClosed = false;
    trajectorySelectedId = null;
    trajectoryNodeLimit = 50;
    trajectoryRange = null;
    trajectoryViewport = null;
    const openedKey = draftKey();
    $('message').value = sessionDraft(openedKey, current.session.id) ?? '';
    queueDraftScan(openedKey, $('message').value);
    openingTask = null;
    botNav.syncNavigation();
    $('conversation').replaceChildren();
    loadRightbar(current.session.id);
    render();
    void refreshProviders({ quiet: true });
    if (!historyLoaded) await loadHistory();
    setTimeout(refreshContextUsage, 80);
    setTimeout(refreshRunTelemetry, 100);
    $('conversation-scroll').scrollTop = $('conversation-scroll').scrollHeight;
    closeNarrowSidebar();
  } finally {
    if (version === opening && openingTask) {
      openingTask = null;
      botNav.syncNavigation();
      renderHeader();
      renderContextMeter();
      renderConversation();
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

async function refreshTasks() {
  const request = ++taskIndexRequest;
  const include = (settings.archivedFilter ?? 'default') !== 'default';
  try {
    const index = await api.listTasks(include ? { include_archived: true } : undefined);
    if (request !== taskIndexRequest) return;
    tasks = index.tasks ?? [];
    sourceErrors = index.source_errors ?? [];
  } finally {
    if (request === taskIndexRequest) {
      tasksLoading = false;
      renderSidebar();
    }
  }
  if (sourceErrors.length) {
    const summary = sourceErrorSummary(sourceErrors);
    const banner = $('error-banner');
    banner.replaceChildren(el('div', undefined, summary.summary));
    const details = el('details', 'source-errors');
    details.append(el('summary', undefined, '查看错误详情'));
    for (const item of summary.details) details.append(el('p', undefined, `${item.count} 个来源：${item.message}`));
    banner.append(details);
    banner.hidden = false;
  }
}

async function refreshMetadata() {
  if (!current) return;
  const id = current.session.id;
  const modelBefore = current ? sessionModelState(current.session) : null;
  const snapshot = await api.snapshot(id);
  if (current?.session.id !== id || staleSequence(snapshot.last_sequence)) return;
  startupRecovery = snapshot.startup_recovery ?? null;
  // A command-time confirmation cannot clear a plan or diff the event stream
  // already produced.
  current = attachExtras(applySessionMetadata(current, snapshot, { liveProjection: false }), snapshot);
  reconcileUserShellTabs();
  renderHeader();
  renderConversationPlan();
  renderComposerMeta();
  renderContextMeter();
  renderSidebar();
  const modelAfter = sessionModelState(current.session);
  const modelChanged = !sameModel(modelBefore?.configured, modelAfter.configured)
    || !sameModel(modelBefore?.executing, modelAfter.executing);
  if (modelChanged) refreshContextUsage();
}

async function refreshSnapshot() {
  if (!current) return;
  const id = current.session.id;
  const snapshot = await api.snapshot(id);
  if (current?.session.id !== id) return;
  startupRecovery = snapshot.startup_recovery ?? null;
  // Same rule as a broadcast snapshot: a response that predates live state
  // must not replace it (it is the terminal-time refresh, so a slow answer
  // could otherwise resurrect the running row).
  if (staleSequence(snapshot.last_sequence)) return;
  lastEventSeq = Math.max(lastEventSeq, snapshot.last_sequence ?? 0);
  const prior = current;
  const diffQuery = current.diffQuery;
  const diffError = current.diffError;
  const settledBackgroundTasks = current.settledBackgroundTasks ?? [];
  const priorBackgroundTasks = current.backgroundTasks ?? [];
  const receivedHistory = embeddedHistory(snapshot);
  if (receivedHistory !== null) {
    history = receivedHistory;
    historyLoaded = true;
  }
  const replayed = projectSnapshot(snapshot, history, { awaitingHistory: !historyLoaded });
  current = attachExtras(retainInterruptedThoughts(mergeRestoredConversation(replayed, prior), prior), snapshot);
  // The snapshot is the authority for session metadata, status and the plan;
  // the merge only protects the live transcript from a stale replay.
  current.session = replayed.session;
  current.status = replayed.status;
  current.plan = replayed.plan ?? current.plan;
  current.approvals = replayed.approvals;
  current.clarifications = replayed.clarifications;
  current.settledBackgroundTasks = settledBackgroundTasks;
  const reconciled = reconcileBackgroundJobs({
    active: (snapshot.active_background_tasks ?? []).map(job => activeJobRecord(job, priorBackgroundTasks)),
    prior: priorBackgroundTasks,
    records: snapshot.background_tasks ?? [],
    settled: settledBackgroundTasks,
  });
  current.backgroundTasks = reconciled.backgroundTasks;
  current.settledBackgroundTasks = reconciled.settledBackgroundTasks;
  current.diffQuery = diffQuery;
  if (!snapshot.diff) current.diffError = diffError;
  reconcileUserShellTabs();
  setStateSyncing(false);
  render();
  return receivedHistory !== null;
}

async function loadHistory() {
  if (!current) return;
  const sessionId = current.session.id;
  const fallback = () => {
    if (current?.session?.id !== sessionId || historyLoaded) return;
    // No authoritative history is coming: do not leave the conversation on
    // its loading state forever. The snapshot's own rows remain the only
    // fallback the runtime offered.
    historyLoaded = true;
    const replayed = projectSnapshot(current.session, history, { awaitingHistory: false });
    current = attachExtras(mergeRestoredConversation(replayed, current), current.session);
    render();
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

async function deliver(command, envelope = commandEnvelope(current.session.id, command, current.session.last_sequence ?? 0)) {
  let result = await api.deliver(envelope);
  let confirmedAfterTimeout = false;
  if (!result.ok) {
    if (result.error.message.includes('version conflict')) await refreshMetadata();
    // A read-only query that loses its answer has no effect to be uncertain
    // about. Freezing every command behind it would disable the composer after
    // a mere history refresh, so only mutating commands hold the gate.
    const readOnly = /^(query_|get_|list_)/.test(String(command.type));
    const uncertainOutcome = deliveryUncertainRetryable(result.error.kind);
    if (!readOnly && uncertainOutcome && envelopeHasReceiptScope(envelope)) {
      uncertain = envelope;
      deliveryConfirming = envelope.command_id;
      renderInteractions();
      try {
        result = await confirmUncertainDelivery(envelope, {
          deliver: target => api.deliver(target),
          isUncertain: () => uncertain?.command_id === envelope.command_id,
        });
      } finally {
        if (deliveryConfirming === envelope.command_id) deliveryConfirming = null;
      }
      confirmedAfterTimeout = result.ok;
    }
    if (!result.ok) {
      const stillUnknown = deliveryUncertainRetryable(result.error.kind);
      if (stillUnknown) {
        uncertain = envelope;
      } else if (uncertain?.command_id === envelope.command_id) {
        // A definite refusal (unresolvable, conflict or runtime error) is not
        // a success and not a pending gate. Release the freeze and let the
        // Runtime snapshot show what actually happened.
        uncertain = null;
        if (current?.session?.id === envelope.session_id) {
          void refreshSnapshot().catch(() => {});
        }
      }
      renderInteractions();
      throw new Error(result.error.message);
    }
  }
  if (uncertain?.command_id === envelope.command_id) uncertain = null;
  if (confirmedAfterTimeout && current?.session?.id === envelope.session_id) {
    try { await refreshSnapshot(); } catch { /* the caller still has the confirmed result */ }
  }
  if (command.type === 'submit_message' && command.session_id === current?.session.id) {
    if ($('message').value.trim() === command.content) {
      $('message').value = '';
      clearDraft();
      resizeComposer();
    }
    const sent = new Set((command.attachments ?? []).map(ref => ref.id));
    attachmentDrafts.set(draftKey(), attachments().filter(item => !sent.has(item.attachment?.id)));
    renderAttachments();
  }
  renderInteractions();
  return result;
}

/* ------------------------------------------------------------- attachments */

function renderAttachments() {
  const list = $('attachment-chips');
  const items = attachments();
  list.hidden = !items.length;
  list.replaceChildren();
  for (const item of items) {
    const chip = el('div', 'attachment-chip');
    chip.dataset.attachmentStatus = item.status;
    const status = {
      uploading: '选择 / 上传中…', queued: '正在处理…', unknown: '上传结果未知', failed: '上传失败',
      ready: item.attachment?.kind === 'image' ? '已上传' : '已上传 · 当前不能发送给模型',
    }[item.status];
    // An unknown outcome may still have uploaded successfully. Showing the
    // definite failure wording here would claim a result nobody observed.
    const problem = item.status === 'unknown' ? null : item.error?.message ? attachmentErrorPresentation(item.error.message) : null;
    const name = item.attachment?.name ?? '附件';
    const icon = el('span', 'attachment-icon');
    icon.append(fileIcon(name));
    const body = el('span', 'attachment-body');
    body.append(el('span', 'attachment-name', name), el('small', undefined, problem?.label ?? status));
    const actions = el('span', 'attachment-actions');
    chip.append(icon, body, actions);
    if (item.status === 'unknown' && item.import_id) {
      const discard = el('button', 'attachment-action', '放弃等待');
      discard.type = 'button';
      discard.title = '只放弃本地等待，不会取消 Runtime 上传';
      discard.addEventListener('click', () => action(async () => {
        const id = current.session.id;
        const ownerKey = draftKey();
        const result = await api.discardUpload(id, item.import_id);
        if (!result?.ok) throw new Error('未能放弃本地等待');
        attachmentDrafts.set(ownerKey, uploadDraft(attachmentDrafts.get(ownerKey) ?? [], { remove: item.key }));
        renderAttachments();
      }));
      actions.append(discard);
    }
    if (['unknown', 'failed'].includes(item.status)) {
      const retry = el('button', 'attachment-action', item.status === 'unknown' ? '重试原上传' : '重新选择');
      retry.type = 'button';
      retry.addEventListener('click', () => uploadAttachment(item));
      actions.append(retry);
    }
    if (!['queued', 'unknown', 'uploading'].includes(item.status)) {
      const remove = el('button', 'attachment-remove');
      remove.type = 'button';
      remove.setAttribute('aria-label', '移除附件草稿');
      remove.append(iconNode('close', { size: 12 }));
      remove.addEventListener('click', () => {
        attachmentDrafts.set(draftKey(), uploadDraft(attachments(), { remove: item.attachment?.id ?? item.key }));
        renderAttachments();
      });
      actions.append(remove);
    }
    list.append(chip);
  }
  controls();
}

async function uploadAttachment(previous = null, pasted = null) {
  if (agentDrilldown) { composerError('子 Agent 续聊暂不支持附件'); return; }
  composerError('');
  await action(async () => {
    if (!current) await createTask();
    uploadingKey = previous?.key ?? crypto.randomUUID();
    const key = uploadingKey;
    const sessionId = current.session.id;
    const receiving = { sessionId, key, events: [] };
    attachmentEarly = receiving;
    attachmentDrafts.set(sessionId, uploadDraft(attachmentDrafts.get(sessionId) ?? [], {
      status: 'uploading', key, import_id: previous?.status === 'unknown' ? previous.import_id : undefined,
    }));
    renderAttachments();
    try {
      const result = pasted
        ? await api.pasteAttachment({ sessionId, name: pasted.name, data_base64: pasted.data_base64 })
        : await api.chooseAttachment(sessionId);
      const draft = attachmentDrafts.get(sessionId) ?? [];
      const next = result.status === 'cancelled' ? uploadDraft(draft, { remove: key }) : reconcileUploadReply(draft, { ...result, key }, receiving.events);
      attachmentDrafts.set(sessionId, next);
      renderAttachments();
    } catch (error) {
      attachmentDrafts.set(sessionId, uploadDraft(attachmentDrafts.get(sessionId) ?? [], { status: 'failed', key, error: { message: error.message } }));
      renderAttachments();
    } finally {
      if (attachmentEarly === receiving) attachmentEarly = null;
      uploadingKey = null;
    }
  }, { onError: composerError, clearGlobal: false });
}

function fileBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? '');
      const comma = result.indexOf(',');
      if (comma < 0) { reject(new Error('无法读取粘贴的图片')); return; }
      resolve(result.slice(comma + 1));
    };
    reader.onerror = () => reject(new Error('无法读取粘贴的图片'));
    reader.readAsDataURL(file);
  });
}

/** The paste path accepts image bytes only; Main decodes and re-checks them. */
function installPasteImages() {
  $('message').addEventListener('paste', event => {
    const files = [...(event.clipboardData?.items ?? [])]
      .filter(item => item.kind === 'file' && String(item.type).startsWith('image/'))
      .map(item => item.getAsFile())
      .filter(Boolean);
    if (!files.length) {
      // Windows hands an image clipboard to the renderer as an empty
      // clipboardData. Main is the clipboard authority, so fetch the image
      // bytes there; a text/HTML paste keeps its normal path.
      if ([...(event.clipboardData?.types ?? [])].length) return;
      event.preventDefault();
      if (loading || uncertain || uploadPending()) { composerError('请先处理当前未完成操作'); return; }
      void (async () => {
        try {
          const image = await api.clipboardImage();
          if (image) await uploadAttachment(null, image);
        } catch (error) {
          composerError(`粘贴图片失败：${error.message}`);
        }
      })();
      return;
    }
    event.preventDefault();
    if (loading || uncertain || uploadPending()) { composerError('请先处理当前未完成操作'); return; }
    if (files.length > 16) { composerError('一次最多添加 16 张图片'); return; }
    void (async () => {
      for (const [index, file] of files.entries()) {
        try {
          const data = await fileBase64(file);
          const extension = String(file.type).split('/')[1]?.replace('jpeg', 'jpg') ?? 'png';
          await uploadAttachment(null, { name: file.name || `粘贴图片-${index + 1}.${extension}`, data_base64: data });
        } catch (error) {
          composerError(`粘贴图片失败：${error.message}`);
        }
      }
    })();
  });
}

/** A real file drag from Finder lands here as bytes, exactly like a paste.
 *  The page can read the File it was given; it never learns a filesystem path
 *  and Main re-validates the image before the Runtime sees it. */
function installDropImages() {
  const card = $('composer-card');
  let depth = 0;
  const hasFiles = event => [...(event.dataTransfer?.types ?? [])].includes('Files');
  const clear = () => {
    depth = 0;
    card.classList.remove('drop-target');
    $('drop-hint').setAttribute('aria-hidden', 'true');
  };
  const show = () => {
    card.classList.add('drop-target');
    $('drop-hint').setAttribute('aria-hidden', 'false');
  };
  card.addEventListener('dragenter', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    depth += 1;
    show();
  });
  card.addEventListener('dragover', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
    show();
  });
  card.addEventListener('dragleave', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    depth = Math.max(0, depth - 1);
    if (depth === 0) clear();
  });
  card.addEventListener('drop', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    clear();
    const files = [...(event.dataTransfer?.files ?? [])];
    // A directory arrives with no usable File list (or an empty placeholder);
    // silently doing nothing looks like a broken drop. Name the refusal.
    const entries = [...(event.dataTransfer?.items ?? [])]
      .map(item => { try { return item.webkitGetAsEntry?.() ?? null; } catch { return null; } })
      .filter(Boolean);
    const directories = entries.filter(entry => entry.isDirectory).length;
    if (directories && !files.some(file => String(file.type).startsWith('image/'))) {
      composerError('不支持拖入文件夹；请拖入图片文件');
      return;
    }
    if (!files.length) {
      composerError('仅支持拖入 PNG、JPEG、GIF 或 WebP 图片；普通文件请从工作区文件中引用');
      return;
    }
    if (loading || uncertain || uploadPending()) { composerError('请先处理当前未完成操作'); return; }
    if (files.length > 16) { composerError('一次最多添加 16 张图片'); return; }
    const images = files.filter(file => String(file.type).startsWith('image/'));
    const empties = files.filter(file => !file.type && file.size === 0);
    if (empties.length && !images.length) { composerError('不支持拖入文件夹；请拖入图片文件'); return; }
    if (images.length !== files.length) {
      composerError(images.length
        ? `已添加 ${images.length} 张图片；其他文件请从工作区文件中引用`
        : '仅支持拖入 PNG、JPEG、GIF 或 WebP 图片；普通文件请从工作区文件中引用');
    }
    if (!images.length) return;
    void (async () => {
      for (const [index, file] of images.entries()) {
        try {
          const data = await fileBase64(file);
          const extension = String(file.type).split('/')[1]?.replace('jpeg', 'jpg') ?? 'png';
          await uploadAttachment(null, { name: file.name || `拖入图片-${index + 1}.${extension}`, data_base64: data });
        } catch (error) {
          composerError(`拖入图片失败：${error.message}`);
        }
      }
    })();
  });
  // A drop outside the composer must not navigate the window to the file.
  document.addEventListener('dragover', event => {
    if (hasFiles(event)) event.preventDefault();
  });
  document.addEventListener('drop', event => {
    if (hasFiles(event)) event.preventDefault();
  });
}

/* ---------------------------------------------------------------- message */

function localFileReference(value) {
  const text = String(value ?? '');
  if (!text || /^[a-z][a-z0-9+.-]*:/i.test(text) || text.startsWith('#') || text.startsWith('/')) return null;
  const match = /^([^#]+?)(?:#L(\d+)(?:-L?(\d+))?)?$/.exec(text);
  if (!match) return null;
  let path;
  try { path = decodeURIComponent(match[1]); } catch { path = match[1]; }
  path = path.replace(/^\.\//, '');
  if (!path || !/\.[A-Za-z0-9]{1,8}$/.test(path)) return null;
  return { path, line: Number(match[2]) || null, lineEnd: Number(match[3]) || Number(match[2]) || null };
}

function openLocalReference(reference) {
  if (!reference) return false;
  if (!sessionFileRoot()) {
    toast('当前会话没有工作区，无法打开文件', { tone: 'info', holdMs: 2600 });
    return true;
  }
  openPreviewForPath(reference.path, reference.path.split(/[\\/]/).filter(Boolean).at(-1), { line: reference.line, lineEnd: reference.lineEnd });
  return true;
}

async function openMessageLink(url) {
  if (openLocalReference(localFileReference(url))) return;
  if (settings.linkOpen === 'system') {
    try { await api.openExternal(url); }
    catch (error) { toast(`无法打开链接：${error.message}`, { tone: 'error', holdMs: 4000 }); }
    return;
  }
  const tab = openRightbarTab('browser');
  if (!tab) return;
  await ensureBrowserTab(tab);
  await browserCommand('navigate', { url }, tab);
  renderRightbar();
}

/* ------------------------------------------------------------------- find */

function bodyTextNodes(container) {
  const walk = document.createTreeWalker(container, NodeFilter.SHOW_TEXT);
  const nodes = [];
  let node;
  while ((node = walk.nextNode())) if (!node.parentElement.closest('[data-ui-action],button')) nodes.push(node);
  return nodes;
}

function textRange(container, start, end) {
  const nodes = bodyTextNodes(container);
  let offset = 0;
  let first = null;
  let last = null;
  for (const node of nodes) {
    const length = node.textContent.length;
    if (first === null && start < offset + length) first = { node, offset: start - offset };
    if (end <= offset + length) { last = { node, offset: end - offset }; break; }
    offset += length;
  }
  if (!first || !last) return null;
  const range = document.createRange();
  range.setStart(first.node, first.offset);
  range.setEnd(last.node, last.offset);
  return range;
}

function openFind() {
  if (!current) return;
  $('find-bar').hidden = false;
  $('find-input').focus();
  $('find-input').select();
  updateFind(true);
}
function closeFind() {
  $('find-bar').hidden = true;
  window.CSS?.highlights?.delete('find-matches');
  window.CSS?.highlights?.delete('find-current');
}
function updateFind(scroll = false) {
  const query = $('find-input').value.trim();
  const rows = [...$('conversation').querySelectorAll('.message')].map(row => ({
    row, text: bodyTextNodes(row).map(node => node.textContent).join(''),
  }));
  findMatches = [];
  if (query) {
    const escaped = Array.from(query).map(char => '\\^$.*+?()[]{}|'.includes(char) ? `\\${char}` : char).join('');
    const matcher = new RegExp(escaped, 'giu');
    for (const { row, text } of rows) for (const match of text.matchAll(matcher)) {
      findMatches.push({ row, start: match.index, end: match.index + match[0].length });
    }
  }
  findSelected = Math.max(0, Math.min(findSelected, findMatches.length - 1));
  $('find-count').textContent = `${findMatches.length ? findSelected + 1 : 0} / ${findMatches.length}`;
  $('find-prev').disabled = !findMatches.length;
  $('find-next').disabled = !findMatches.length;
  if (!window.CSS?.highlights || !window.Highlight) return;
  const ranges = [];
  const selected = [];
  for (const [index, match] of findMatches.entries()) {
    const range = textRange(match.row, match.start, match.end);
    if (range) { ranges.push(range); if (index === findSelected) selected.push(range); }
    if (scroll && index === findSelected) match.row.scrollIntoView({ block: 'center' });
  }
  window.CSS.highlights.set('find-matches', new Highlight(...ranges));
  window.CSS.highlights.set('find-current', new Highlight(...selected));
}
function moveFind(direction) {
  if (!findMatches.length) return;
  findSelected = (findSelected + direction + findMatches.length) % findMatches.length;
  updateFind(true);
}

function openHistoryMenu(anchor) {
  if (!current) return;
  const questions = historyQuestions(current.messages);
  openMenu({
    anchor, width: 340, align: 'end',
    items: questions.length
      ? questions.map(question => ({
        label: question.text.replace(/\s+/g, ' ').slice(0, 64), icon: 'message',
        onSelect: () => {
          const row = [...$('conversation').querySelectorAll('.message')].find(node => node.dataset.messageId === question.id);
          row?.scrollIntoView({ block: 'center' });
        },
      }))
      : [{ label: '当前会话还没有提问', disabled: true }],
  });
}

/* ----------------------------------------------------------------- review */
// Manual review is a user action, never an automatic one. This section only
// forwards the person's explicit choice to the runtime, paints the runtime's
// own facts, and opens the durable report. It never decides that a review is
// warranted, never infers a verdict from prose and never substitutes a local
// state for the runtime's.

// The scope facts a bare `/review` picker offers. Read-only and unfetched;
// unknown Git state stays unknown instead of being drawn as "clean".
let reviewFacts = null; // {owner, id, status:'pending'|'confirmed'|'unknown', facts, error, timer}
let reviewDraft = null; // {owner, selection, focus, rev, base, pathsText, error}
let reviewSubmitting = false;
let reviewHistoryQueryId = null;
const reviewReportQueries = new Map(); // query_id -> {owner, reviewId, timer}
const REVIEW_QUERY_TIMEOUT_MS = 20000;

function reviewCardById(id) {
  return (current?.reviews ?? []).find(review => review.id === id) ?? null;
}

// The entry is the ONE review action in the workbench. It is enabled only when
// the runtime can actually accept one; the runtime refuses a running turn on
// its own and that refusal is shown verbatim if this projection is stale.
function reviewEntry() {
  return reviewEntryState({
    session: current?.session ?? null,
    status: current?.status ?? null,
    uncertain,
    submitting: reviewSubmitting,
  });
}

function openReviewDialog({ focus = '' } = {}) {
  if (!current?.session?.id) { composerError('请先选择或新建会话'); return; }
  if (uncertain) { composerError('上一个操作结果未知，请先刷新确认'); return; }
  closeReviewDialog();
  reviewDraft = {
    owner: current.session.id,
    selection: null,
    focus,
    rev: '',
    base: null,
    pathsText: '',
    error: null,
  };
  const dialog = el('dialog', 'modal review-dialog');
  dialog.id = 'review-dialog';
  dialog.setAttribute('aria-labelledby', 'review-title');
  dialog.setAttribute('aria-describedby', 'review-intro');
  const card = el('div', 'modal-card');
  const head = el('header', 'modal-head review-dialog-head');
  const title = el('h2', undefined, '发起审查');
  title.id = 'review-title';
  const intro = el('p', undefined, '以只读方式检查所选范围，生成包含问题和证据的报告。');
  intro.id = 'review-intro';
  const close = iconButton('close', '关闭审查对话框', { size: 16, tooltip: '关闭' });
  head.append(title, close, intro);
  const body = el('div', 'review-dialog-body');
  const footer = el('footer', 'review-dialog-footer');
  card.append(head, body, footer);
  dialog.append(card);
  document.body.append(dialog);
  close.addEventListener('click', closeReviewDialog);
  dialog.addEventListener('cancel', event => {
    event.preventDefault();
    closeReviewDialog();
  });
  dialog.showModal();
  requestReviewFacts();
}

function closeReviewDialog() {
  const dialog = $('review-dialog');
  if (!dialog) return;
  if (reviewFacts?.timer) clearTimeout(reviewFacts.timer);
  reviewFacts = null;
  reviewDraft = null;
  dialog.close();
  dialog.remove();
}

function reviewDraftAlive() {
  return !!reviewDraft && reviewDraft.owner === current?.session?.id;
}

function paintReviewDialog() {
  const dialog = $('review-dialog');
  if (!dialog || !reviewDraft) return;
  const body = dialog.querySelector('.review-dialog-body');
  const footer = dialog.querySelector('.review-dialog-footer');
  const draft = reviewDraft;
  const active = document.activeElement;
  const focusId = dialog.contains(active) ? active?.id : null;
  const activeScope = active?.matches('input[name="review-scope"]') ? active.value : null;
  const scrollTop = body.scrollTop;
  const showFacts = body.querySelector('.review-facts-detail')?.open ?? false;
  body.replaceChildren();
  footer.replaceChildren();

  const facts = reviewFacts;
  if (facts?.status === 'pending') {
    const loadingStatus = el('p', 'review-facts-status', '正在读取仓库状态…');
    loadingStatus.setAttribute('role', 'status');
    body.append(loadingStatus);
  } else if (facts?.status !== 'confirmed' || !facts.facts) {
    const factsError = el('p', 'review-dialog-error', facts?.error ?? '未能读取审查对象状态。');
    factsError.setAttribute('role', 'alert');
    body.append(factsError);
  } else {
    const { workspace, git, branch, upstream, ahead, detail } = facts.facts;
    const summary = el('ul', 'review-facts');
    summary.append(el('li', undefined, workspace ? '工作区可读取' : '工作区不可读取'));
    summary.append(el('li', undefined, git ? `分支 ${branch ?? '（游离 HEAD）'}` : 'Git 不可用'));
    if (upstream) summary.append(el('li', undefined, `上游 ${upstream} · 领先 ${ahead} 个提交`));
    const repository = el('div', 'review-repository');
    repository.append(summary);
    if (detail) {
      const disclosure = el('details', 'review-facts-detail');
      disclosure.open = showFacts;
      disclosure.append(el('summary', undefined, '仓库详情'), el('p', undefined, detail));
      repository.append(disclosure);
    }
    body.append(repository);
  }

  const options = reviewScopeOptions(facts?.facts ?? {});
  const recommended = recommendedScopeOption(options);
  if (!draft.selection) draft.selection = recommended ?? options.find(option => option.enabled)?.id ?? null;
  const selected = options.find(option => option.id === draft.selection && option.enabled);
  // The runtime's default branch scope already identifies a usable base.
  if (selected?.id === 'branch') draft.base ??= selected.scope.base;
  const group = el('div', 'review-options');
  group.setAttribute('role', 'radiogroup');
  group.setAttribute('aria-label', '审查范围');
  let section;
  let rows;
  for (const option of options) {
    if (option.group !== section) {
      section = option.group;
      const column = el('section', 'review-option-group');
      column.append(el('h3', undefined, section));
      rows = el('div', 'review-option-list');
      column.append(rows);
      group.append(column);
    }
    const row = el('label', 'review-option');
    row.dataset.scope = option.id;
    row.dataset.enabled = String(option.enabled);
    row.dataset.selected = String(option.id === draft.selection);
    const radio = el('input');
    radio.type = 'radio';
    radio.name = 'review-scope';
    radio.value = option.id;
    radio.checked = option.id === draft.selection;
    radio.disabled = !option.enabled || reviewSubmitting;
    radio.addEventListener('change', () => {
      if (!option.enabled) return;
      draft.selection = option.id;
      draft.error = null;
      paintReviewDialog();
    });
    const copy = el('span', 'review-option-copy');
    const title = el('span', 'review-option-label');
    const label = el('span', undefined, option.label);
    label.id = `review-scope-label-${option.id}`;
    const desc = el('span', 'review-option-desc',
      facts?.status === 'confirmed' && !option.enabled ? option.reason : option.description);
    desc.id = `review-scope-desc-${option.id}`;
    radio.setAttribute('aria-labelledby', label.id);
    radio.setAttribute('aria-describedby', desc.id);
    title.append(label);
    if (option.recommended) title.append(el('span', 'review-chip', '推荐'));
    copy.append(title, desc);
    row.append(radio, copy);
    rows.append(row);
  }
  body.append(group);

  const error = el('p', 'review-dialog-error', draft.error ?? '');
  error.setAttribute('role', 'alert');
  error.hidden = !draft.error;
  const clearError = () => {
    draft.error = null;
    error.hidden = true;
  };
  if (['commit', 'branch', 'paths'].includes(selected?.id)) {
    const paths = selected.id === 'paths';
    const commit = selected.id === 'commit';
    const key = paths ? 'pathsText' : commit ? 'rev' : 'base';
    const field = el('div', 'review-field');
    const label = el('label', undefined, paths ? '路径（逗号或换行分隔）' : commit ? '提交引用' : '比较基线');
    const input = el(paths ? 'textarea' : 'input', 'review-input');
    if (paths) input.rows = 2;
    else input.type = 'text';
    input.id = paths ? 'review-paths' : commit ? 'review-rev' : 'review-base';
    label.htmlFor = input.id;
    input.placeholder = paths ? '例如 src/lib.rs, products/codeleveler/leveler-app/src' : commit ? '例如 HEAD~1 或完整 SHA' : '例如 origin/main';
    input.value = draft[key];
    const detail = el('p', 'review-field-note', reviewScopeDetail(selected.scope));
    detail.id = 'review-scope-detail';
    input.setAttribute('aria-describedby', detail.id);
    input.addEventListener('input', () => {
      draft[key] = input.value;
      clearError();
    });
    field.append(label, input, detail);
    body.append(field);
  }

  const focusField = el('div', 'review-field');
  const focusLabel = el('label', undefined, '审查重点（可选）');
  const focus = el('textarea', 'review-input');
  focus.id = 'review-focus';
  focus.rows = 2;
  focus.placeholder = '例如，重点检查错误处理和边界条件';
  focus.value = draft.focus;
  focusLabel.setAttribute('for', 'review-focus');
  const counter = el('span', 'review-focus-count');
  counter.id = 'review-focus-count';
  focus.setAttribute('aria-describedby', counter.id);
  const paintCounter = () => {
    const size = reviewFocusBytes(focus.value);
    counter.textContent = `${size} / ${REVIEW_FOCUS_MAX_BYTES} 字节`;
    counter.dataset.over = String(size > REVIEW_FOCUS_MAX_BYTES);
  };
  paintCounter();
  focus.addEventListener('input', () => {
    draft.focus = focus.value;
    clearError();
    paintCounter();
    submit.disabled = submitDisabled();
  });
  focusField.append(focusLabel, focus, counter);
  body.append(focusField);

  const submitDisabled = () => reviewSubmitting
    || !selected
    || facts?.status !== 'confirmed'
    || reviewFocusBytes(draft.focus) > REVIEW_FOCUS_MAX_BYTES
    || !!reviewEntry().reason;
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  cancel.addEventListener('click', closeReviewDialog);
  const submit = el('button', 'button primary', reviewSubmitting ? '正在提交…' : '开始审查');
  submit.type = 'button';
  submit.id = 'review-submit';
  submit.disabled = submitDisabled();
  submit.addEventListener('click', () => { void submitReview(); });
  const actions = el('div', 'modal-actions');
  actions.append(cancel, submit);
  // A review is a new run: it uses the session's COMMITTED model, not the
  // one a live turn happens to still be finishing on.
  const sessionModel = current ? sessionModelState(current.session).configured : null;
  const model = [sessionModel?.provider, modelLabel(sessionModel)].filter(Boolean).join('/') || '当前会话的模型';
  const controls = el('div', 'review-dialog-controls');
  controls.append(el('p', 'review-model-note', `会调用 ${model}`), actions);
  footer.append(error, controls);
  body.scrollTop = scrollTop;
  const restoreFocus = focusId ? document.getElementById(focusId)
    : activeScope ? [...group.querySelectorAll('input')].find(input => input.value === activeScope)
      : null;
  restoreFocus?.focus({ preventScroll: true });
}

function requestReviewFacts() {
  if (!reviewDraft) return;
  const owner = reviewDraft.owner;
  const id = crypto.randomUUID();
  reviewFacts = { owner, id, status: 'pending', facts: null, error: null, timer: null };
  reviewFacts.timer = setTimeout(() => {
    if (reviewFacts?.id !== id) return;
    reviewFacts = { ...reviewFacts, status: 'unknown', timer: null, error: '20 秒内未收到仓库状态；请关闭后重试。' };
    paintReviewDialog();
  }, REVIEW_QUERY_TIMEOUT_MS);
  paintReviewDialog();
  deliver({ type: 'query_review_scopes', session_id: owner, query_id: id })
    .catch(error => {
      if (reviewFacts?.id !== id) return;
      if (reviewFacts.timer) clearTimeout(reviewFacts.timer);
      reviewFacts = { ...reviewFacts, status: 'unknown', timer: null, error: `无法确认仓库状态：${error.message}` };
      paintReviewDialog();
    });
}

async function submitReview() {
  const draft = reviewDraft;
  if (!draft || reviewSubmitting) return;
  if (!reviewDraftAlive()) { draft.error = '会话已切换，请重新发起审查'; paintReviewDialog(); return; }
  let scope;
  try {
    if (!draft.selection) throw new Error('请选择审查对象');
    scope = reviewScopeFromSelection({
      kind: draft.selection, rev: draft.rev, base: draft.base, pathsText: draft.pathsText,
    });
  } catch (error) {
    draft.error = error.message;
    paintReviewDialog();
    return;
  }
  const command = reviewRequest({ sessionId: draft.owner, focus: draft.focus, scope });
  reviewSubmitting = true;
  draft.error = null;
  paintReviewDialog();
  try {
    // Success means the runtime accepted the command. The card is painted only
    // from the runtime's own ReviewStarted event, never from this answer.
    await deliver(command);
    if (reviewDraft === draft) closeReviewDialog();
  } catch (error) {
    draft.error = error.message;
  } finally {
    reviewSubmitting = false;
    paintReviewDialog();
  }
}

function requestCancelReview(reviewId) {
  const owner = current?.session?.id;
  if (!owner) return;
  action(async () => {
    await deliver({ type: 'cancel_review', session_id: owner, review_id: reviewId });
    // The card keeps saying 审查中 until the runtime settles it. Cancellation
    // is a request; the terminal is the runtime's.
    toast('已请求取消审查；状态以 Runtime 的终态为准', { tone: 'info', holdMs: 2600 });
  }, { onError: composerError, clearGlobal: false });
}

function openReviewReport(reviewId) {
  const card = reviewCardById(reviewId);
  const model = card ? reviewCardModel(card.summary) : null;
  // Two reports can be open at once; the tab names the object it is about so
  // they stay distinguishable.
  const tab = openRightbarTab('review', {
    reviewId,
    title: model ? `审查 · ${model.scopeLabel}` : '审查报告',
    focus: card?.summary?.scope ? reviewScopeText(card.summary.scope) : null,
  });
  ensureReviewReport(reviewId);
  return tab;
}

function ensureReviewReport(reviewId) {
  const owner = current?.session?.id;
  const card = reviewCardById(reviewId);
  if (!owner || !card) return;
  if (!reviewStatusView(card.summary?.status).settled) return;
  if (card.report) return;
  if ([...reviewReportQueries.values()].some(item => item.reviewId === reviewId && item.owner === owner)) return;
  const queryId = crypto.randomUUID();
  const entry = { owner, reviewId, timer: null };
  entry.timer = setTimeout(() => {
    if (reviewReportQueries.get(queryId) !== entry) return;
    reviewReportQueries.delete(queryId);
    if (rightbarOpen) renderRightbar();
  }, REVIEW_QUERY_TIMEOUT_MS);
  reviewReportQueries.set(queryId, entry);
  deliver({ type: 'query_review_report', session_id: owner, review_id: reviewId, query_id: queryId })
    .catch(() => {
      if (reviewReportQueries.get(queryId) !== entry) return;
      clearTimeout(entry.timer);
      reviewReportQueries.delete(queryId);
      if (rightbarOpen) renderRightbar();
    });
}

// On open and on replace, read this session's durable review list. The
// conversation replay already places settled reviews; the list is the index
// that also carries a row whose conversation notice never reached this client.
function requestReviews() {
  const owner = current?.session?.id;
  if (!owner) return;
  const queryId = crypto.randomUUID();
  reviewHistoryQueryId = queryId;
  deliver({ type: 'list_reviews', session_id: owner, query_id: queryId })
    .catch(() => {
      if (reviewHistoryQueryId === queryId) reviewHistoryQueryId = null;
      /* the conversation replay and reconnect remain available */
    });
}

function paintReviewEntry() {
  const button = $('review-entry');
  if (!button) return;
  const state = reviewEntry();
  button.disabled = state.enabled ? (loading || !connectionUsable(connectionState)) : true;
  button.dataset.tooltip = state.reason ?? '发起审查';
}

function reviewCardNode(existing, item) {
  const review = item.review;
  const model = reviewCardModel(review.summary, review.live);
  const key = `review:${model.id}`;
  let node = existing.get(key);
  if (!node) {
    node = el('article', 'review-card');
    node.dataset.key = key;
    node.dataset.reviewId = model.id;
    node.append(
      el('header', 'review-card-head'),
      el('div', 'review-card-body'),
      el('footer', 'review-card-actions'),
    );
  }
  node.dataset.status = review.summary?.status ?? 'unknown';
  node.dataset.tone = model.status.tone;
  const signature = JSON.stringify([
    review.summary?.status, review.summary?.conclusion, review.summary?.counts,
    review.summary?.finished_at, review.summary?.failure, review.summary?.stop_detail,
    review.summary?.object_changed, review.summary?.modified_source, review.summary?.report_stale,
    review.summary?.report_source, review.live, model.hasFormalReport,
  ]);
  if (node.dataset.signature === signature) return node;
  node.dataset.signature = signature;

  const head = node.querySelector('.review-card-head');
  head.replaceChildren();
  const state = el('span', `review-state tone-${model.status.tone}`, model.status.label);
  const title = el('span', 'review-card-title', `审查 · ${model.scopeText}`);
  head.append(state, title);
  if (model.model) head.append(el('span', 'review-card-model', model.model));
  if (model.canCancel) {
    const cancel = el('button', 'button secondary small', '取消审查');
    cancel.type = 'button';
    cancel.addEventListener('click', event => {
      event.stopPropagation();
      cancel.disabled = true;
      requestCancelReview(model.id);
    });
    head.append(cancel);
  }

  const body = node.querySelector('.review-card-body');
  body.replaceChildren();
  if (model.focus) body.append(el('p', 'review-card-focus', model.focus));
  const facts = el('div', 'review-card-facts');
  if (model.conclusion) {
    const chip = el('span', `review-chip tone-${model.conclusion.tone}`, model.conclusion.label);
    facts.append(chip);
    if (model.conclusion.tone !== 'ok') facts.append(el('span', 'review-card-note', model.conclusion.note));
  } else if (model.status.settled) {
    facts.append(el('span', 'review-card-note', '审查者没有声明总体结论；这不等于没有问题。'));
  }
  // A running review has no settled counts and no settled usage: the summary's
  // zeros are "not recorded yet", not "nothing found" or "cost nothing". The
  // live line carries the reviewer's real progress; the totals appear only
  // when the durable terminal exists.
  if (model.status.settled) facts.append(el('span', 'review-card-counts', model.countsText));
  body.append(facts);
  if (model.live) {
    const live = [];
    if (model.live.tool) live.push(`最近工具 ${model.live.tool}`);
    if (model.live.elapsedMs) live.push(`已用时 ${Math.round(model.live.elapsedMs / 1000)}s`);
    if (model.live.inputTokens || model.live.outputTokens) live.push(`输入 ${model.live.inputTokens} · 输出 ${model.live.outputTokens}`);
    if (model.live.active === false && !live.length) live.push('等待 Runtime 更新');
    body.append(el('div', 'review-card-live', live.join(' · ')));
  }
  if (model.failure) body.append(el('div', 'review-card-failure', `失败原因：${model.failure}`));
  else if (model.stopDetail) body.append(el('div', 'review-card-failure', `中止原因：${model.stopDetail}`));
  const notices = [];
  if (model.objectChanged) notices.push('审查期间审查对象发生了变化；报告描述的是变化前的对象。');
  if (model.modifiedSource) notices.push('审查者修改了工作区文件，违反了只读约定；请核对这些改动。');
  if (model.reportStale) notices.push('提交的报告没有覆盖最新证据。');
  if (model.status.settled && !model.hasFormalReport) notices.push('审查者没有提交正式报告；卡片只反映执行状态与已记录的问题。');
  if (notices.length) body.append(el('div', 'review-card-notice', notices.join(' ')));
  if (!model.status.settled && model.status.tone !== 'muted') {
    body.append(el('div', 'review-card-note', '审查运行期间不开放结果；终态到达前不会显示“已完成”。'));
  }

  const actions = node.querySelector('.review-card-actions');
  actions.replaceChildren();
  if (model.status.settled) {
    const open = el('button', 'button secondary small', '查看报告');
    open.type = 'button';
    open.addEventListener('click', event => { event.stopPropagation(); openReviewReport(model.id); });
    actions.append(open);
  } else if (model.usageText && model.live && (model.live.inputTokens || model.live.outputTokens)) {
    // Interim spend is a live fact; it is never presented as the settlement's
    // accounting.
    actions.append(el('span', 'review-card-usage', `本刻用量 ${model.live.inputTokens} / ${model.live.outputTokens}`));
  }
  node.addEventListener('click', event => {
    if (event.target.closest('button')) return;
    if (reviewStatusView(review.summary?.status).settled) openReviewReport(model.id);
  }, { once: false });
  return node;
}

function reviewDetailView(tab) {
  const view = el('div', 'review-report');
  const card = reviewCardById(tab.reviewId);
  if (!card) {
    view.append(el('div', 'right-empty', '找不到这次审查的持久化记录。'));
    return view;
  }
  const report = card.report ? reviewReportView(card.report) : null;
  const model = reviewCardModel(card.summary, card.live);
  const header = el('div', 'review-report-head');
  header.append(
    el('span', `review-state tone-${model.status.tone}`, model.status.label),
    el('span', 'review-report-title', `审查 · ${model.scopeText}`),
  );
  if (model.canCancel) {
    const cancel = el('button', 'button secondary small', '取消审查');
    cancel.type = 'button';
    cancel.addEventListener('click', () => { cancel.disabled = true; requestCancelReview(model.id); });
    header.append(cancel);
  }
  view.append(header);
  const meta = el('div', 'provider-facts');
  const fact = (label, value) => {
    const row = el('div', 'provider-fact');
    row.append(el('span', undefined, label), el('span', undefined, value));
    meta.append(row);
  };
  if (model.focus) fact('审查重点', model.focus);
  fact('状态', model.status.label);
  if (model.conclusion) fact('结论', model.conclusion.label);
  // Counts and spend are settlement facts. While the review runs, the live
  // progress below is the only truthful reading.
  if (model.status.settled) {
    fact('问题统计', model.countsText);
    if (model.usageText) fact('用量', model.usageText);
  }
  if (model.model) fact('模型', model.model);
  if (model.createdAt) fact('发起时间', `${model.createdAt}${model.finishedAt ? ` → ${model.finishedAt}` : ''}`);
  fact('审查 ID', model.id);
  view.append(meta);
  if (model.failure) view.append(el('div', 'review-card-failure', `失败原因：${model.failure}`));
  else if (model.stopDetail) view.append(el('div', 'review-card-failure', `中止原因：${model.stopDetail}`));

  if (!model.status.settled) {
    if (model.live) {
      const live = [];
      if (model.live.tool) live.push(`最近工具 ${model.live.tool}`);
      if (model.live.elapsedMs) live.push(`已用时 ${Math.round(model.live.elapsedMs / 1000)}s`);
      if (model.live.inputTokens || model.live.outputTokens) live.push(`输入 ${model.live.inputTokens} · 输出 ${model.live.outputTokens}`);
      if (live.length) view.append(el('div', 'review-report-status', live.join(' · ')));
    }
    view.append(el('div', 'review-report-status', '审查仍在进行；结果以 Runtime 的终态为准。'));
    return view;
  }
  if (!report) {
    view.append(el('div', 'review-report-status', '正在读取持久化报告…'));
    ensureReviewReport(model.id);
    return view;
  }

  const object = el('section', 'review-report-section');
  object.append(el('h3', undefined, '审查对象'));
  const objectFacts = el('div', 'provider-facts');
  const objectFact = (label, value) => {
    const row = el('div', 'provider-fact');
    row.append(el('span', undefined, label), el('span', undefined, value));
    objectFacts.append(row);
  };
  if (report.object.workspace) objectFact('工作区', report.object.workspace);
  if (report.object.head) objectFact('HEAD', report.object.head.slice(0, 12));
  objectFact('工作区状态', report.object.dirty ? '有未提交变更' : '无未提交变更');
  if (report.object.revision) objectFact('固定版本', report.object.revision);
  if (report.object.files.length) objectFact('文件', `${report.object.files.length} 个${report.object.untracked.length ? `（未跟踪 ${report.object.untracked.length}）` : ''}`);
  if (report.object.capturedAt) objectFact('采集时间', report.object.capturedAt);
  object.append(objectFacts);
  view.append(object);

  const verdict = el('section', 'review-report-section');
  verdict.append(el('h3', undefined, '总体结论'));
  if (report.conclusion) {
    verdict.append(el('span', `review-chip tone-${report.conclusion.tone}`, report.conclusion.label));
    verdict.append(el('p', 'settings-note', report.conclusion.note));
  } else {
    verdict.append(el('p', 'settings-note', '审查者没有声明总体结论；这不等于没有问题。'));
  }
  view.append(verdict);

  const coverage = el('section', 'review-report-section');
  coverage.append(el('h3', undefined, '覆盖情况'));
  if (!report.coverage.length) coverage.append(el('p', 'settings-note', '审查者没有声明覆盖情况；未声明的维度不代表已审查。'));
  else {
    const list = el('div', 'review-coverage');
    for (const item of report.coverage) {
      const row = el('div', 'review-coverage-row');
      row.dataset.tone = item.tone;
      row.append(el('span', 'review-coverage-dim', item.dimension), el('span', `review-chip tone-${item.tone}`, item.status));
      if (item.scope) row.append(el('span', 'review-coverage-note', item.scope));
      if (item.evidenceRefs.length) row.append(el('span', 'review-coverage-note', `证据：${item.evidenceRefs.join('、')}`));
      if (item.limitations) row.append(el('span', 'review-coverage-note', item.limitations));
      list.append(row);
    }
    coverage.append(list);
  }
  view.append(coverage);

  if (report.limitations.length) {
    const limitations = el('section', 'review-report-section');
    limitations.append(el('h3', undefined, '限制与未验证内容'));
    for (const item of report.limitations) {
      limitations.append(el('div', 'review-limitation', `[${item.source}/${item.kind}] ${item.detail}`));
    }
    view.append(limitations);
  }

  const findings = el('section', 'review-report-section');
  findings.append(el('h3', undefined, `正式问题（${report.formal.length}）`));
  if (!report.formal.length) {
    const hasOther = report.decided.length || report.observations.length || report.suggestions.length;
    findings.append(el('p', 'settings-note',
      hasOther ? '没有正式问题；观察、建议与候选见下方。' : '审查者没有记录正式问题。这不代表项目已被证明正确或安全。'));
  }
  for (const finding of report.formal) findings.append(reviewFindingNode(finding));
  view.append(findings);

  if (report.observations.length) {
    const notes = el('section', 'review-report-section');
    notes.append(el('h3', undefined, `观察与风险（${report.observations.length}）`));
    for (const finding of report.observations) notes.append(reviewFindingNode(finding));
    view.append(notes);
  }
  if (report.suggestions.length) {
    const notes = el('section', 'review-report-section');
    notes.append(el('h3', undefined, `可选建议（${report.suggestions.length}）`));
    for (const finding of report.suggestions) notes.append(reviewFindingNode(finding));
    view.append(notes);
  }

  if (report.decided.length) {
    const decided = el('section', 'review-report-section');
    decided.append(el('h3', undefined, `候选与已处置（${report.decided.length}）`));
    for (const finding of report.decided) decided.append(reviewFindingNode(finding));
    view.append(decided);
  }

  const narrative = el('section', 'review-report-section');
  narrative.append(el('h3', undefined, '审查报告正文'));
  if (report.reportText.trim()) {
    const markdown = el('div', 'markdown review-report-markdown');
    renderMarkdown(markdown, report.reportText, { onLink: openMessageLink });
    narrative.append(markdown);
  } else if (report.finalMessage.trim()) {
    narrative.append(el('p', 'settings-note', '审查者没有提交正式报告正文；以下是它的最后一条消息，仅作为说明。'));
    narrative.append(el('pre', 'review-final-message', report.finalMessage));
  } else narrative.append(el('p', 'settings-note', '审查者没有提交报告正文。'));
  view.append(narrative);
  return view;
}

function reviewFindingNode(finding) {
  const node = el('article', 'review-finding');
  node.dataset.severity = finding.severity?.tone === 'danger' ? 'high' : finding.severity?.tone === 'warn' ? 'medium' : 'low';
  const head = el('div', 'review-finding-head');
  head.append(el('span', 'review-finding-title', finding.title));
  if (finding.severity) head.append(el('span', `review-chip tone-${finding.severity.tone}`, finding.severity.label));
  if (finding.dimension) head.append(el('span', 'review-chip tone-muted', finding.dimension));
  if (finding.confidence) head.append(el('span', 'review-chip tone-muted', finding.confidence));
  if (finding.disposition && finding.disposition !== 'adopted') head.append(el('span', 'review-chip tone-muted', finding.dispositionLabel));
  node.append(head);
  if (finding.file) {
    const location = el('button', 'review-finding-location');
    location.type = 'button';
    const suffix = finding.line ? `:${finding.line}` : '';
    location.textContent = `${finding.file}${suffix}`;
    location.dataset.tooltip = '在文件预览中打开';
    location.addEventListener('click', () => openPreviewForPath(finding.file, null, { line: finding.line ?? null }));
    node.append(location);
  } else if (finding.symbol) {
    node.append(el('div', 'review-finding-location', finding.symbol));
  }
  const detail = (label, value) => {
    if (!value) return;
    const row = el('div', 'review-finding-row');
    row.append(el('span', 'review-finding-label', label), el('span', undefined, value));
    node.append(row);
  };
  detail('问题', finding.summary !== finding.title ? finding.summary : '');
  detail('触发条件 / 证据', finding.evidence);
  detail('影响', finding.impact);
  detail('修复建议', finding.recommendation);
  detail('处置理由', finding.dispositionReason);
  detail('重复于', finding.duplicateOf);
  if (finding.reproduced) node.append(el('div', 'review-finding-reproduced', '审查者声明已复现'));
  return node;
}

/* ---------------------------------------------------------------- rightbar */

const RIGHT_KEY = 'codeleveler.rightbar.v1';
let rightbarOpen = false;
let rightbarExpanded = false;
let rightbarWidth = null;
let rightbarSessionKey = null;
let rightbarTabs = {};
let rightbarPanes = [{ id: 'pane1', tabs: [], activeId: null }];
let rightbarActivePane = 'pane1';
let rightbarSeq = 1;
let rightbarVisitOrder = [];
const sideQuestionQuotes = new Map();
function sideQuestionOwnerNow() {
  return sideQuestionOwner(current?.session?.id, currentSource);
}
function sideQuestionSameOwner(left, right) {
  return !!left && !!right && left.sessionId === right.sessionId && left.source === right.source;
}
function sideQuestionReport(error) {
  const message = error?.message ?? (typeof error === 'string' ? error : '');
  if (message) toast(message, { tone: 'error', holdMs: 4200 });
}
function sideQuestionPersist(chatTab) {
  if (!chatTab || typeof chatTab.id !== 'string') return;
  const tab = rightbarTabs[chatTab.id];
  if (tab?.kind === 'side-question') {
    if (typeof chatTab.sideId === 'string' && chatTab.sideId) tab.sideId = chatTab.sideId;
    if (typeof chatTab.title === 'string' && chatTab.title) tab.title = chatTab.title;
  }
  if (typeof chatTab.quote === 'string' && chatTab.quote) sideQuestionQuotes.set(chatTab.id, chatTab.quote);
  else sideQuestionQuotes.delete(chatTab.id);
  persistRightbar();
  renderRightbar();
}
function sideQuestionChatTabFor(tab) {
  const quote = sideQuestionQuotes.get(tab.id)
    ?? (typeof tab.quote === 'string' ? tab.quote : tab.quote?.text ?? '');
  return sideQuestionChatTab(tab, quote);
}
function sideQuestionView(tab) {
  if (!sideChats) return el('div', 'side-question-empty');
  return sideChats.view(sideQuestionChatTabFor(tab));
}
function releaseSideQuestionTab(tab) {
  if (!tab || tab.kind !== 'side-question') return;
  sideQuestionQuotes.delete(tab.id);
  if (sideChats) void sideChats.close(sideQuestionChatTabFor(tab));
}
function releaseSideChatOnOwnerChange() {
  const owner = sideQuestionOwnerNow();
  const pageOpen = !$('entry-page').hidden;
  for (const tab of Object.values(rightbarTabs)) {
    if (tab.kind !== 'side-question') continue;
    if (!owner || pageOpen || !sideQuestionMatches(tab, owner)) releaseSideQuestionTab(tab);
  }
}
function sideQuestionTitle(owner) {
  const used = new Set(Object.values(rightbarTabs)
    .filter(tab => tab.kind === 'side-question' && sideQuestionMatches(tab, owner))
    .map(tab => tab.title));
  let index = 1;
  while (used.has(`旁问 ${index}`)) index += 1;
  return `旁问 ${index}`;
}
function sideQuestionCreateTab(owner, { title, quote = '', sideId, ownerSource, replaceTab = null } = {}) {
  if (sideMode || !owner) return null;
  const source = typeof ownerSource === 'string' ? ownerSource : owner.source;
  const nextTitle = typeof title === 'string' && title ? title : sideQuestionTitle(owner);
  const active = activePane();
  const activeTab = active?.activeId ? rightbarTabs[active.activeId] : null;
  const replace = replaceTab ?? activeTab;
  const reuse = replace && rightbarTabs[replace.id] === replace && isBlankTab(replace)
    ? replace : null;
  let tab;
  if (reuse) {
    tab = reuse;
    Object.assign(tab, {
      kind: 'side-question',
      title: nextTitle,
      ownerSessionId: owner.sessionId,
      ownerSource: source,
      parentId: owner.sessionId,
      sourceId: source,
    });
    if (typeof sideId === 'string' && sideId) tab.sideId = sideId;
    else delete tab.sideId;
  } else {
    tab = newTabRecord('side-question', {
      title: nextTitle,
      ownerSessionId: owner.sessionId,
      ownerSource: source,
      parentId: owner.sessionId,
      sourceId: source,
    });
    if (typeof sideId === 'string' && sideId) tab.sideId = sideId;
  }
  if (typeof quote === 'string' && quote) sideQuestionQuotes.set(tab.id, quote);
  let pane = rightbarPanes.find(candidate => candidate.tabs.includes(tab.id)) ?? null;
  if (pane) {
    rightbarFloats = rightbarFloats.filter(float => float.tabId !== tab.id);
  } else {
    const floating = rightbarFloats.find(float => float.tabId === tab.id);
    if (floating) rightbarFloats = rightbarFloats.filter(item => item !== floating);
    pane = ensureDockPane();
    rightbarTabs[tab.id] = tab;
    pane.tabs.push(tab.id);
  }
  pane.activeId = tab.id;
  rightbarActivePane = pane.id;
  noteTabVisit(tab.id);
  rightbarOpen = true;
  rightbarExpanded = false;
  persistRightbar();
  renderRightbar();
  return tab;
}
async function openSideQuestionTab(message = null, { replaceTab = null } = {}) {
  if (sideMode) return null;
  const owner = sideQuestionOwnerNow();
  if (!owner) { toast('请先打开一个会话', { tone: 'warning' }); return null; }
  const quote = message ? sideQuestionQuote(message) : null;
  return sideQuestionCreateTab(owner, { quote: quote?.text ?? '', replaceTab });
}
function sideQuestionOpenHistory(entry, pane = null) {
  if (sideMode) return null;
  const owner = sideQuestionOwnerNow();
  const item = sideQuestionHistoryEntry(entry, owner);
  if (!owner || !item) return null;
  const existing = sideQuestionFindTab(Object.values(rightbarTabs), item, owner);
  if (existing) {
    const located = rightbarPanes.find(candidate => candidate.tabs.includes(existing.id));
    const target = (pane && rightbarPanes.includes(pane) ? pane : null) ?? located ?? ensureDockPane();
    if (located && located !== target) {
      located.tabs = located.tabs.filter(id => id !== existing.id);
      if (located.activeId === existing.id) located.activeId = located.tabs[0] ?? null;
      rightbarPanes = rightbarPanes.filter(candidate => candidate.tabs.length);
    }
    if (!target.tabs.includes(existing.id)) target.tabs.push(existing.id);
    rightbarFloats = rightbarFloats.filter(float => float.tabId !== existing.id);
    target.activeId = existing.id;
    rightbarActivePane = target.id;
    noteTabVisit(existing.id);
    rightbarOpen = true;
    persistRightbar();
    renderRightbar();
    const node = document.querySelector(`#right-panes .pane-tab[data-tab-id="${existing.id}"]`);
    node?.focus?.();
    return existing;
  }
  return sideQuestionCreateTab(owner, {
    title: entry.title || '旁问',
    sideId: entry.sideId,
    ownerSource: entry.sourceId || owner.source,
  });
}
function openBlankTab(pane = null) {
  const target = pane ?? ensureDockPane();
  const tab = newTabRecord('new-tab');
  rightbarTabs[tab.id] = tab;
  target.tabs.push(tab.id);
  target.activeId = tab.id;
  rightbarActivePane = target.id;
  noteTabVisit(tab.id);
  rightbarOpen = true;
  rightbarExpanded = false;
  persistRightbar();
  renderRightbar();
  return tab;
}
async function openSideQuestionMenu(anchor, pane = null) {
  if (sideMode) return;
  const owner = sideQuestionOwnerNow();
  if (!owner) { toast('请先打开一个会话', { tone: 'warning' }); return; }
  const currentSideId = pane?.activeId ? rightbarTabs[pane.activeId]?.sideId : null;
  let entries = [];
  try {
    const history = await sideChats.list();
    if (!sideQuestionSameOwner(owner, sideQuestionOwnerNow())) return;
    entries = sideQuestionHistory(history, owner);
  } catch (error) {
    sideQuestionReport(error);
    return;
  }
  const items = [
    {
      label: '打开工作区',
      icon: 'compass',
      onSelect: () => {
        if (!sideQuestionSameOwner(owner, sideQuestionOwnerNow())) return;
        const target = (pane && rightbarPanes.includes(pane) ? pane : null) ?? ensureDockPane();
        const existing = rightbarPanes.flatMap(item => item.tabs)
          .map(id => rightbarTabs[id])
          .find(tab => tab && (tab.kind === 'start' || tab.kind === 'new-tab'));
        if (!existing) { openBlankTab(target); return; }
        const host = rightbarPanes.find(item => item.tabs.includes(existing.id)) ?? target;
        host.activeId = existing.id;
        rightbarActivePane = host.id;
        noteTabVisit(existing.id);
        rightbarOpen = true;
        persistRightbar();
        renderRightbar();
      },
    },
    {
      label: '新建旁问',
      icon: 'plus',
      onSelect: () => {
        if (!sideQuestionSameOwner(owner, sideQuestionOwnerNow())) return;
        const target = pane ?? activePane();
        const tab = sideQuestionCreateTab(owner, {});
        if (tab && pane && target && !target.tabs.includes(tab.id)) {
          const current = activePane();
          if (current && current !== target) {
            current.tabs = current.tabs.filter(id => id !== tab.id);
            if (current.activeId === tab.id) current.activeId = current.tabs.at(-1) ?? null;
          }
          target.tabs.push(tab.id);
          target.activeId = tab.id;
          rightbarActivePane = target.id;
          persistRightbar();
          renderRightbar();
        }
      },
    },
    ...(entries.length ? [{ divider: true }, { heading: '旁问历史' }] : []),
    ...entries.map(entry => ({
      label: entry.title || '旁问',
      icon: 'chat',
      checked: entry.sideId === currentSideId,
      onSelect: () => {
        if (!sideQuestionSameOwner(owner, sideQuestionOwnerNow())) return;
        sideQuestionOpenHistory(entry, pane);
      },
    })),
  ];
  openMenu({ anchor, width: 220, items });
}
function sideQuestionParent() {
  const identity = current?.session?.identity;
  const botId = identity?.kind === 'bot' && typeof identity.id === 'string' && identity.id.trim()
    ? identity.id
    : current?.session?.id ? botNav.sessionOwner(current.session.id)?.id ?? null : null;
  return {
    parentId: current?.session?.id ?? '',
    sourceId: currentSource ?? '',
    botId,
    messages: current?.messages ?? [],
    status: current?.status,
    model: current ? sessionModelState(current.session).configured : null,
    workspace: current?.session.repository ?? null,
    mode: current?.session.mode,
    models: current?.session.available_models ?? [],
    managed: !!current?.session.execution_workspace,
  };
}
const sendToParent = async (tab, text) => {
  if (!tab || !sideQuestionMatches(tab, sideQuestionOwnerNow())) {
    throw new Error('旁问不属于当前主会话，已拒绝发送到目标会话');
  }
  const owner = sideQuestionOwnerNow();
  if (!owner) {
    throw new Error('旁问不属于当前主会话，已拒绝发送到目标会话');
  }
  if (!current || current.session.id !== owner.sessionId || (currentSource ?? '') !== owner.source) {
    throw new Error('旁问不属于当前主会话，已拒绝发送到目标会话');
  }
  const content = String(text ?? '').trim();
  if (!content) throw new Error('请输入要发送到主会话的内容');
  let scan;
  try {
    scan = await api.scanSecrets(content);
  } catch (error) {
    throw new Error(`凭据扫描失败，内容未发送：${error?.message ?? '未知错误'}`);
  }
  const ownerAfter = sideQuestionOwnerNow();
  if (!ownerAfter || !sideQuestionMatches(tab, ownerAfter)
    || !current || current.session.id !== owner.sessionId || (currentSource ?? '') !== owner.source) {
    throw new Error('主会话已切换，拒绝跨会话发送');
  }
  if ((scan?.findings ?? []).length) {
    throw new Error('内容包含疑似凭据，已拒绝发送到主会话；请移除凭据后重试');
  }
  if (!connectionUsable(connectionState)) {
    throw new Error('Runtime 连接不可用，内容未发送；请重试连接');
  }
  const running = ['running', 'waiting_user'].includes(current.status);
  const command = sideQuestionParentAction(tab, ownerAfter, content, running);
  if (!command) throw new Error('旁问不属于当前主会话，已拒绝发送到目标会话');
  let result;
  try {
    result = await api.deliver(commandEnvelope(ownerAfter.sessionId, command, current.session.last_sequence ?? 0));
  } catch (error) {
    throw new Error(`发送到主会话失败：${error?.message ?? '未知错误'}`);
  }
  if (!result?.ok) throw new Error(`发送到主会话失败：${result?.error?.message ?? 'Runtime 未接受'}`);
  toast(running ? '已插话到主会话当前回合' : '已发送到主会话', { tone: 'success', holdMs: 2200 });
};
const sideChats = sideMode ? null : createSideChats({
  api,
  parent: () => sideQuestionParent(),
  persist: sideQuestionPersist,
  sendToParent: sendToParent,
  report: sideQuestionReport,
});
let browserData = { tabs: [], selectedId: null };
let browserError = null;
let paneShare = 0.5;
let rightbarFloats = [];
let summaryOpen = false;
let summaryMode = 'none';
let summaryTemporary = false;
let summaryPreferenceBeforeTemporary = null;
let summaryClockTimer = null;
const summaryCollapsed = new Set();
const summaryShownAll = new Set();
const summaryAggregateOpen = new Set();
let renderedRightWidth = 0;
let agentDrilldown = null;
let childTranscriptCache = null;
const agentDrilldownDrafts = new Map();
// Child follow-ups are scoped by parent session + child id: drafts, history
// deltas, pending acceptance and running state never cross children or the
// parent composer.
const childHistoryBuffers = new Map();
const childFollowupStates = new Map();
const childPendingSubmissions = new Map();

function drilldownDraftKey(sessionId, childId) {
  return `agent:${sessionId}:${childId}`;
}

function childHistorySignature(entry) {
  return JSON.stringify([entry?.role ?? 'assistant', entry?.text ?? '', entry?.tool_name ?? null, !!entry?.is_error]);
}

function mergeChildHistoryEntries(existing, incoming) {
  const list = [...(existing ?? [])];
  const clean = (incoming ?? []).filter(entry => entry && typeof entry === 'object');
  if (!clean.length) return list;
  // Live deltas and a history answer can overlap; a repeated delta must not
  // duplicate rows already at the tail of the child transcript.
  let overlap = 0;
  for (let size = Math.min(list.length, clean.length); size > 0; size -= 1) {
    if (list.slice(-size).every((entry, index) => childHistorySignature(entry) === childHistorySignature(clean[index]))) {
      overlap = size;
      break;
    }
  }
  for (const entry of clean.slice(overlap)) list.push({ ...entry, ordinal: list.length });
  return list;
}

function bufferChildHistory(key, entries) {
  const current = childHistoryBuffers.get(key) ?? [];
  childHistoryBuffers.set(key, mergeChildHistoryEntries(current, entries));
}

function activeTranscriptState() {
  if (!agentDrilldown || !current || agentDrilldown.parentSessionId !== current.session.id) return current;
  if (childTranscriptCache
    && childTranscriptCache.history === agentDrilldown.history
    && childTranscriptCache.childId === agentDrilldown.childId
    && childTranscriptCache.sessionId === current.session.id
    && childTranscriptCache.loaded === agentDrilldown.historyLoaded) return childTranscriptCache.state;
  const state = childConversationState(agentDrilldown, current);
  childTranscriptCache = {
    history: agentDrilldown.history,
    childId: agentDrilldown.childId,
    sessionId: current.session.id,
    loaded: agentDrilldown.historyLoaded,
    state,
  };
  return state;
}

function childFollowupRunning(sessionId, childId) {
  const key = drilldownDraftKey(sessionId, childId);
  if (childFollowupStates.get(key)?.running) return true;
  if (!agentDrilldown || agentDrilldown.parentSessionId !== sessionId || agentDrilldown.childId !== childId) return false;
  const child = drilldownChild();
  return !!child && !childIsSettled(child);
}

function markChildFollowupRunning(sessionId, childId, running) {
  const key = drilldownDraftKey(sessionId, childId);
  if (running) childFollowupStates.set(key, { running: true });
  else childFollowupStates.delete(key);
}

function noteChildPendingSubmission(sessionId, childId, content) {
  const key = drilldownDraftKey(sessionId, childId);
  const pending = childPendingSubmissions.get(key) ?? new Map();
  pending.set(content, (pending.get(content) ?? 0) + 1);
  childPendingSubmissions.set(key, pending);
}

function dropChildPendingSubmission(sessionId, childId, content) {
  const key = drilldownDraftKey(sessionId, childId);
  const pending = childPendingSubmissions.get(key);
  if (!pending) return;
  const count = pending.get(content) ?? 0;
  if (count <= 1) pending.delete(content); else pending.set(content, count - 1);
  if (!pending.size) childPendingSubmissions.delete(key);
}

function clearAcceptedChildDraft(sessionId, childId, acceptedText) {
  const key = drilldownDraftKey(sessionId, childId);
  const text = String(acceptedText ?? '').trim();
  const stored = agentDrilldownDrafts.get(key);
  if (text && (stored ?? '').trim() === text) agentDrilldownDrafts.delete(key);
  if (agentDrilldown && agentDrilldown.parentSessionId === sessionId && agentDrilldown.childId === childId) {
    if (text && $('message').value.trim() === text) {
      $('message').value = '';
      resizeComposer();
      controls();
    }
  }
}

function summaryKey() {
  return `${currentSource || ''}:${current?.session?.id ?? ''}`;
}

function summaryConfirmedChanges() {
  const ids = (current?.tools ?? []).filter(tool => confirmedDiffOf(tool)).map(tool => tool.id);
  return ids.length ? confirmedChangeFiles(ids, current.tools) : [];
}

function summarySources() {
  if (!current) return [];
  const label = current.session.repository ? workspaceDisplayName(current.session.repository)
    : current.session.execution_workspace ? '会话工作目录' : '无项目';
  return currentSource ? [{ id: currentSource, label }] : [{ id: 'local', label }];
}

function stopSummaryClock() {
  if (summaryClockTimer) { clearInterval(summaryClockTimer); summaryClockTimer = null; }
}

function summaryAvailableWidth() {
  // Match layout(): narrow sidebars overlay the main column, so only the
  // wide sidebar consumes real space. Use the committed right width instead
  // of an animating CSS box so resize and drag stay deterministic.
  const sidebarWidth = innerWidth < 1024 ? 0 : (wideSidebarCollapsed ? 0 : 280);
  const rightWidth = rightbarOpen ? (rightbarExpanded || document.body.classList.contains('rightbar-overlay') ? innerWidth : renderedRightWidth) : 0;
  return Math.max(0, innerWidth - sidebarWidth - rightWidth);
}

function nextSummaryMode() {
  return summaryPresentation({
    summaryOpen,
    availableWidth: summaryAvailableWidth(),
    previousMode: summaryMode,
    temporaryOpen: summaryTemporary,
    sideMode,
  });
}

function applySummaryMode(mode) {
  summaryMode = mode;
  if (mode === 'dock') {
    summaryTemporary = false;
    summaryPreferenceBeforeTemporary = null;
  } else if (mode === 'none' && summaryTemporary) {
    summaryTemporary = false;
    summaryPreferenceBeforeTemporary = null;
  }
  const panel = $('summary-panel');
  if (!panel) return;
  const visible = mode !== 'none';
  panel.hidden = !visible;
  panel.classList.toggle('summary-dock', mode === 'dock');
  panel.classList.toggle('summary-float', mode === 'float');
  document.body.classList.toggle('summary-open', visible);
  document.body.classList.toggle('summary-dock', mode === 'dock');
  document.body.classList.toggle('summary-float', mode === 'float');
  updateSummaryButtons();
}

function currentSummaryIndicator() {
  if (!current) return { state: null, label: '打开会话摘要' };
  const cleared = clearedJobsFor(current.session?.id);
  return summaryIndicator({
    session: { ...current.session, status: current.status ?? current.session?.status },
    children: current.children ?? [],
    backgroundTasks: current.backgroundTasks ?? [],
    settledBackgroundTasks: (current.settledBackgroundTasks ?? []).filter(job => !cleared.has(job.task_id)),
    userShells: current.session?.user_shells ?? [],
  });
}

function updateSummaryButtons() {
  const button = $('header-summary-toggle');
  if (!button) return;
  let dot = button.querySelector('.summary-state-dot');
  if (!dot) {
    dot = el('span', 'summary-state-dot');
    button.prepend(dot);
  }
  const indicator = currentSummaryIndicator();
  dot.dataset.state = indicator.state ?? '';
  dot.hidden = !indicator.state;
  const visible = summaryMode !== 'none';
  button.setAttribute('aria-pressed', String(visible));
  button.dataset.tooltip = visible ? '收起会话摘要' : indicator.label;
  button.setAttribute('aria-label', visible ? '收起会话摘要' : indicator.label);
}

function closeTemporarySummary() {
  if (!summaryTemporary) return;
  const restore = summaryPreferenceBeforeTemporary;
  summaryPreferenceBeforeTemporary = null;
  summaryTemporary = false;
  summaryOpen = restore === true;
  renderSummary();
  layout();
}

function afterSummaryNavigation() {
  if (summaryMode === 'float') closeTemporarySummary();
}

function renderSummary() {
  const panel = $('summary-panel');
  if (!panel) return;
  const mode = nextSummaryMode();
  summaryMode = mode;
  applySummaryMode(mode);
  const visible = mode !== 'none';
  if (!visible) { stopSummaryClock(); panel.replaceChildren(); return; }
  const focused = panel.contains(document.activeElement)
    ? document.activeElement.closest?.('[data-summary-focus]')?.dataset.summaryFocus : null;
  panel.replaceChildren();
  const head = el('div', 'summary-head');
  head.append(el('strong', 'summary-title', '会话摘要'));
  const close = iconButton('close', '关闭会话摘要', { size: 15, className: 'icon-button', tooltip: '关闭会话摘要' });
  close.addEventListener('click', () => {
    if (summaryMode === 'float') closeTemporarySummary();
    else setSummaryOpen(false, { focusToggle: true });
  });
  head.append(close);
  panel.append(head);
  let sections = [];
  const drilldownSummary = !!(agentDrilldown && current && agentDrilldown.parentSessionId === current.session.id);
  if (drilldownSummary) {
    const child = drilldownChild();
    if (child) {
      const name = child.nickname || child.title || child.id;
      const settled = childIsSettled(child);
      const status = settled ? (child.ok === false ? '失败' : '已完成') : child.state === 'interrupted' ? '已中断' : (child.phase || '运行中');
      const tone = settled ? (child.ok === false ? 'error' : 'done') : child.state === 'interrupted' ? 'warning' : 'running';
      const items = [{
        id: child.id, label: name, title: name,
        detail: child.purpose || child.phase || '', status, tone,
        kind: 'child-info',
      }];
      if (child.summary) {
        items.push({ id: `${child.id}:summary`, label: '结果摘要', title: child.summary, detail: child.summary, tone });
      }
      sections = [{ id: 'agent', title: '子 Agent', items, preview: items, total: items.length }];
    }
  } else if (current) {
    const cleared = clearedJobsFor(current.session?.id);
    sections = buildSummary({
      session: current.session,
      plan: current.plan,
      diff: current.diff,
      diffError: current.diffError,
      confirmedChanges: summaryConfirmedChanges(),
      children: current.children ?? [],
      backgroundTasks: current.backgroundTasks ?? [],
      settledBackgroundTasks: (current.settledBackgroundTasks ?? []).filter(job => !cleared.has(job.task_id)),
      completionReport: current.session.completion_report ?? null,
      userShells: current.session.user_shells ?? [],
      sources: summarySources(),
      now: Date.now(),
    });
  }
  if (!sections.length) {
    panel.append(el('p', 'summary-empty', '当前会话暂无可展示的摘要信息。'));
  }
  const keyBase = summaryKey();
  const openTarget = item => {
    if (item.kind === 'child') openAgentDrilldown(item.raw ?? item);
    else if (item.kind === 'background') openRightbarTab('background', { taskId: item.id });
    else if (item.kind === 'workspace') openRightbarTab('changes');
    else if (item.kind === 'session') {
      const ids = (current?.tools ?? []).filter(tool => confirmedDiffOf(tool)).map(tool => tool.id);
      openRightbarTab('changes', { source: 'confirmed', toolIds: ids, title: '本次修改' });
    } else if (item.kind === 'plan') openRightbarTab('plan');
    afterSummaryNavigation();
  };
  const clickableKinds = new Set(['child', 'background', 'workspace', 'session', 'plan', 'aggregate']);
  const summaryRow = (item, section, key, nested = false) => {
    const clickable = clickableKinds.has(item.kind);
    const row = el(clickable ? 'button' : 'div', nested ? 'summary-item summary-item-nested' : 'summary-item');
    if (clickable) row.type = 'button';
    row.dataset.tone = item.tone || '';
    row.dataset.summaryFocus = `item:${section.id}:${item.id}`;
    const label = el('span', 'summary-item-label', item.label);
    label.title = item.title || item.label;
    row.append(label);
    if (item.detail) {
      const detail = el('span', 'summary-item-detail', item.detail);
      detail.title = item.title || item.detail;
      row.append(detail);
    }
    if (item.status && item.kind !== 'aggregate') row.append(el('span', 'summary-item-status', item.status));
    if (item.kind === 'aggregate') {
      const aggregateKey = `${key}:${item.id}`;
      const open = summaryAggregateOpen.has(aggregateKey);
      row.setAttribute('aria-expanded', String(open));
      row.addEventListener('click', () => {
        if (open) summaryAggregateOpen.delete(aggregateKey); else summaryAggregateOpen.add(aggregateKey);
        renderSummary();
      });
    } else if (clickable) {
      row.addEventListener('click', () => openTarget(item));
    } else {
      row.dataset.clickable = 'false';
    }
    return row;
  };
  for (const section of sections) {
    const key = `${keyBase}:${section.id}`;
    const collapsed = summaryCollapsed.has(key);
    const sectionNode = el('section', 'summary-section');
    sectionNode.dataset.section = section.id;
    const sectionHead = el('div', 'summary-section-head');
    const toggle = el('button', 'summary-section-toggle');
    toggle.type = 'button';
    toggle.dataset.summaryFocus = `toggle:${section.id}`;
    toggle.setAttribute('aria-expanded', String(!collapsed));
    toggle.setAttribute('aria-label', `${collapsed ? '展开' : '收起'}${section.title}`);
    toggle.append(iconNode(collapsed ? 'chevronRight' : 'chevronDown', { size: 12 }));
    toggle.addEventListener('click', () => {
      if (collapsed) summaryCollapsed.delete(key); else summaryCollapsed.add(key);
      renderSummary();
    });
    sectionHead.append(toggle);
    if (section.action) {
      const link = el('button', 'summary-section-link', section.title);
      link.type = 'button';
      link.dataset.summaryFocus = `link:${section.id}`;
      link.title = section.action === 'background' ? '在右侧打开后台任务' : '在右侧打开协作分工总览';
      link.addEventListener('click', () => {
        if (section.action === 'background') openRightbarTab('background');
        else openRightbarTab('subagent');
        afterSummaryNavigation();
      });
      sectionHead.append(link);
    } else {
      sectionHead.append(el('span', 'summary-section-title', section.title));
    }
    if (!(drilldownSummary && section.id === 'agent')) {
      sectionHead.append(el('span', 'summary-count', String(section.total)));
    }
    sectionNode.append(sectionHead);
    if (!collapsed) {
      const all = summaryShownAll.has(key);
      const items = all ? section.items : section.preview;
      const list = el('div', 'summary-items');
      for (const item of items) {
        list.append(summaryRow(item, section, key));
        if (item.kind === 'aggregate' && summaryAggregateOpen.has(`${key}:${item.id}`)) {
          for (const child of item.children ?? []) list.append(summaryRow(child, section, key, true));
        }
      }
      sectionNode.append(list);
      if (section.total > section.preview.length) {
        const more = el('button', 'summary-more', all ? '收起' : `查看全部（${section.total}）`);
        more.type = 'button';
        more.dataset.summaryFocus = `more:${section.id}`;
        more.addEventListener('click', () => {
          if (summaryShownAll.has(key)) summaryShownAll.delete(key); else summaryShownAll.add(key);
          renderSummary();
        });
        sectionNode.append(more);
      }
    }
    panel.append(sectionNode);
  }
  if (focused) panel.querySelector(`[data-summary-focus="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });
  const active = (current?.backgroundTasks ?? []).length > 0
    || (current?.children ?? []).some(child => !childIsSettled(child));
  if (active) {
    if (!summaryClockTimer) summaryClockTimer = setInterval(() => { if (summaryMode !== 'none') renderSummary(); else stopSummaryClock(); }, 1000);
  } else stopSummaryClock();
}

function setSummaryOpen(open = !summaryOpen, { focusToggle = false } = {}) {
  summaryOpen = !!open;
  summaryTemporary = false;
  summaryPreferenceBeforeTemporary = null;
  renderSummary();
  layout();
  if (focusToggle) $('header-summary-toggle')?.focus({ preventScroll: true });
}

function toggleSummary() {
  if (summaryMode === 'float') { closeTemporarySummary(); return; }
  if (summaryMode === 'dock') { setSummaryOpen(false, { focusToggle: true }); return; }
  if (summaryAvailableWidth() < SUMMARY_CHAT_MIN + SUMMARY_DOCK_WIDTH) {
    summaryPreferenceBeforeTemporary = summaryOpen;
    summaryTemporary = true;
    summaryOpen = true;
    renderSummary();
    layout();
    return;
  }
  summaryOpen = true;
  summaryTemporary = false;
  summaryPreferenceBeforeTemporary = null;
  renderSummary();
  layout();
}

function stashDrilldownDraft() {
  if (!agentDrilldown) return;
  agentDrilldownDrafts.set(
    drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId),
    $('message').value,
  );
}

function restoreDrilldownDraft() {
  if (!agentDrilldown) return;
  $('message').value = agentDrilldownDrafts.get(
    drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId),
  ) ?? '';
  resizeComposer();
  renderAttachments();
  controls();
}

function requestChildHistory() {
  const state = agentDrilldown;
  if (!state || !current?.session) return;
  childHistoryBuffers.delete(drilldownDraftKey(current.session.id, state.childId));
  state.historyQueryId = crypto.randomUUID();
  state.historyError = null;
  deliver({
    type: 'query_child_history',
    session_id: current.session.id,
    child_id: state.childId,
    query_id: state.historyQueryId,
  }).catch(error => {
    if (agentDrilldown === state) {
      state.historyError = error.message;
      state.historyLoaded = true;
      renderConversation();
      controls();
    }
  });
}

function openAgentDrilldown(childOrId) {
  if (!current?.session) return;
  const id = typeof childOrId === 'string' ? childOrId : childOrId?.id;
  if (!id) return;
  if (agentDrilldown && agentDrilldown.parentSessionId === current.session.id) {
    if (agentDrilldown.childId === id) return;
    stashDrilldownDraft();
    childHistoryBuffers.delete(drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId));
    agentDrilldown = {
      ...agentDrilldown,
      childId: id,
      history: [],
      historyLoaded: false,
      historyReadOnly: false,
      historyReason: '',
      historyError: null,
      historyQueryId: null,
    };
    restoreDrilldownDraft();
    requestChildHistory();
    render();
    return;
  }
  stashDraft();
  agentDrilldown = {
    parentSessionId: current.session.id,
    parentSource: currentSource,
    parentTitle: current.session.title || current.session.goal || '会话',
    childId: id,
    scroll: $('conversation-scroll')?.scrollTop ?? 0,
    parentView: activeView,
    history: [],
    historyLoaded: false,
    historyReadOnly: false,
    historyReason: '',
    historyError: null,
    historyQueryId: null,
  };
  if (activeView !== 'chat') activeView = 'chat';
  restoreDrilldownDraft();
  closePopover();
  requestChildHistory();
  render();
}

function closeAgentDrilldown() {
  if (!agentDrilldown) return;
  stashDrilldownDraft();
  const saved = agentDrilldown;
  childHistoryBuffers.delete(drilldownDraftKey(saved.parentSessionId, saved.childId));
  agentDrilldown = null;
  if (activeView !== 'chat') activeView = 'chat';
  if (current?.session) $('message').value = sessionDraft(draftKey(), current.session.id) ?? '';
  render();
  renderAttachments();
  resizeComposer();
  const scroller = $('conversation-scroll');
  if (scroller) scroller.scrollTop = saved.scroll ?? 0;
  $('message')?.focus({ preventScroll: true });
}

function clearAgentDrilldown() {
  if (agentDrilldown) childHistoryBuffers.delete(drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId));
  agentDrilldown = null;
  $('message').disabled = false;
  $('message').placeholder = '描述任务，/ 调用指令';
  renderAttachments();
}

function drilldownChild() {
  if (!agentDrilldown || !current) return null;
  return (current.children ?? []).find(child => child.id === agentDrilldown.childId) ?? null;
}

function loadRightbar(sessionKey) {
  if (sideMode) return;
  for (const tab of Object.values(rightbarTabs)) releaseSideQuestionTab(tab);
  rightbarSessionKey = sessionKey;
  let saved = {};
  try { saved = JSON.parse(localStorage.getItem(RIGHT_KEY) || '{}'); } catch { saved = {}; }
  const layout = saved?.bySession?.[sessionKey];
  const savedOrder = [];
  if (layout && Array.isArray(layout.panes)) {
    rightbarPanes = layout.panes.map(pane => ({ id: pane.id, tabs: [...(pane.tabs ?? [])], activeId: pane.activeId ?? null }));
    rightbarTabs = { ...(layout.tabs ?? {}) };
    rightbarActivePane = layout.activePane && rightbarPanes.some(pane => pane.id === layout.activePane) ? layout.activePane : (rightbarPanes[0]?.id ?? 'pane1');
    rightbarSeq = Number(layout.seq) || 1;
    rightbarExpanded = !!layout.expanded;
    paneShare = Number(layout.paneShare) >= .2 && Number(layout.paneShare) <= .8 ? Number(layout.paneShare) : .5;
    rightbarFloats = Array.isArray(layout.floats) ? layout.floats.filter(f => rightbarTabs[f.tabId]) : [];
    if (Array.isArray(layout.visitOrder)) savedOrder.push(...layout.visitOrder.filter(id => typeof id === 'string'));
  } else {
    const tab = newTabRecord('start');
    rightbarPanes = [{ id: 'pane1', tabs: [tab.id], activeId: tab.id }];
    rightbarTabs = { [tab.id]: tab };
    rightbarActivePane = 'pane1';
    rightbarExpanded = false;
    rightbarFloats = [];
    savedOrder.push(tab.id);
  }
  const singleton = new Set(['files', 'changes', 'plan', 'subagent', 'bot-tasks', 'background']);
  const sideOwner = sideQuestionOwnerNow();
  // A layout saved before a surface was removed must not resurrect it.
  for (const [id, tab] of Object.entries(rightbarTabs)) {
    if (!TAB_TITLES[tab.kind]) delete rightbarTabs[id];
    if (tab.kind === 'side-question' && (!sideOwner || !sideQuestionMatches(tab, sideOwner))) delete rightbarTabs[id];
    // A composer terminal that never bound an execution id may or may not
    // have been admitted before the app closed. It is never re-delivered from
    // a restored layout: without an id there is no process to attach to.
    if (tab.kind === 'terminal' && tab.mode === 'user-shell' && !tab.executionId) delete rightbarTabs[id];
  }
  rightbarFloats = rightbarFloats.filter(float => rightbarTabs[float.tabId]);
  const seen = new Set();
  for (const pane of rightbarPanes) {
    pane.tabs = pane.tabs.filter(id => {
      const tab = rightbarTabs[id];
      if (!tab) return false;
      if (singleton.has(tab.kind)) {
        if (seen.has(tab.kind)) { delete rightbarTabs[id]; return false; }
        seen.add(tab.kind);
      }
      return true;
    });
  }
  for (const pane of rightbarPanes) if (!pane.activeId || !pane.tabs.includes(pane.activeId)) pane.activeId = pane.tabs[0] ?? null;
  rightbarPanes = rightbarPanes.filter(pane => pane.tabs.length);
  // A session whose last tab was closed persists an empty layout. Revisiting
  // it while the dock is open must collapse instead of showing a blank dock.
  if (!rightbarPanes.length) {
    rightbarOpen = false;
    rightbarExpanded = false;
  }
  if (rightbarPanes.length && !rightbarPanes.some(pane => pane.id === rightbarActivePane)) {
    rightbarActivePane = rightbarPanes[0].id;
  }
  // A saved layout must not carry records whose view no longer exists: the
  // tab strip, floats and the persistence file are the only owners.
  const referenced = new Set(rightbarPanes.flatMap(pane => pane.tabs));
  for (const id of Object.keys(rightbarTabs)) {
    if (!referenced.has(id) && !rightbarFloats.some(float => float.tabId === id)) delete rightbarTabs[id];
  }
  normalizePanes();
  // Visit order is independent from tab positions and survives reload.
  const ordered = [];
  const addVisit = id => { if (id && rightbarTabs[id] && !ordered.includes(id)) ordered.push(id); };
  const activePaneId = rightbarPanes.some(pane => pane.id === rightbarActivePane) ? rightbarActivePane : rightbarPanes[0]?.id;
  addVisit(rightbarPanes.find(pane => pane.id === activePaneId)?.activeId);
  for (const id of savedOrder) addVisit(id);
  for (const pane of rightbarPanes) {
    addVisit(pane.activeId);
    for (const id of pane.tabs) addVisit(id);
  }
  rightbarVisitOrder = ordered;
}

function persistRightbar() {
  if (!rightbarSessionKey) return;
  let saved = {};
  try { saved = JSON.parse(localStorage.getItem(RIGHT_KEY) || '{}'); } catch { saved = {}; }
  saved.bySession ??= {};
  const tabs = Object.fromEntries(Object.entries(rightbarTabs).map(([id, tab]) => [
    id, tab?.kind === 'side-question' ? sideQuestionPersistableTab(tab) : tab,
  ]));
  saved.bySession[rightbarSessionKey] = {
    panes: rightbarPanes, tabs, activePane: rightbarActivePane,
    seq: rightbarSeq, expanded: rightbarExpanded, paneShare, floats: rightbarFloats,
    visitOrder: rightbarVisitOrder,
  };
  try { localStorage.setItem(RIGHT_KEY, JSON.stringify(saved)); } catch { /* optional */ }
}

function tabIcon(tab) {
  if (tab.kind === 'preview' && tab.path) return fileIcon(tab.path);
  const glyph = iconNode(TAB_ICON[tab.kind] ?? 'file', { size: tab.kind === 'browser' ? 14 : 16, className: 'tab-icon' });
  return glyph;
}

function changesTabTitle() {
  return '工作区变更';
}

const TAB_TITLES = {
  start: '开始', 'new-tab': '新标签页', files: '文件', terminal: '终端', browser: '浏览器', changes: '变更', 'bot-tasks': '任务',
  preview: '预览', plan: '计划', subagent: '协作分工', background: '后台任务', review: '审查', 'tool-output': '完整输出',
  'side-question': '旁问',
};

function tabTitle(kind, extra = {}) {
  return extra.title ?? TAB_TITLES[kind] ?? kind;
}

function newTabRecord(kind, extra = {}) {
  const id = `tab${rightbarSeq++}`;
  return { id, kind, title: tabTitle(kind, extra), ...extra };
}

function ensureRightbarSession() {
  const key = current?.session.id ?? 'new-session';
  if (key !== rightbarSessionKey) loadRightbar(key);
}
function activePane() { return rightbarPanes.find(pane => pane.id === rightbarActivePane) ?? rightbarPanes[0]; }
function isBlankTab(tab) { return tab?.kind === 'start' || tab?.kind === 'new-tab'; }
function noteTabVisit(tabId) {
  if (!tabId || !rightbarTabs[tabId]) return;
  rightbarVisitOrder = [tabId, ...rightbarVisitOrder.filter(id => id !== tabId)];
}
function ensureDockPane() {
  if (!rightbarPanes.length) {
    rightbarPanes = [{ id: 'pane1', tabs: [], activeId: null }];
    rightbarActivePane = 'pane1';
  } else if (!rightbarPanes.some(pane => pane.id === rightbarActivePane)) {
    rightbarActivePane = rightbarPanes[0].id;
  }
  return activePane();
}
function nextVisitedTab(pane, closingId) {
  return rightbarVisitOrder.find(id => id !== closingId && pane.tabs.includes(id) && rightbarTabs[id])
    ?? pane.tabs.find(id => id !== closingId)
    ?? null;
}

// One dock pane is always pane1, and every pane id is unique. Closing the
// left pane can leave pane2 alone, and a later split must not mint a second
// pane2. A layout persisted by an older build may also carry duplicate ids.
function normalizePanes() {
  if (!rightbarPanes.length) return;
  const active = rightbarPanes.find(pane => pane.id === rightbarActivePane) ?? rightbarPanes[0];
  const seen = new Set();
  rightbarPanes.forEach((pane, index) => {
    let id = pane.id;
    if (!id || seen.has(id)) {
      let suffix = index + 1;
      while (seen.has(`pane${suffix}`)) suffix += 1;
      id = `pane${suffix}`;
      pane.id = id;
    }
    seen.add(id);
  });
  if (rightbarPanes.length === 1 && rightbarPanes[0].id !== 'pane1') rightbarPanes[0].id = 'pane1';
  rightbarActivePane = active.id;
}

function openRightbarTab(kind, extra = {}) {
  ensureRightbarSession();
  if (kind === 'bot-tasks') {
    const floating = rightbarFloats.find(item => rightbarTabs[item.tabId]?.kind === kind);
    if (floating) dockFloat(floating);
  }
  const confirmed = kind === 'changes' && extra.source === 'confirmed';
  if (kind === 'changes' && !confirmed && !hasWorkspace()) { toast('当前会话没有工作区', { tone: 'warning' }); return null; }
  const pane = ensureDockPane();
  const reusable = kind === 'preview'
    ? Object.values(rightbarTabs).find(tab => tab.kind === 'preview' && tab.path === extra.path)
    : kind === 'tool-output'
      ? Object.values(rightbarTabs).find(tab => tab.kind === 'tool-output' && tab.callId === extra.callId)
      : kind === 'review'
        ? Object.values(rightbarTabs).find(tab => tab.kind === 'review' && tab.reviewId === extra.reviewId)
        : ['files', 'changes', 'plan', 'subagent', 'bot-tasks', 'background'].includes(kind)
          ? Object.values(rightbarTabs).find(tab => tab.kind === kind) : null;
  const tab = reusable ?? newTabRecord(kind, extra);
  if (kind === 'bot-tasks') Object.assign(tab, extra);
  if (kind === 'background') {
    tab.filter = extra.filter ?? tab.filter ?? 'all';
    tab.taskId = extra.taskId ?? null;
  }
  if (kind === 'changes') {
    tab.workerSessionId = extra.workerSessionId ?? null;
    tab.workerFile = extra.workerFile ?? null;
    const previous = { source: tab.source ?? 'workspace', toolIds: JSON.stringify(tab.toolIds ?? []) };
    if (confirmed) {
      tab.source = 'confirmed';
      tab.toolIds = [...new Set(extra.toolIds ?? [])];
      tab.title = extra.title ?? '本次修改';
      if (previous.source !== 'confirmed' || previous.toolIds !== JSON.stringify(tab.toolIds)) tab.selected = null;
    } else {
      tab.source = 'workspace';
      tab.toolIds = null;
      tab.title = changesTabTitle();
    }
    if (extra.selected !== undefined && extra.selected !== null) tab.selected = extra.selected;
  }
  const activeId = pane.activeId;
  const activeTab = activeId ? rightbarTabs[activeId] : null;
  const reuseBlank = kind !== 'start' && !reusable && isBlankTab(activeTab);
  const consumeActiveBlank = kind !== 'start' && isBlankTab(activeTab);
  const removeActiveBlank = () => {
    const blankIndex = pane.tabs.indexOf(activeId);
    if (blankIndex < 0) return;
    pane.tabs.splice(blankIndex, 1);
    delete rightbarTabs[activeId];
    rightbarVisitOrder = rightbarVisitOrder.filter(id => id !== activeId);
    if (pane.activeId === activeId) pane.activeId = nextVisitedTab(pane, activeId);
  };
  if (reusable) {
    const owner = rightbarPanes.find(item => item.tabs.includes(reusable.id));
    if (consumeActiveBlank && activeId !== reusable.id) removeActiveBlank();
    if (owner) {
      owner.activeId = reusable.id;
      rightbarActivePane = owner.id;
    } else {
      const floating = rightbarFloats.find(item => item.tabId === reusable.id);
      if (floating) rightbarFloats = rightbarFloats.filter(item => item !== floating);
      pane.tabs.push(reusable.id);
      pane.activeId = reusable.id;
      rightbarActivePane = pane.id;
    }
    rightbarPanes = rightbarPanes.filter(item => item.tabs.length);
    if (!rightbarPanes.some(item => item.id === rightbarActivePane)) rightbarActivePane = rightbarPanes[0]?.id ?? 'pane1';
  } else {
    rightbarTabs[tab.id] = tab;
    if (reuseBlank) {
      pane.tabs.splice(pane.tabs.indexOf(activeId), 1, tab.id);
      delete rightbarTabs[activeId];
      rightbarVisitOrder = rightbarVisitOrder.filter(id => id !== activeId);
    } else {
      pane.tabs.push(tab.id);
    }
    pane.activeId = tab.id;
    rightbarActivePane = pane.id;
  }
  noteTabVisit(tab.id);
  rightbarOpen = true;
  rightbarExpanded = false;
  persistRightbar();
  renderRightbar();
  layout();
  if (kind === 'changes' && tab.source !== 'confirmed' && !tab.workerSessionId) requestDiff();
  return tab;
}

function openRightbar(kind = null) {
  ensureRightbarSession();
  if (kind) { openRightbarTab(kind); return; }
  if (!rightbarPanes.some(pane => pane.tabs.length)) {
    const pane = ensureDockPane();
    const tab = newTabRecord('start');
    rightbarTabs[tab.id] = tab;
    pane.tabs = [tab.id];
    pane.activeId = tab.id;
    rightbarActivePane = pane.id;
    noteTabVisit(tab.id);
  }
  rightbarOpen = true;
  if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
  persistRightbar();
  renderRightbar();
  layout();
}
function closeRightbar() {
  rightbarOpen = false;
  rightbarExpanded = false;
  persistRightbar();
  renderRightbar();
  layout();
  scheduleBrowserSurface();
}
// Every tab is closable. Closing the last tab of the last pane collapses the
// dock; closing the last tab of one split pane removes only that pane.
function canCloseTab(pane, tabId) {
  const tab = rightbarTabs[tabId];
  return !!(tab && pane?.tabs.includes(tabId));
}

async function closeTab(pane, tabId, keyboard = false) {
  const index = pane.tabs.indexOf(tabId);
  if (index < 0 || !canCloseTab(pane, tabId)) return;
  const closing = rightbarTabs[tabId];
  if (closing?.kind === 'terminal') {
    try { await terminals.close(closing, rightbarSessionKey); }
    catch (error) { toast(error.message, { tone: 'warning' }); return; }
    if (rightbarTabs[tabId] !== closing) return;
  }
  // A terminal close is asynchronous; another close (or a rapid repeat of
  // this one) may already have removed the tab or its pane while it waited.
  const current = pane.tabs.indexOf(tabId);
  if (current < 0 || rightbarTabs[tabId] !== closing) return;
  closeNativeBrowserTab(closing);
  releaseSideQuestionTab(closing);
  pane.tabs.splice(current, 1);
  delete rightbarTabs[tabId];
  rightbarVisitOrder = rightbarVisitOrder.filter(id => id !== tabId);
  // The loaded pages are per-tab memory; closing the tab releases them. An
  // in-flight answer for the closed tab is ignored by the tab-id check.
  toolOutputViews.delete(tabId);
  if (pane.activeId === tabId) pane.activeId = nextVisitedTab(pane, tabId);
  if (!pane.tabs.length) {
    if (rightbarPanes.length > 1) {
      rightbarPanes = rightbarPanes.filter(item => item !== pane);
      if (!rightbarPanes.some(item => item.id === rightbarActivePane)) rightbarActivePane = rightbarPanes[0].id;
    } else {
      pane.activeId = null;
      rightbarOpen = false;
      rightbarExpanded = false;
    }
  }
  normalizePanes();
  persistRightbar();
  renderRightbar();
  if (keyboard && closing.kind === 'plan' && !$('conversation-plan').hidden) {
    $('conversation-plan').focus({ preventScroll: true });
  }
  // A dock tab can disappear while its native browser binding is already null.
  // Recompute the surface so a stale WebContentsView never sits above the page.
  scheduleBrowserSurface();
}
function splitRightbar() {
  ensureRightbarSession();
  if (rightbarPanes.length > 1) {
    const [first, second] = rightbarPanes;
    for (const tabId of second.tabs) if (!first.tabs.includes(tabId)) first.tabs.push(tabId);
    rightbarPanes = [first];
    rightbarActivePane = first.id;
  } else {
    normalizePanes();
    const pane = rightbarPanes[0];
    const moving = pane.activeId;
    const second = { id: 'pane2', tabs: [], activeId: null };
    if (moving && pane.tabs.length > 1) {
      pane.tabs = pane.tabs.filter(id => id !== moving);
      second.tabs.push(moving);
      second.activeId = moving;
      pane.activeId = nextVisitedTab(pane, moving);
      if (pane.activeId) noteTabVisit(pane.activeId);
    } else {
      const tab = newTabRecord('start');
      rightbarTabs[tab.id] = tab;
      second.tabs.push(tab.id);
      second.activeId = tab.id;
      noteTabVisit(tab.id);
    }
    rightbarPanes.push(second);
    rightbarActivePane = second.id;
  }
  persistRightbar();
  renderRightbar();
}
function toggleRightbarFullscreen() {
  rightbarExpanded = !rightbarExpanded;
  persistRightbar();
  renderRightbar();
}

function renderRightbar() {
  if (sideMode) return;
  ensureRightbarSession();
  const bar = $('rightbar');
  const plan = displayedConversationPlan();
  const planWasVisible = !$('conversation-plan').hidden;
  const dockChanged = !bar.hidden !== rightbarOpen;
  const viewportChanged = planWasVisible !== Boolean(plan) || (dockChanged && (planWasVisible || plan));
  const scroller = $('conversation-scroll');
  // The card clearance and dock width can expand the scroll range after the
  // browser has clamped it. Keep a reader who was at the bottom pinned there.
  const keepBottom = viewportChanged && scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2;
  renderConversationPlan(plan);
  const overlay = document.body.classList.contains('rightbar-overlay');
  document.body.classList.toggle('rightbar-open', rightbarOpen);
  document.body.classList.toggle('rightbar-expanded', rightbarOpen && rightbarExpanded);
  bar.hidden = !rightbarOpen;
  $('right-resize').hidden = !rightbarOpen || overlay || rightbarExpanded;
  renderSummary();
  if (keepBottom) scroller.scrollTop = scroller.scrollHeight;
  updateRightbarButtons();
  const container = $('right-panes');
  if (!rightbarOpen) {
    if (!rightbarPanes.some(pane => pane.tabs.length)) container.replaceChildren();
    renderFloats(); scheduleBrowserSurface(); return;
  }
  container.replaceChildren();
  for (const pane of rightbarPanes) {
    const paneNode = el('section', 'right-pane');
    paneNode.dataset.pane = pane.id;
    if (rightbarPanes.length > 1 && pane === rightbarPanes[0]) {
      paneNode.style.flex = `0 0 calc(${(paneShare * 100).toFixed(2)}% - 4px)`;
    }
    paneNode.addEventListener('pointerdown', () => {
      if (rightbarActivePane !== pane.id) { rightbarActivePane = pane.id; persistRightbar(); }
      void selectBrowserTab(rightbarTabs[pane.activeId]);
    });
    const head = el('div', 'pane-head');
    const strip = el('div', 'tab-strip');
    strip.setAttribute('role', 'tablist');
    const items = el('div', 'tab-items');
    for (const tabId of pane.tabs) {
      const tab = rightbarTabs[tabId];
      if (!tab) continue;
      const button = el('div', 'pane-tab');
      button.setAttribute('role', 'tab');
      button.setAttribute('aria-selected', String(pane.activeId === tabId && rightbarActivePane === pane.id));
      button.tabIndex = 0;
      button.draggable = true;
      button.dataset.tabId = tabId;
      const closable = canCloseTab(pane, tabId);
      button.append(tabIcon(tab), el('span', 'tab-title', tab.title));
      if (closable) {
        const close = el('button', 'tab-close');
        close.type = 'button';
        close.setAttribute('aria-label', `关闭 ${tab.title}`);
        close.append(iconNode('close', { size: 14 }));
        close.addEventListener('click', event => { event.stopPropagation(); closeTab(pane, tabId, event.detail === 0); });
        button.append(close);
      }
      button.addEventListener('click', () => {
        pane.activeId = tabId;
        rightbarActivePane = pane.id;
        noteTabVisit(tabId);
        persistRightbar();
        renderRightbar();
        void selectBrowserTab(rightbarTabs[tabId]);
      });
      button.addEventListener('keydown', event => {
        if (event.target !== button) return;
        if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); button.click(); return; }
        if (event.key === 'Delete' || event.key === 'Backspace') { event.preventDefault(); closeTab(pane, tabId, true); return; }
        if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
        event.preventDefault();
        const tabs = [...items.querySelectorAll('.pane-tab')];
        const index = tabs.indexOf(button);
        const next = event.key === 'Home' ? tabs[0]
          : event.key === 'End' ? tabs.at(-1)
            : tabs[(index + (event.key === 'ArrowRight' ? 1 : -1) + tabs.length) % tabs.length];
        next?.focus();
      });
      button.addEventListener('contextmenu', event => {
        event.preventDefault();
        const otherClosable = pane.tabs.some(id => id !== tabId && canCloseTab(pane, id));
        openMenu({
          anchor: button,
          items: [
            { label: '关闭', icon: 'close', disabled: !canCloseTab(pane, tabId), onSelect: () => closeTab(pane, tabId) },
            { label: '关闭其他', icon: 'close', disabled: !otherClosable, onSelect: () => { for (const id of [...pane.tabs]) if (id !== tabId) closeTab(pane, id); } },
            { divider: true },
            { label: '向右分栏', icon: 'columns', disabled: rightbarPanes.length > 1, onSelect: splitRightbar },
            { label: '浮动窗口', icon: 'external', onSelect: () => floatTab(pane, tabId) },
          ],
        });
      });
      button.addEventListener('dragstart', event => {
        event.dataTransfer.setData('text/plain', tabId);
        event.dataTransfer.effectAllowed = 'move';
        button.classList.add('dragging');
      });
      button.addEventListener('dragend', () => button.classList.remove('dragging'));
      items.append(button);
    }
    items.addEventListener('dragover', event => { event.preventDefault(); event.dataTransfer.dropEffect = 'move'; });
    items.addEventListener('drop', event => {
      event.preventDefault();
      // The tab-strip drop is consumed here. Re-rendering detaches the event
      // target, so the document-level drop handler would otherwise see a
      // detached node and float the tab instead of moving it.
      event.stopPropagation();
      const movedId = event.dataTransfer.getData('text/plain');
      const source = rightbarPanes.find(item => item.tabs.includes(movedId));
      if (!source || !rightbarTabs[movedId]) return;
      source.tabs = source.tabs.filter(id => id !== movedId);
      if (source.activeId === movedId) source.activeId = source.tabs[0] ?? null;
      const target = event.target.closest('.pane-tab');
      let index = target ? pane.tabs.indexOf(target.dataset.tabId) : pane.tabs.length;
      if (index < 0) index = pane.tabs.length;
      pane.tabs.splice(index, 0, movedId);
      pane.activeId = movedId;
      rightbarActivePane = pane.id;
      noteTabVisit(movedId);
      rightbarPanes = rightbarPanes.filter(item => item.tabs.length);
      if (!rightbarPanes.length) rightbarPanes = [pane];
      normalizePanes();
      persistRightbar();
      renderRightbar();
    });
    strip.append(items);
    const add = el('button', 'add-tab');
    add.type = 'button';
    add.setAttribute('aria-label', '新标签页');
    add.dataset.tooltip = '新标签页';
    add.append(iconNode('plus', { size: 14 }));
    add.addEventListener('click', () => { openBlankTab(pane); });
    // The chevron keeps side-chat and workspace entries next to direct blank-tab creation.
    const addMenu = el('button', 'add-tab-menu');
    addMenu.type = 'button';
    addMenu.setAttribute('aria-label', '更多标签页选项');
    addMenu.dataset.tooltip = '更多标签页选项';
    addMenu.append(iconNode('chevronDown', { size: 12 }));
    addMenu.addEventListener('click', () => { void openSideQuestionMenu(addMenu, pane); });
    strip.append(add, addMenu);
    strip.append(el('div', 'tab-strip-fill'));
    const chrome = el('div', 'pane-chrome');
    if (pane === rightbarPanes.at(-1)) {
    if (rightbarPanes.length === 1) {
      const split = el('button', 'icon-button split-button');
      split.type = 'button';
      split.setAttribute('aria-label', '分栏');
      const wide = bar.getBoundingClientRect().width >= 560;
      split.disabled = !wide;
      split.dataset.tooltip = wide ? '分栏' : '栏宽不足，拖宽侧边栏后再分栏';
      split.append(iconNode('columns', { size: 16 }));
      split.addEventListener('click', splitRightbar);
      chrome.append(split);
    }
    const full = el('button', 'icon-button');
    full.type = 'button';
    full.setAttribute('aria-label', rightbarExpanded ? '退出全屏' : '全屏');
    full.dataset.tooltip = rightbarExpanded ? '退出全屏' : '全屏';
    full.append(iconNode(rightbarExpanded ? 'restore' : 'expand', { size: 16 }));
    full.addEventListener('click', toggleRightbarFullscreen);
    const close = el('button', 'icon-button');
    close.type = 'button';
    close.setAttribute('aria-label', '收起右侧边栏');
    close.dataset.tooltip = '收起侧边栏';
    close.append(iconNode('panelRight', { size: 16 }));
    close.addEventListener('click', closeRightbar);
    chrome.append(full, close);
    }
    head.append(strip, chrome);
    const body = el('div', 'pane-body');
    const tab = pane.activeId ? rightbarTabs[pane.activeId] : null;
    if (tab) body.append(renderTabView(tab, pane));
    paneNode.append(head, body);
    container.append(paneNode);
    if (pane === rightbarPanes[0] && rightbarPanes.length > 1) {
      const splitHandle = el('div', 'pane-split-handle');
      splitHandle.setAttribute('role', 'separator');
      splitHandle.setAttribute('aria-orientation', 'vertical');
      splitHandle.tabIndex = 0;
      splitHandle.addEventListener('pointerdown', event => {
        event.preventDefault();
        splitHandle.setPointerCapture(event.pointerId);
        const box = container.getBoundingClientRect();
        const move = moveEvent => {
          const next = Math.max(.2, Math.min(.8, (moveEvent.clientX - box.left) / box.width));
          paneShare = next;
          paneNode.style.flex = `0 0 calc(${(next * 100).toFixed(2)}% - 4px)`;
        };
        const up = () => {
          splitHandle.removeEventListener('pointermove', move);
          splitHandle.removeEventListener('pointerup', up);
          splitHandle.removeEventListener('pointercancel', up);
          persistRightbar();
        };
        splitHandle.addEventListener('pointermove', move);
        splitHandle.addEventListener('pointerup', up, { once: true });
        splitHandle.addEventListener('pointercancel', up, { once: true });
      });
      splitHandle.addEventListener('keydown', event => {
        if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
        event.preventDefault();
        paneShare = Math.max(.2, Math.min(.8, paneShare + (event.key === 'ArrowLeft' ? .04 : -.04)));
        paneNode.style.flex = `0 0 calc(${(paneShare * 100).toFixed(2)}% - 4px)`;
        persistRightbar();
      });
      container.append(splitHandle);
    }
  }
  renderFloats();
  updateBackgroundClock();
  scheduleBrowserSurface();
}

function renderFloats() {
  let layer = document.getElementById('float-layer');
  if (!layer) { layer = el('div', 'float-layer'); layer.id = 'float-layer'; document.body.append(layer); }
  layer.replaceChildren();
  layer.hidden = !rightbarFloats.length;
  if (layer.hidden) return;
  for (const float of rightbarFloats) {
    const tab = rightbarTabs[float.tabId];
    if (!tab) continue;
    const node = el('div', 'rightbar-float');
    node.style.left = `${float.x}px`; node.style.top = `${float.y}px`;
    node.style.width = `${float.w}px`; node.style.height = `${float.h}px`; node.style.zIndex = String(float.z ?? 1);
    node.addEventListener('pointerdown', () => {
      float.z = Math.max(1, ...rightbarFloats.map(item => item.z ?? 1)) + 1;
      node.style.zIndex = String(float.z);
      void selectBrowserTab(tab);
    });
    const head = el('div', 'float-head');
    head.append(tabIcon(tab), el('span', 'float-title', tab.title));
    const spacer = el('div', 'composer-spacer');
    const back = iconButton('columns', '返回停靠区', { size: 15, tooltip: '返回停靠区' });
    back.addEventListener('click', event => { event.stopPropagation(); dockFloat(float); });
    const close = iconButton('close', '关闭浮动窗口', { size: 15, tooltip: '关闭' });
    close.addEventListener('click', event => { event.stopPropagation(); removeFloat(float); });
    head.append(spacer, back, close);
    const body = el('div', 'float-body');
    body.append(renderTabView(tab, null));
    const grip = el('div', 'float-grip');
    node.append(head, body, grip);
    head.addEventListener('pointerdown', event => {
      if (event.target.closest('button')) return;
      event.preventDefault();
      head.setPointerCapture(event.pointerId);
      const startX = event.clientX, startY = event.clientY, x0 = float.x, y0 = float.y;
      const move = moveEvent => {
        float.x = Math.max(0, Math.min(innerWidth - 220, x0 + moveEvent.clientX - startX));
        float.y = Math.max(0, Math.min(innerHeight - 140, y0 + moveEvent.clientY - startY));
        node.style.left = `${float.x}px`; node.style.top = `${float.y}px`;
        requestAnimationFrame(scheduleBrowserSurface);
      };
      const up = () => { head.removeEventListener('pointermove', move); persistRightbar(); };
      head.addEventListener('pointermove', move);
      head.addEventListener('pointerup', up, { once: true });
    });
    grip.addEventListener('pointerdown', event => {
      event.preventDefault(); event.stopPropagation();
      grip.setPointerCapture(event.pointerId);
      const startX = event.clientX, startY = event.clientY, w0 = float.w, h0 = float.h;
      const move = moveEvent => {
        float.w = Math.max(220, w0 + moveEvent.clientX - startX);
        float.h = Math.max(140, h0 + moveEvent.clientY - startY);
        node.style.width = `${float.w}px`; node.style.height = `${float.h}px`;
        requestAnimationFrame(scheduleBrowserSurface);
      };
      const up = () => { grip.removeEventListener('pointermove', move); persistRightbar(); };
      grip.addEventListener('pointermove', move);
      grip.addEventListener('pointerup', up, { once: true });
    });
    layer.append(node);
  }
}

function floatTab(pane, tabId) {
  const tab = rightbarTabs[tabId];
  if (!tab) return;
  pane.tabs = pane.tabs.filter(id => id !== tabId);
  if (pane.activeId === tabId) pane.activeId = nextVisitedTab(pane, tabId);
  if (!pane.tabs.length) {
    if (rightbarPanes.length > 1) {
      rightbarPanes = rightbarPanes.filter(item => item !== pane);
      if (!rightbarPanes.some(item => item.id === rightbarActivePane)) rightbarActivePane = rightbarPanes[0].id;
    } else {
      pane.activeId = null;
      rightbarOpen = false;
      rightbarExpanded = false;
    }
  }
  rightbarFloats.push({ id: `float${rightbarSeq++}`, tabId, x: 160 + rightbarFloats.length * 24, y: 120 + rightbarFloats.length * 24, w: 380, h: 300, z: 1 });
  normalizePanes();
  persistRightbar();
  renderRightbar();
  void selectBrowserTab(tab);
}

function dockFloat(float) {
  const pane = ensureDockPane();
  pane.tabs.push(float.tabId);
  pane.activeId = float.tabId;
  rightbarActivePane = pane.id;
  noteTabVisit(float.tabId);
  rightbarFloats = rightbarFloats.filter(item => item !== float);
  rightbarOpen = true;
  persistRightbar();
  renderRightbar();
  void selectBrowserTab(rightbarTabs[float.tabId]);
}

async function removeFloat(float) {
  const closing = rightbarTabs[float.tabId];
  if (closing?.kind === 'terminal') {
    try { await terminals.close(closing, rightbarSessionKey); }
    catch (error) { toast(error.message, { tone: 'warning' }); return; }
    if (rightbarTabs[float.tabId] !== closing) return;
  }
  closeNativeBrowserTab(closing);
  releaseSideQuestionTab(closing);
  rightbarFloats = rightbarFloats.filter(item => item !== float);
  delete rightbarTabs[float.tabId];
  persistRightbar();
  renderRightbar();
}

function updateRightbarButtons() {
  for (const id of ['header-right-toggle', 'floating-right-toggle']) {
    const button = $(id);
    if (!button) continue;
    button.setAttribute('aria-expanded', String(rightbarOpen));
    button.setAttribute('aria-pressed', String(rightbarOpen));
    button.dataset.tooltip = rightbarOpen ? '收起右侧工作区' : '打开右侧工作区';
    button.setAttribute('aria-label', rightbarOpen ? '收起右侧工作区' : '打开右侧工作区');
  }
  // The floating control exists only for the home surface with the dock
  // closed. Its hidden state must follow open/close immediately: otherwise
  // closing the dock leaves the pointer without any reopen control, and
  // opening it leaves a duplicate button floating over the dock.
  $('floating-right-toggle').hidden = !isHome() || !$('entry-page').hidden || rightbarOpen;
}

function renderTabView(tab, pane) {
  if (tab.kind === 'start' || tab.kind === 'new-tab') return startView(tab);
  if (tab.kind === 'bot-tasks') return botTasks.view(tab);
  if (tab.kind === 'files') return filesView(tab);
  if (tab.kind === 'terminal') return terminalView(tab);
  if (tab.kind === 'browser') return browserView(tab, pane);
  if (tab.kind === 'changes') return changesView(tab);
  if (tab.kind === 'preview') return previewView(tab);
  if (tab.kind === 'tool-output') return toolOutputView(tab);
  if (tab.kind === 'plan') return planView();
  if (tab.kind === 'subagent') return subagentView();
  if (tab.kind === 'background') return backgroundTasksView(tab);
  if (tab.kind === 'review') return reviewDetailView(tab);
  if (tab.kind === 'side-question') return sideQuestionView(tab);
  return startView();
}

function startView(tab = null) {
  const guide = el('div', 'start-guide');
  const mark = el('span', 'start-guide-mark');
  mark.append(iconNode('compass', { size: 56, stroke: 1.1 }));
  const cards = el('div', 'start-cards');
  const card = (icon, tone, title, description, shortcut, onClick) => {
    const button = el('button', 'start-card');
    button.type = 'button';
    if (shortcut) {
      button.setAttribute('aria-keyshortcuts', shortcut === '⌘ P' ? 'Meta+P' : shortcut === '⌃ `' ? 'Control+`' : 'Meta+T');
    }
    const iconWrap = el('span', `start-card-icon ${tone}`);
    iconWrap.append(iconNode(icon, { size: 26 }));
    const text = el('span', 'start-card-text');
    text.append(el('span', 'start-card-title', title), el('span', 'start-card-desc', description));
    button.append(iconWrap, text);
    if (shortcut) button.append(el('span', 'start-card-shortcut', shortcut));
    button.addEventListener('click', onClick);
    return button;
  };
  const openSideChat = () => {
    if (isBlankTab(tab)) { void openSideQuestionTab(null, { replaceTab: tab }); return; }
    else { void openSideQuestionTab(); }
  };
  cards.append(card('chat', 'chat', '侧边聊天', '开启独立旁问', null, openSideChat));
  const launch = kind => openRightbarTab(kind);
  const workspace = typeof sessionFileRoot(current?.session) === 'string' && sessionFileRoot(current?.session) !== '';
  if (workspace) {
    cards.append(card('folder', 'folder', '工作区文件', '浏览会话工作区的文件', '⌘ P', () => launch('files')));
    cards.append(card('terminal', 'terminal', '新建终端', '在会话工作区运行命令', '⌃ `', () => launch('terminal')));
  }
  cards.append(card('globe', 'globe', '浏览器', '浏览网页', '⌘ T', () => launch('browser')));
  if (!cards.children.length) {
    guide.append(el('p', 'start-empty-note', '当前没有可用的工作区工具；可从会话中输入命令或附件。'));
  }
  guide.append(mark, cards);
  return guide;
}

const fileTreeStates = new Map();

function filesStateFor(session) {
  const key = session.id;
  const fileRoot = sessionFileRoot(session);
  let state = fileTreeStates.get(key);
  if (!state) {
    state = {
      sessionId: key,
      root: fileRoot,
      status: 'idle',
      entries: new Map(),
      expanded: new Set(),
      loading: new Set(),
      errors: new Map(),
    };
    fileTreeStates.set(key, state);
  }
  if (state.root !== fileRoot) {
    state.root = fileRoot;
    state.status = 'idle';
    state.entries.clear();
    state.errors.clear();
    state.loading.clear();
  }
  return state;
}

/** Reload every already-loaded directory and open preview for a finished
 *  turn. Files the Agent changed must never remain on screen as old bytes. */
function refreshWorkspaceViews(session) {
  // Serialized: the host admits a bounded number of file reads at once, and a
  // burst of one per open tab would turn a routine refresh into visible
  // "读取繁忙" errors. One reader at a time is plenty after a turn.
  void (async () => {
    const state = fileTreeStates.get(session?.id);
    if (state) {
      for (const rel of [...state.entries.keys()]) await filesLoad(state, rel, { force: true });
    }
    for (const tab of Object.values(rightbarTabs)) {
      if (tab.kind === 'preview' && tab.path) await loadPreview(tab, { force: true });
    }
  })();
}

function filesRefresh(state) {
  state.entries.clear();
  state.errors.clear();
  state.loading.clear();
  state.status = 'idle';
  if (rightbarOpen) renderRightbar();
}

function filesLoad(state, rel = '', { force = false } = {}) {
  if (state.loading.has(rel)) return Promise.resolve();
  if (!force && state.entries.has(rel)) return Promise.resolve();
  state.loading.add(rel);
  state.errors.delete(rel);
  if (rel === '') state.status = 'loading';
  return api.filesList({ sessionId: state.sessionId, path: rel }).then(result => {
    state.entries.set(rel, result);
    state.loading.delete(rel);
    if (rel === '') state.status = 'ready';
  }).catch(error => {
    state.loading.delete(rel);
    state.errors.set(rel, error?.message ?? '无法读取目录');
    if (rel === '') state.status = 'error';
  }).finally(() => {
    if (rightbarOpen && activePane()?.activeId && rightbarTabs[activePane().activeId]?.kind === 'files') renderRightbar();
  });
}

function filesRow(entry, depth) {
  const row = el('button', 'files-row');
  row.type = 'button';
  row.style.paddingLeft = `${12 + depth * 16}px`;
  row.dataset.kind = entry.kind;
  row.dataset.path = entry.path;
  if (entry.external) {
    row.disabled = true;
    row.title = '链接指向工作区外部，已拒绝访问';
    row.dataset.external = 'true';
  }
  row.append(el('span', 'files-chevron'), el('span', 'files-icon'));
  row.append(el('span', 'files-name', entry.name));
  if (entry.symlink) row.append(el('span', 'files-tag', '链接'));
  return row;
}

function filesTree(state, rel, depth, host, selectedPath = null) {
  const listing = state.entries.get(rel);
  if (!listing) {
    if (state.loading.has(rel)) {
      const loading = el('div', 'files-loading', '正在读取…');
      loading.style.paddingLeft = `${12 + depth * 16}px`;
      host.append(loading);
    }
    else if (state.errors.has(rel)) {
      const error = el('div', 'files-error');
      error.append(el('span', undefined, state.errors.get(rel)));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => filesLoad(state, rel, { force: true }));
      error.append(retry);
      host.append(error);
    }
    return;
  }
  if (!listing.entries.length) {
    const empty = el('div', 'files-empty-dir', '空目录');
    empty.style.paddingLeft = `${12 + depth * 16}px`;
    host.append(empty);
  }
  for (const entry of listing.entries) {
    const row = filesRow(entry, depth);
    const chevron = row.querySelector('.files-chevron');
    const icon = row.querySelector('.files-icon');
    if (entry.kind === 'directory') {
      const open = state.expanded.has(entry.path);
      chevron.append(iconNode(open ? 'chevronDown' : 'chevronRight', { size: 12 }));
      icon.append(iconNode(open ? 'folderOpen' : 'folder', { size: 16 }));
      row.setAttribute('aria-expanded', String(open));
      if (!entry.external) row.addEventListener('click', () => {
        if (state.expanded.has(entry.path)) state.expanded.delete(entry.path);
        else {
          state.expanded.add(entry.path);
          filesLoad(state, entry.path);
        }
        renderRightbar();
      });
      host.append(row);
      if (open && !entry.external) {
        const children = el('div', 'files-children');
        host.append(children);
        if (!state.entries.has(entry.path)) filesLoad(state, entry.path);
        filesTree(state, entry.path, depth + 1, children, selectedPath);
      }
    } else {
      chevron.hidden = true;
      icon.append(fileIcon(entry.path));
      row.classList.toggle('selected', entry.path === selectedPath);
      if (!entry.external) row.addEventListener('click', () => openPreviewForPath(entry.path, entry.name));
      host.append(row);
    }
  }
  if (listing.truncated) host.append(el('div', 'files-note', `目录条目过多，仅显示前 ${listing.entries.length} 项。`));
}

function filesView() {
  const view = el('div', 'files-view');
  const session = current?.session;
  const path = sessionFileRoot(session);
  const toolbar = el('div', 'view-toolbar');
  const pathNode = el('div', 'toolbar-path');
  if (path) {
    const last = path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
    pathNode.append(document.createTextNode(path.slice(0, path.length - last.length)), el('strong', undefined, last));
  } else pathNode.textContent = '未选择工作区';
  pathNode.title = path;
  const refresh = iconButton('refresh', '刷新文件列表', { size: 15, tooltip: '刷新文件列表' });
  const open = el('div', 'open-in-app-pane');
  toolbar.append(pathNode, refresh, open);
  renderFileDirectoryControl(open, session);
  if (!session || !path) {
    refresh.disabled = true;
    const state = el('div', 'files-empty');
    state.append(el('div', undefined, '当前会话没有工作区。先选择一个本地文件夹。'));
    const choose = el('button', 'button secondary small', '选择工作区');
    choose.type = 'button';
    choose.addEventListener('click', () => $('workspace-picker').click());
    state.append(choose);
    view.append(toolbar, state);
    return view;
  }
  const tree = filesStateFor(session);
  refresh.addEventListener('click', () => filesRefresh(tree));
  if (tree.status === 'idle') filesLoad(tree, '');
  const body = el('div', 'files-body');
  if (tree.status === 'loading' || tree.status === 'idle') {
    body.append(el('div', 'files-loading', '正在读取目录…'));
  } else if (tree.status === 'error') {
    const error = el('div', 'files-error');
    error.append(el('span', undefined, tree.errors.get('') ?? '无法读取工作区'));
    const retry = el('button', 'button secondary small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => filesRefresh(tree));
    error.append(retry);
    body.append(error);
  } else {
    filesTree(tree, '', 0, body);
  }
  view.append(toolbar, body);
  return view;
}

const terminals = new DesktopTerminals(api, () => { persistRightbar(); renderRightbar(); }, {
  startExecution: (tab, cols, rows) => startUserShellTerminalExecution(tab, cols, rows),
  // A finished interactive command returns the person to the composer, but
  // only when the terminal was where their focus actually was.
  onExecutionExit: entry => {
    persistRightbar();
    const active = document.activeElement;
    if (active && (entry.view.contains(active) || active.closest?.('.terminal-view'))) $('message').focus();
  },
});
function terminalView(tab) {
  const view = terminals.view(tab, current?.session);
  persistRightbar();
  return view;
}

function browserTabData(tab) {
  if (!tab?.browserId) return null;
  return browserData.tabs.find(item => item.id === tab.browserId) ?? null;
}

async function ensureBrowserTab(tab) {
  if (!tab) return null;
  if (tab.browserId) {
    const known = browserTabData(tab);
    if (known) return known;
    try {
      browserData = await api.browserState();
      const refreshed = browserTabData(tab);
      if (refreshed) return refreshed;
    } catch { /* the native tab may have been closed; create a replacement */ }
    tab.browserId = null;
  }
  if (tab.creating) {
    for (let i = 0; i < 40 && tab.creating; i += 1) await new Promise(resolve => setTimeout(resolve, 50));
    return browserTabData(tab);
  }
  tab.creating = true;
  try {
    browserData = await api.browserCommand({ type: 'new' });
    tab.browserId = browserData.selectedId;
    updateBrowserTabTitle(tab);
    persistRightbar();
    return browserTabData(tab);
  } catch (error) {
    browserError = error.message;
    return null;
  } finally {
    tab.creating = false;
  }
}

function activeBrowserTab() {
  const tab = rightbarTabs[activePane().activeId];
  return tab?.kind === 'browser' ? tab : null;
}

function updateBrowserTabTitle(tab) {
  const data = browserTabData(tab);
  tab.title = data && data.url && data.url !== 'about:blank' ? browserChrome(data).title : '浏览器';
}

/** Drive one UI browser tab explicitly; the active pane is not necessarily its owner. */
async function browserCommand(type, extra = {}, tab = activeBrowserTab()) {
  browserError = null;
  try {
    if (type === 'new') {
      browserData = await api.browserCommand({ type: 'new', ...extra });
      if (tab) tab.browserId = browserData.selectedId;
    } else {
      const id = tab?.browserId ?? browserData.selectedId;
      if (!id) throw new Error('没有可用的浏览器标签');
      browserData = await api.browserCommand({ type, id, ...extra });
    }
    if (tab) updateBrowserTabTitle(tab);
    renderRightbar();
    return true;
  } catch (error) {
    browserError = error.message;
    if (tab && typeof extra.url === 'string') { tab.addressDraft = extra.url; tab.addressDirty = true; }
    renderRightbar();
    return false;
  }
}

/** The native surface can show only the selected browser tab. */
async function selectBrowserTab(tab) {
  if (tab?.kind !== 'browser') return;
  try {
    const native = await ensureBrowserTab(tab);
    if (!native || tab.browserId === browserData.selectedId) return;
    browserData = await api.browserCommand({ type: 'select', id: tab.browserId });
    scheduleBrowserSurface();
  } catch (error) {
    browserError = error.message;
    renderRightbar();
  }
}

function closeNativeBrowserTab(tab) {
  if (tab?.kind !== 'browser' || !tab.browserId) return;
  api.browserCommand({ type: 'close', id: tab.browserId })
    .then(data => { browserData = data; scheduleBrowserSurface(); })
    .catch(error => { browserError = error.message; });
  tab.browserId = null;
}

function browserView(tab, pane = null) {
  if (!browserTabData(tab) && !tab.creating) void ensureBrowserTab(tab).then(() => {
    // Creation re-renders the toolbar once. Do not replace an address field
    // the person is already typing into.
    if (rightbarOpen && !document.activeElement?.closest?.('.browser-address-wrap')) renderRightbar();
  });
  if (pane && rightbarActivePane === pane.id && browserTabData(tab) && tab.browserId !== browserData.selectedId) {
    queueMicrotask(() => selectBrowserTab(tab));
  }
  const data = browserTabData(tab);
  const chrome = browserChrome(data);
  const view = el('div', 'browser-view');
  const toolbar = el('div', 'browser-toolbar');
  const back = iconButton('arrowLeft', '后退', { size: 15, tooltip: '后退' });
  back.disabled = !chrome.back;
  back.addEventListener('click', () => browserCommand('back', {}, tab));
  const forward = iconButton('arrowRight', '前进', { size: 15, tooltip: '前进' });
  forward.disabled = !chrome.forward;
  forward.addEventListener('click', () => browserCommand('forward', {}, tab));
  const reload = iconButton('refresh', '刷新', { size: 15, tooltip: '刷新' });
  reload.disabled = !chrome.reload;
  reload.addEventListener('click', () => browserCommand('reload', {}, tab));
  const addressWrap = el('div', 'browser-address-wrap');
  if (chrome.loading) addressWrap.append(el('span', 'browser-loading-dot'));
  const address = el('input');
  address.type = 'text';
  address.value = tab.addressDirty ? (tab.addressDraft ?? '') : (data?.url === 'about:blank' ? '' : data?.url ?? '');
  address.placeholder = '输入 HTTP(S) 地址';
  address.setAttribute('aria-label', '输入 HTTP(S) 地址');
  const navigateAddress = () => {
    const url = address.value.trim();
    if (!url) return;
    tab.addressDraft = undefined;
    tab.addressDirty = false;
    tab.navigating = true;
    // A fresh tab creates its native view on mount. Navigating immediately
    // must wait for that creation and reuse it; issuing `new` again would
    // leave an orphan about:blank tab and split the selection.
    const run = () => browserCommand(browserTabData(tab) ? 'navigate' : 'new', { url }, tab);
    const finish = tab.creating
      ? ensureBrowserTab(tab).then(() => { if (browserTabData(tab)) return run(); })
      : run();
    void Promise.resolve(finish).finally(() => { delete tab.navigating; });
  };
  address.addEventListener('input', () => { tab.addressDraft = address.value; tab.addressDirty = true; });
  address.addEventListener('keydown', event => {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    navigateAddress();
  });
  address.addEventListener('blur', () => {
    // A state-driven re-render replaces this input, which also fires blur.
    // That is not the person leaving the field; discarding the draft there
    // would overwrite what they are typing with the current page URL.
    if (!address.isConnected || tab.navigating) return;
    // Leaving the field without submitting restores the address of the page
    // that is actually loaded; the draft belongs only to the focused edit.
    tab.addressDraft = undefined;
    tab.addressDirty = false;
    const live = browserTabData(tab);
    address.value = live?.url && live.url !== 'about:blank' ? live.url : '';
  });
  addressWrap.append(address);
  const external = iconButton('external', '在系统浏览器中打开', { size: 15, tooltip: '在系统浏览器中打开' });
  external.disabled = !chrome.external;
  external.addEventListener('click', () => browserCommand('external', {}, tab));
  const go = iconButton('arrowRight', '前往', { size: 15, tooltip: '前往' });
  go.classList.add('browser-go');
  go.addEventListener('click', () => {
    if (!address.value.trim()) { address.focus(); return; }
    navigateAddress();
  });
  toolbar.append(back, forward, reload, addressWrap, external, go);
  const surface = el('div', 'browser-surface');
  surface.dataset.browserTab = tab.id;
  const empty = el('div', 'browser-empty');
  empty.append(el('h3', undefined, tab.creating ? '正在新建浏览器标签…' : '输入 HTTP(S) 地址开始浏览'));
  surface.append(empty);
  view.append(toolbar);
  if (browserError) {
    const error = el('div', 'browser-error');
    error.append(el('div', undefined, browserError));
    const edit = el('button', 'button secondary small', '修改地址');
    edit.type = 'button';
    edit.addEventListener('click', () => {
      const input = document.querySelector('.browser-address-wrap input');
      input?.focus();
      input?.select();
    });
    const dismiss = el('button', 'button secondary small', '关闭提示');
    dismiss.type = 'button';
    dismiss.addEventListener('click', () => { browserError = null; renderRightbar(); });
    error.append(edit, dismiss);
    view.append(error);
  }
  if (data?.error) {
    const error = el('div', 'browser-error');
    error.append(el('div', undefined, `网页无法打开：${data.error}`));
    const retry = el('button', 'button secondary small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => browserCommand('reload'));
    error.append(retry);
    view.append(error);
  }
  if (data && data.url !== 'about:blank' && !data.error) empty.hidden = true;
  view.append(surface);
  requestAnimationFrame(scheduleBrowserSurface);
  return view;
}

function scheduleBrowserSurface() {
  if (!api.browserSurface) return;
  const candidates = [...document.querySelectorAll('.browser-surface')]
    .filter(node => node.getClientRects().length)
    .map(node => ({ node, tab: rightbarTabs[node.dataset.browserTab] }))
    .filter(item => item.tab && browserTabData(item.tab)?.id === browserData.selectedId);
  let active = candidates[0] ?? null;
  if (!active) {
    // A stale browser-state event can clear a tab's native id after the
    // manager already selected a replacement. One visible browser surface and
    // one selected native tab are the same view; re-bind instead of hiding it.
    const surfaces = [...document.querySelectorAll('.browser-surface')].filter(node => node.getClientRects().length);
    const selected = browserData?.tabs?.find(item => item.id === browserData.selectedId);
    if (surfaces.length === 1 && selected) {
      const tab = rightbarTabs[surfaces[0].dataset.browserTab];
      // Only repair a tab that still has a native id the latest state no
      // longer knows. A tab with no id is still creating its own view, and
      // adopting the current selection would steal another tab's page.
      if (tab?.kind === 'browser' && !tab.creating && tab.browserId && !browserTabData(tab)) { tab.browserId = selected.id; active = { node: surfaces[0], tab }; }
    }
  }
  const data = active?.tab ? browserTabData(active.tab) : null;
  const dialogsOpen = [...document.querySelectorAll('dialog')].some(dialog => dialog.open);
  const menusOpen = !!document.querySelector('.menu');
  const visible = !!active && !!data && data.url !== 'about:blank' && !data.error
    && !dialogsOpen && !menusOpen;
  const rect = active?.node.getBoundingClientRect();
  const bounds = visible && rect ? browserSurfaceBounds(rect, { width: innerWidth, height: innerHeight }) : null;
  api.browserSurface({ visible: !!bounds, bounds: bounds ?? { x: 0, y: 0, width: 1, height: 1 } }).catch(error => { browserError = error.message; });
}

function requestDiff() {
  if (!current?.session.repository || current.diffQuery?.status === 'pending' || loading || uncertain) return;
  const sessionId = current.session.id;
  const queryId = crypto.randomUUID();
  current = beginDiffQuery(current, queryId);
  renderRightbar();
  const timer = setTimeout(() => {
    if (current?.session.id !== sessionId) return;
    current = expireDiffQuery(current, queryId, '15 秒内未收到读取结果，变更结果未确认。可以重新读取。');
    renderRightbar();
  }, 15000);
  action(async () => { await deliver({ type: 'request_diff', session_id: sessionId, query_id: queryId }); }, {
    onError: message => {
      if (current?.session.id !== sessionId) return;
      current = expireDiffQuery(current, queryId, `无法确认读取结果：${message}`);
      clearTimeout(timer);
      renderRightbar();
    },
    clearGlobal: false,
  }).finally(() => clearTimeout(timer));
}

function parsePatch(patch) {
  const out = [];
  let oldLine = 0;
  let newLine = 0;
  for (const raw of String(patch ?? '').split('\n')) {
    if (raw.startsWith('diff ') || raw.startsWith('index ') || raw.startsWith('--- ') || raw.startsWith('+++ ')) {
      out.push({ kind: 'meta', text: raw, old: null, next: null }); continue;
    }
    if (raw.startsWith('@@')) {
      const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw);
      if (match) { oldLine = Number(match[1]); newLine = Number(match[2]); }
      out.push({ kind: 'hunk', text: raw, old: null, next: null }); continue;
    }
    if (raw.startsWith('+')) { out.push({ kind: 'added', text: raw.slice(1), old: null, next: newLine++ }); continue; }
    if (raw.startsWith('-')) { out.push({ kind: 'removed', text: raw.slice(1), old: oldLine++, next: null }); continue; }
    if (raw.startsWith('\\')) { out.push({ kind: 'meta', text: raw, old: null, next: null }); continue; }
    if (raw === '') continue;
    out.push({ kind: 'context', text: raw.slice(1), old: oldLine++, next: newLine++ });
  }
  return out;
}

function reviewLineNode(line, language = 'text') {
  const node = el('div', `review-line ${line.kind}`);
  const text = el('span', 'text');
  appendHighlighted(text, line.text, language);
  node.append(
    el('span', 'ln', line.old === null ? '' : String(line.old)),
    el('span', 'ln', line.next === null ? '' : String(line.next)),
    el('span', 'marker', line.kind === 'added' ? '+' : line.kind === 'removed' ? '−' : ''),
    text,
  );
  return node;
}

function reviewSplit(lines, language = 'text') {
  const blocks = [];
  for (const line of lines) {
    if (line.kind === 'meta') continue;
    if (line.kind === 'hunk') { blocks.push({ hunk: line, lines: [] }); continue; }
    if (!blocks.length) blocks.push({ hunk: null, lines: [] });
    blocks.at(-1).lines.push(line);
  }
  const wrap = el('div', 'review-split-wrap');
  const sideRow = (line, side) => {
    const node = el('div', `review-line ${line ? line.kind : 'side-empty'}`);
    if (!line) {
      node.append(el('span', 'ln', ''), el('span', 'marker', ''), el('span', 'text', ''));
      return node;
    }
    const number = side === 'left' ? line.old : line.next;
    const text = el('span', 'text');
    appendHighlighted(text, line.text, language);
    node.append(
      el('span', 'ln', number === null ? '' : String(number)),
      el('span', 'marker', line.kind === 'added' ? '+' : line.kind === 'removed' ? '−' : ''),
      text,
    );
    return node;
  };
  for (const block of blocks) {
    if (block.hunk) {
      const header = el('div', 'review-hunk', block.hunk.text);
      wrap.append(header);
    }
    const pairs = [];
    const pending = [];
    const flush = () => { while (pending.length) pairs.push({ left: pending.shift(), right: null }); };
    for (const line of block.lines) {
      if (line.kind === 'context') { flush(); pairs.push({ left: line, right: line }); continue; }
      if (line.kind === 'removed') { pending.push(line); continue; }
      if (line.kind === 'added') {
        pairs.push(pending.length ? { left: pending.shift(), right: line } : { left: null, right: line });
      }
    }
    flush();
    const left = el('div', 'review-diff');
    const right = el('div', 'review-diff');
    for (const pair of pairs) {
      left.append(sideRow(pair.left, 'left'));
      right.append(sideRow(pair.right, 'right'));
    }
    const split = el('div', 'review-split');
    const leftHalf = el('div', 'review-half');
    const rightHalf = el('div', 'review-half');
    leftHalf.append(left);
    rightHalf.append(right);
    split.append(leftHalf, rightHalf);
    wrap.append(split);
  }
  return wrap;
}

function changesView(tab) {
  // A Worker may execute outside the parent repository. Only confirmed
  // changes in this session are evidence, including when history is empty.
  let toolIds = tab.toolIds ?? [];
  if (tab.workerSessionId) {
    if (tab.workerSessionId !== current?.session.id) return el('div', 'review-status', '此 Worker 会话不可用。');
    if (!historyLoaded) return el('div', 'review-status', '正在读取变更…');
    toolIds = tab.workerFile ? current.tools.map(tool => tool.id) : turnDelivery(current).confirmedToolIds;
  }
  const confirmed = !!tab.workerSessionId || tab.source === 'confirmed';
  if (!confirmed && hasWorkspace() && !current.diff && !current.diffError && current.diffQuery?.status !== 'pending') setTimeout(requestDiff, 0);
  const view = el('div');
  view.style.display = 'flex'; view.style.flexDirection = 'column'; view.style.flex = '1'; view.style.minHeight = '0';
  const deliveryPanel = tab.workerSessionId ? null : turnDeliveryPanel();
  if (deliveryPanel) view.append(deliveryPanel);
  const allFiles = confirmed ? confirmedChangeFiles(toolIds, current?.tools ?? []) : current?.diff?.files ?? [];
  const files = tab.workerFile ? allFiles.filter(file => file.path === tab.workerFile) : allFiles;
  if (!tab.selected || !files.some(file => file.path === tab.selected)) tab.selected = files[0]?.path ?? null;
  const selected = files.find(file => file.path === tab.selected);
  const mode = tab.mode ?? 'split';
  const head = el('div', 'review-head');
  const fileButton = el('button', 'review-file');
  fileButton.type = 'button';
  fileButton.append(iconNode('file', { size: 14 }), el('span', 'review-path', selected?.path ?? '选择文件'), iconNode('chevronDown', { size: 12 }));
  fileButton.addEventListener('click', () => openMenu({
    anchor: fileButton, width: 360,
    items: files.length
      ? files.map(file => ({ label: `${file.path}    +${file.added} −${file.removed}`, checked: file.path === tab.selected, onSelect: () => { tab.selected = file.path; renderRightbar(); } }))
      : [{ label: '没有变更文件', disabled: true }],
  }));
  head.append(fileButton);
  const counts = el('div', 'review-counts');
  if (selected) counts.append(el('span', 'add', `+${selected.added}`), el('span', 'del', `−${selected.removed}`));
  head.append(counts);
  const tools = el('div', 'review-tools');
  const copyPatch = iconButton('copy', '复制完整 diff', { size: 15, tooltip: '复制完整 diff' });
  copyPatch.disabled = !selected?.patch;
  copyPatch.addEventListener('click', () => { if (selected?.patch) void copyText(api, selected.patch); });
  const split = iconButton('columns', '切换左右对比', { size: 15, tooltip: '切换左右对比' });
  split.setAttribute('aria-pressed', String(mode === 'split'));
  split.addEventListener('click', () => { tab.mode = mode === 'split' ? 'unified' : 'split'; persistRightbar(); renderRightbar(); });
  const wrap = iconButton('wrap', '切换换行', { size: 15, tooltip: '切换换行' });
  wrap.setAttribute('aria-pressed', String(!!tab.wrap));
  wrap.addEventListener('click', () => { tab.wrap = !tab.wrap; renderRightbar(); });
  const open = iconButton('external', '打开完整文件', { size: 15, tooltip: '打开完整文件' });
  open.disabled = !selected;
  open.addEventListener('click', () => { if (selected) openPreviewForPath(selected.path); });
  const refresh = iconButton('refresh', '重新读取工作区变更', { size: 15, tooltip: '重新读取工作区变更' });
  refresh.disabled = confirmed || current?.diffQuery?.status === 'pending';
  refresh.addEventListener('click', requestDiff);
  const openApp = el('div', 'open-in-app-pane');
  tools.append(copyPatch, split, wrap);
  if (!tab.workerSessionId) {
    tools.append(open, refresh, openApp);
    if (selected?.path) renderOpenInAppInto(openApp, selected.path, 'file');
  }
  head.append(tools);
  view.append(head);
  view.append(el('div', 'review-scope', tab.workerSessionId
    ? '仅显示此 Worker 会话已确认的历史补丁。当前文件内容可能已变化。'
    : confirmed
    ? '运行时已确认的工具改动；这是修改发生时的历史证据，不随当前工作区变化。'
    : '当前工作区 Git 变更；历史轮次快照未提供，不能由当前状态冒充。'));
  const body = el('div', 'review-body');
  if (tab.wrap) body.classList.add('wrap');
  if (!confirmed && current?.diffQuery?.status === 'pending' && !current.diff) body.append(el('div', 'review-status', '正在读取变更…'));
  else if (!confirmed && current?.diffError) {
    const status = el('div', 'review-status error', current.diffError);
    const retry = el('button', 'button secondary small', '重新读取');
    retry.type = 'button';
    retry.addEventListener('click', requestDiff);
    status.append(retry);
    body.append(status);
  } else if (!selected) body.append(el('div', 'review-status',
    tab.workerFile ? '此会话没有该文件的已确认补丁。' : confirmed ? '运行时没有提供已确认的变更。' : hasWorkspace() ? '工作区没有变更' : '当前会话没有工作区'));
  else if (!selected.patch) body.append(el('div', 'review-status', '该快照未包含补丁正文。'));
  else {
    const lines = parsePatch(selected.patch);
    const language = previewLanguage(selected.path);
    const oneSided = !lines.some(line => line.kind === 'removed') || !lines.some(line => line.kind === 'added');
    if (mode === 'split' && !oneSided) {
      const splitView = reviewSplit(lines, language);
      body.append(splitView);
      requestAnimationFrame(() => {
        const halves = [...splitView.querySelectorAll('.review-half')];
        if (halves.length < 2) return;
        let syncing = false;
        for (const half of halves) half.addEventListener('scroll', () => {
          if (syncing) return;
          syncing = true;
          for (const other of halves) if (other !== half) other.scrollLeft = half.scrollLeft;
          syncing = false;
        });
      });
    } else {
      const diff = el('div', 'review-diff');
      const fragment = document.createDocumentFragment();
      for (const line of lines) fragment.append(reviewLineNode(line, language));
      diff.append(fragment);
      body.append(diff);
    }
  }
  view.append(body);
  return view;
}

const PREVIEW_LANGUAGES = {
  rs: 'rust', ts: 'typescript', tsx: 'typescript', js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript',
  json: 'json', yaml: 'yaml', yml: 'yaml', toml: 'toml', py: 'python', go: 'go', sh: 'shell', bash: 'shell',
  css: 'css', html: 'html', htm: 'html', sql: 'sql',
};
const PREVIEW_LANGUAGE_LABELS = {
  rust: 'Rust', typescript: 'TypeScript', javascript: 'JavaScript', json: 'JSON', yaml: 'YAML', toml: 'TOML',
  python: 'Python', go: 'Go', shell: 'Shell', css: 'CSS', html: 'HTML', sql: 'SQL', text: '纯文本',
};

function previewLanguage(path) {
  const extension = String(path ?? '').split('.').pop()?.toLowerCase() ?? '';
  return PREVIEW_LANGUAGES[extension] ?? 'text';
}

function previewRenderers(path) {
  const extension = String(path ?? '').split('.').pop()?.toLowerCase() ?? '';
  const language = previewLanguage(path);
  if (['md', 'markdown'].includes(extension)) return [{ id: 'markdown', label: 'Markdown' }, { id: 'code', label: '原始内容' }];
  if (['png', 'jpg', 'jpeg', 'gif', 'webp'].includes(extension)) return [{ id: 'image', label: '图片' }];
  if (['bmp', 'ico', 'svg'].includes(extension)) return [{ id: 'image', label: '图片' }];
  if (extension === 'pdf') return [{ id: 'pdf', label: 'PDF' }];
  if (['csv', 'tsv'].includes(extension)) return [{ id: 'csv', label: '表格' }, { id: 'code', label: '原始内容' }];
  if (['xlsx', 'xls'].includes(extension)) return [{ id: 'excel', label: '表格' }];
  if (['doc', 'docx', 'ppt', 'pptx'].includes(extension)) return [{ id: 'office', label: 'Office' }];
  if (['html', 'htm'].includes(extension)) return [{ id: 'code', label: 'HTML' }, { id: 'text', label: '纯文本' }];
  return [{ id: 'code', label: PREVIEW_LANGUAGE_LABELS[language] ?? '代码' }, { id: 'text', label: '纯文本' }];
}

const CODE_KEYWORDS = {
  rust: ['as', 'async', 'await', 'break', 'const', 'continue', 'crate', 'dyn', 'else', 'enum', 'extern', 'false', 'fn', 'for', 'if', 'impl', 'in', 'let', 'loop', 'match', 'mod', 'move', 'mut', 'pub', 'ref', 'return', 'self', 'Self', 'static', 'struct', 'super', 'trait', 'true', 'type', 'unsafe', 'use', 'where', 'while'],
  typescript: ['abstract', 'as', 'async', 'await', 'break', 'case', 'catch', 'class', 'const', 'continue', 'declare', 'default', 'delete', 'do', 'else', 'enum', 'export', 'extends', 'false', 'finally', 'for', 'from', 'function', 'if', 'implements', 'import', 'in', 'instanceof', 'interface', 'let', 'new', 'null', 'private', 'protected', 'public', 'readonly', 'return', 'static', 'super', 'switch', 'this', 'throw', 'true', 'try', 'type', 'typeof', 'undefined', 'var', 'void', 'while', 'yield'],
  python: ['and', 'as', 'assert', 'async', 'await', 'break', 'class', 'continue', 'def', 'del', 'elif', 'else', 'except', 'False', 'finally', 'for', 'from', 'global', 'if', 'import', 'in', 'is', 'lambda', 'None', 'not', 'or', 'pass', 'raise', 'return', 'True', 'try', 'while', 'with', 'yield'],
  go: ['break', 'case', 'chan', 'const', 'continue', 'default', 'defer', 'else', 'fallthrough', 'for', 'func', 'go', 'goto', 'if', 'import', 'interface', 'map', 'package', 'range', 'return', 'select', 'struct', 'switch', 'type', 'var'],
  shell: ['case', 'do', 'done', 'elif', 'else', 'esac', 'fi', 'for', 'function', 'if', 'in', 'then', 'until', 'while'],
  sql: ['and', 'as', 'by', 'create', 'delete', 'from', 'group', 'having', 'insert', 'into', 'join', 'limit', 'not', 'null', 'on', 'or', 'order', 'select', 'set', 'table', 'update', 'values', 'where'],
  css: ['important', 'media', 'import', 'supports'],
  html: [],
  json: ['true', 'false', 'null'],
  yaml: ['true', 'false', 'null', 'yes', 'no'],
  toml: ['true', 'false'],
};

function appendHighlighted(parent, text, language = 'text') {
  if (!text) return parent;
  const keywords = new Set(CODE_KEYWORDS[language] ?? []);
  const hashComments = ['yaml', 'toml', 'python', 'shell'].includes(language);
  let index = 0;
  while (index < text.length) {
    const rest = text.slice(index);
    const string = /^(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)/.exec(rest);
    if (string) {
      parent.append(el('span', 'tok-string', string[0]));
      index += string[0].length;
      continue;
    }
    if ((language !== 'html' && rest.startsWith('//')) || (hashComments && rest.startsWith('#')) || (language === 'sql' && rest.startsWith('--'))) {
      parent.append(el('span', 'tok-comment', rest));
      break;
    }
    const number = /^(?:0x[0-9a-fA-F]+|\d+(?:\.\d+)?)/.exec(rest);
    if (number) {
      parent.append(el('span', 'tok-number', number[0]));
      index += number[0].length;
      continue;
    }
    const word = /^[A-Za-z_$][\w$]*/.exec(rest);
    if (word) {
      const value = word[0];
      const after = text.slice(index + value.length);
      let cls = '';
      if (keywords.has(value)) cls = 'tok-keyword';
      else if (/^\s*\(/.test(after)) cls = 'tok-function';
      parent.append(cls ? el('span', cls, value) : document.createTextNode(value));
      index += value.length;
      continue;
    }
    const punctuation = /^[{}()\[\];,.:=+\-*/<>!&|?]+/.exec(rest);
    if (punctuation) {
      parent.append(el('span', 'tok-punct', punctuation[0]));
      index += punctuation[0].length;
      continue;
    }
    const char = text[index];
    parent.append(document.createTextNode(char));
    index += 1;
  }
  return parent;
}

function parseDelimited(content, delimiter) {
  const rows = [];
  let row = [];
  let field = '';
  let quoted = false;
  const text = String(content ?? '');
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (quoted) {
      if (char === '"' && text[index + 1] === '"') { field += '"'; index += 1; }
      else if (char === '"') quoted = false;
      else field += char;
    } else if (char === '"') quoted = true;
    else if (char === delimiter) { row.push(field); field = ''; }
    else if (char === '\n') {
      row.push(field); field = '';
      if (row.length > 1 || row[0] !== '') rows.push(row);
      row = [];
    } else if (char !== '\r') field += char;
    if (rows.length >= 500) break;
  }
  if (field !== '' || row.length) { row.push(field); if (row.length > 1 || row[0] !== '') rows.push(row); }
  return rows.slice(0, 500).map(cells => cells.slice(0, 50));
}

function previewCsvBody(content, path) {
  const delimiter = String(path ?? '').toLowerCase().endsWith('.tsv') ? '\t' : ',';
  const rows = parseDelimited(content, delimiter);
  const wrap = el('div', 'preview-csv');
  if (!rows.length) {
    wrap.append(el('div', 'review-status', '文件没有可显示的行'));
    return wrap;
  }
  const table = el('table', 'preview-csv-table');
  const head = el('thead');
  const headRow = el('tr');
  for (const cell of rows[0]) headRow.append(el('th', undefined, cell));
  head.append(headRow);
  const body = el('tbody');
  for (const row of rows.slice(1)) {
    const tr = el('tr');
    for (let index = 0; index < rows[0].length; index += 1) tr.append(el('td', undefined, row[index] ?? ''));
    body.append(tr);
  }
  table.append(head, body);
  wrap.append(table);
  if (rows.length >= 500) wrap.append(el('div', 'preview-truncated', '表格较大，仅显示前 500 行、50 列。'));
  return wrap;
}

function previewCodeBody(content, path) {
  const wrap = el('div', 'preview-code');
  const lines = String(content).split('\n');
  const banner = el('div', 'preview-code-banner');
  banner.append(el('span', undefined, String(path ?? '').split('.').pop()?.toLowerCase() || 'text'));
  const pre = el('pre', 'preview-code-pre');
  const code = el('code');
  for (const [index, line] of lines.entries()) {
    const row = el('span', 'preview-code-line');
    row.dataset.line = String(index + 1);
    const text = el('span', 'preview-line-text');
    appendHighlighted(text, line, previewLanguage(path));
    row.append(el('span', 'preview-line-number', String(index + 1)), text);
    code.append(row);
  }
  pre.append(code);
  wrap.append(banner, pre);
  return wrap;
}

function previewIsText(renderer) {
  return ['markdown', 'code', 'text', 'csv'].includes(renderer);
}

function previewIsImage(renderer) {
  return renderer === 'image';
}

async function loadPreview(tab, { force = false } = {}) {
  const sessionId = current?.session?.id;
  if (!tab || tab.kind !== 'preview' || !sessionId) return;
  if (!previewIsText(tab.renderer) && !previewIsImage(tab.renderer)) return;
  if (tab.loading) return;
  if (!force && tab.loadedPath === tab.path && (previewIsImage(tab.renderer) ? tab.image !== undefined : tab.content !== undefined)) return;
  tab.loading = true;
  tab.error = null;
  if (rightbarOpen) renderRightbar();
  try {
    if (previewIsImage(tab.renderer)) {
      const result = await api.filesImage({ sessionId, path: tab.path });
      tab.image = result.dataUrl;
      tab.imageMime = result.mime;
      tab.content = undefined;
    } else {
      const result = await api.filesRead({ sessionId, path: tab.path });
      tab.content = result.text;
      tab.truncated = result.truncated === true;
      tab.image = undefined;
    }
    tab.loadedPath = tab.path;
    tab.loading = false;
  } catch (error) {
    tab.loading = false;
    tab.error = error?.message ?? '无法读取文件';
  }
  if (rightbarOpen) renderRightbar();
}

function openPreviewForPath(path, title = null, target = {}) {
  if (!path) return null;
  const renderers = previewRenderers(path);
  const existing = Object.values(rightbarTabs).find(item => item.kind === 'preview' && item.path === path);
  const preferredRenderer = target.line && renderers.some(item => item.id === 'code') ? 'code' : existing?.renderer ?? renderers[0].id;
  const tab = openRightbarTab('preview', { path, title: title ?? String(path).split(/[\\/]/).pop() ?? '预览', renderer: preferredRenderer, renderers: existing?.renderers ?? renderers, content: existing?.content, image: existing?.image, error: existing?.error ?? null, loadedPath: existing?.loadedPath, truncated: existing?.truncated });
  tab.targetLine = Number(target.line) || null;
  tab.targetLineEnd = Number(target.lineEnd) || tab.targetLine;
  tab.targetKind = target.kind ?? null;
  // An explicit open is also the user's refresh action: re-read even when the
  // tab already holds content, so a changed file cannot show a stale cache.
  if (existing) tab.loadedPath = undefined;
  void loadPreview(tab);
  return tab;
}

function previewDiffFile(path) {
  const normalized = String(path ?? '').replace(/^\.\//, '');
  return (current?.diff?.files ?? []).find(file => file.path === normalized) ?? null;
}

function previewUnavailable(label, path) {
  const empty = el('div', 'right-empty');
  const mark = el('span', 'empty-icon'); mark.append(iconNode('file', { size: 48, stroke: 1.1 }));
  empty.append(mark, el('h3', undefined, `${label} 预览尚未接入`), el('p', undefined, '当前只读文件桥接未提供该格式的渲染能力，请用系统应用打开。'));
  const openHost = el('div', 'open-in-app-unpreviewable');
  empty.append(openHost);
  renderOpenInAppInto(openHost, path, 'file');
  return empty;
}

/* ------------------------------------------------------- full tool output */
// The card preview is the runtime's bounded projection. The full recorded
// result is read on demand from the session transcript; complete artifacts are
// served by the runtime from its own store. The renderer never names a path,
// and no page is loaded until the person opens or scrolls the viewer.
const toolOutputRequests = new Map(); // query_id -> {resolve, timer}
const toolOutputViews = new Map();    // "tabN" -> {active, parts: Map<key, part>}
const TOOL_OUTPUT_PAGE_BYTES = 64 * 1024;
const TOOL_OUTPUT_COPY_LIMIT = 8 * 1024 * 1024;

function toolOutputViewFor(tab) {
  let view = toolOutputViews.get(tab.id);
  if (!view) {
    view = { active: 'result', parts: new Map() };
    toolOutputViews.set(tab.id, view);
  }
  return view;
}

function toolOutputPartFor(view, key) {
  let part = view.parts.get(key);
  if (!part) {
    part = {
      key, text: '', total: 0, next: 0, hasMore: false, loading: false,
      started: false, error: null, unavailable: null, references: [], reduced: false,
      lost: false, label: '', generation: 0,
    };
    view.parts.set(key, part);
  }
  return part;
}

function toolOutputIndexFor(key) {
  return key === 'result' ? null : Number(key.slice('artifact:'.length));
}

function queryToolOutput(callId, index, offset, maxBytes = TOOL_OUTPUT_PAGE_BYTES) {
  const sessionId = current?.session?.id;
  if (!sessionId) return Promise.reject(new Error('没有选中的会话'));
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      toolOutputRequests.delete(queryId);
      reject(new Error('15 秒内没有收到 Runtime 结果'));
    }, 15000);
    toolOutputRequests.set(queryId, { resolve, timer });
    deliver({
      type: 'query_tool_output',
      session_id: sessionId,
      query_id: queryId,
      call_id: callId,
      ...(index === null ? {} : { index }),
      offset,
      max_bytes: maxBytes,
    }, undefined).catch(error => {
      const pending = toolOutputRequests.get(queryId);
      if (pending) { clearTimeout(pending.timer); toolOutputRequests.delete(queryId); }
      reject(error);
    });
  });
}

function openToolOutput(tool) {
  const tab = openRightbarTab('tool-output', {
    callId: tool.id, toolId: tool.id, title: `完整输出 · ${toolLabel(tool)}`,
  });
  if (!tab) return;
  const view = toolOutputViewFor(tab);
  if (!view.parts.has('result')) view.active = 'result';
  void loadToolOutput(tab, view.active === 'result' ? null : toolOutputIndexFor(view.active));
}

async function loadToolOutput(tab, index, { append = false } = {}) {
  if (!tab || tab.kind !== 'tool-output') return;
  const view = toolOutputViewFor(tab);
  const key = index === null ? 'result' : `artifact:${index}`;
  const part = toolOutputPartFor(view, key);
  if (part.loading) return;
  const generation = ++part.generation;
  part.loading = true;
  part.error = null;
  part.unavailable = null;
  part.started = true;
  if (!append) { part.text = ''; part.next = 0; part.hasMore = false; part.total = 0; }
  if (rightbarOpen) renderRightbar();
  try {
    const output = await queryToolOutput(tab.callId, index, append ? part.next : 0);
    if (part.generation !== generation) return;
    part.references = output.references ?? part.references;
    part.reduced = output.model_result_reduced === true;
    part.lost = output.full_output_lost === true;
    if (output.state === 'unavailable') {
      part.unavailable = output.unavailable ?? 'read_failed';
      part.error = toolOutputUnavailableLabel(part.unavailable);
      return;
    }
    part.label = output.label ?? part.label;
    part.text = append ? part.text + output.text : output.text;
    part.total = Number(output.total_bytes ?? 0);
    part.next = Number(output.next_offset ?? 0);
    part.hasMore = output.has_more === true;
  } catch (error) {
    if (part.generation === generation) part.error = error?.message ?? '读取完整输出失败';
  } finally {
    if (part.generation === generation) {
      part.loading = false;
      if (rightbarOpen) renderRightbar();
    }
  }
}

async function copyAllToolOutput(tab, index) {
  const view = toolOutputViewFor(tab);
  const key = index === null ? 'result' : `artifact:${index}`;
  const part = toolOutputPartFor(view, key);
  if (part.total > TOOL_OUTPUT_COPY_LIMIT) {
    toast('输出超过 8 MB；请分页查看后复制所需部分', { tone: 'warning', holdMs: 4000 });
    return;
  }
  let text = part.text;
  let offset = part.next;
  let more = part.hasMore;
  try {
    while (more) {
      const output = await queryToolOutput(tab.callId, index, offset);
      if (output.state !== 'available') throw new Error(toolOutputUnavailableLabel(output.unavailable));
      text += output.text;
      offset = output.next_offset;
      more = output.has_more === true;
    }
  } catch (error) {
    toast(`无法读取完整输出：${error.message}`, { tone: 'error', holdMs: 5000 });
    return;
  }
  const ok = await copyText(api, sanitizeOutputText(text), { quiet: true, showFailure: true });
  toast(ok ? '已复制完整输出' : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 1600 });
}

function toolOutputView(tab) {
  const tabView = toolOutputViewFor(tab);
  const key = tabView.active;
  const index = toolOutputIndexFor(key);
  const part = toolOutputPartFor(tabView, key);
  if (!part.started && !part.loading) {
    // First paint of a reopened tab: ask for page 0, never load the world.
    setTimeout(() => {
      if (rightbarTabs[tab.id] === tab) void loadToolOutput(tab, index);
    }, 0);
  }
  const wrap = el('div', 'tool-output-view');
  const head = el('div', 'tool-output-head');
  const partPicker = el('button', 'preview-renderer', part.label || (index === null ? '模型所见结果' : '完整输出'));
  partPicker.type = 'button';
  partPicker.setAttribute('aria-label', '选择输出片段');
  const referenceItems = part.references.map(reference => ({
    key: `artifact:${reference.index}`,
    label: toolOutputReferenceLabel(reference),
    checked: key === `artifact:${reference.index}`,
    onSelect: () => { tabView.active = `artifact:${reference.index}`; renderRightbar(); void loadToolOutput(tab, reference.index); },
  }));
  partPicker.addEventListener('click', () => openMenu({
    anchor: partPicker, width: 320,
    items: [
      { key: 'result', label: '模型所见结果', checked: key === 'result', onSelect: () => { tabView.active = 'result'; renderRightbar(); void loadToolOutput(tab, null); } },
      ...referenceItems,
    ].map(item => ({ label: item.label, checked: item.checked, onSelect: item.onSelect })),
  }));
  const copy = iconButton('copy', '复制已加载内容', { size: 15, tooltip: part.hasMore ? '复制已加载内容（未加载全部）' : '复制完整内容' });
  copy.disabled = !part.text;
  copy.addEventListener('click', async () => {
    const ok = await copyText(api, sanitizeOutputText(part.text), { quiet: true, showFailure: true });
    toast(ok ? (part.hasMore ? '已复制已加载内容' : '已复制完整内容') : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 1600 });
  });
  const copyAll = iconButton('archive', '复制全部', { size: 15, tooltip: '读取并复制全部内容' });
  copyAll.disabled = !part.hasMore && !part.text;
  copyAll.addEventListener('click', () => void copyAllToolOutput(tab, index));
  const reload = iconButton('refresh', '重新读取', { size: 15, tooltip: '重新读取' });
  reload.disabled = part.loading;
  reload.addEventListener('click', () => void loadToolOutput(tab, index));
  head.append(partPicker, copy, copyAll, reload);
  wrap.append(head);

  if (part.reduced && index === null) {
    wrap.append(el('div', 'tool-output-banner', '模型所见结果已被截断；完整输出在下方引用中。'));
  } else if (part.reduced && index !== null) {
    wrap.append(el('div', 'tool-output-banner', '这是 Runtime 保存的完整输出片段。'));
  }
  if (part.lost) {
    wrap.append(el('div', 'tool-output-banner lost', '原始输出没有保存完整，被省略的部分无法恢复。'));
  }
  const body = el('div', 'tool-output-body');
  if (part.loading && !part.text) body.append(el('div', 'review-status', '正在读取完整输出…'));
  else if (part.unavailable || (part.error && !part.text)) {
    const status = el('div', 'review-status error');
    status.append(el('span', undefined, part.error ?? '完整输出当前不可用。'));
    const retry = el('button', 'button secondary small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => void loadToolOutput(tab, index));
    status.append(retry);
    body.append(status);
  } else {
    const pre = el('pre', 'tool-output-pre');
    pre.textContent = sanitizeOutputText(part.text) || '（无输出）';
    body.append(pre);
    if (part.text && part.hasMore) {
      const more = el('div', 'tool-output-footer');
      more.append(el('span', 'tool-output-meta', `已加载 ${Math.ceil(part.text.length / 1024)} KB / 共 ${Math.ceil(part.total / 1024)} KB`));
      const load = el('button', 'button secondary small', '加载更多');
      load.type = 'button';
      load.disabled = part.loading;
      load.addEventListener('click', () => void loadToolOutput(tab, index, { append: true }));
      more.append(load);
      body.append(more);
    } else if (part.total > 0) {
      body.append(el('div', 'tool-output-meta', `共 ${Math.ceil(part.total / 1024)} KB`));
    }
  }
  wrap.append(body);
  if (part.references.length) {
    const refs = el('div', 'tool-output-references');
    refs.append(el('span', 'tool-output-refs-title', '完整输出引用'));
    for (const reference of part.references) {
      const chip = el('button', 'tool-output-ref');
      chip.type = 'button';
      chip.disabled = reference.available === false;
      chip.append(iconNode('terminal', { size: 13 }), el('span', undefined, toolOutputReferenceLabel(reference)));
      chip.addEventListener('click', () => {
        tabView.active = `artifact:${reference.index}`;
        renderRightbar();
        void loadToolOutput(tab, reference.index);
      });
      refs.append(chip);
    }
    wrap.append(refs);
  }
  return wrap;
}

async function referenceWorkspaceFile(path) {
  const sessionId = current?.session.id;
  if (!sessionId || !sessionFileRoot()) return;
  await action(async () => {
    const normalized = api.platform === 'win32' ? path.replaceAll('\\', '/') : path;
    const parent = normalized.slice(0, Math.max(0, normalized.lastIndexOf('/')));
    const listing = await api.filesList({ sessionId, path: parent });
    if (current?.session.id !== sessionId) return;
    if (!listing.entries.some(entry => entry.path === path && entry.kind === 'file' && !entry.external)) {
      throw new Error('无法确认此文件位于当前工作区，请从文件列表重新打开');
    }
    const input = $('message');
    const prefix = input.value && !input.value.endsWith('\n') ? '\n' : '';
    input.value += prefix + '工作区文件：' + JSON.stringify(path);
    input.dispatchEvent(new Event('input', { bubbles: true }));
    if (innerWidth < 1024) closeRightbar();
    input.focus();
  }, { onError: message => toast(message, { tone: 'error' }), clearGlobal: false });
}

function previewView(tab) {
  const view = el('div', 'preview-view');
  const path = tab.path ?? '';
  const renderers = tab.renderers?.length ? tab.renderers : previewRenderers(path);
  const selected = renderers.find(item => item.id === tab.renderer) ?? renderers[0];
  const toolbar = el('div', 'preview-toolbar');
  const pathNode = el('div', 'preview-path');
  if (path) {
    const last = path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
    pathNode.append(document.createTextNode(path.slice(0, path.length - last.length)), el('span', 'preview-path-name', last));
  } else pathNode.textContent = '未选择文件';
  pathNode.title = path;
  const renderer = el('button', 'preview-renderer', selected.label);
  renderer.type = 'button';
  renderer.setAttribute('aria-label', '打开方式');
  renderer.title = selected.label;
  renderer.addEventListener('click', () => openMenu({
    anchor: renderer, width: 180, align: 'end',
    items: renderers.map(item => ({ label: item.label, checked: item.id === selected.id, onSelect: () => { tab.renderer = item.id; persistRightbar(); renderRightbar(); void loadPreview(tab); } })),
  }));
  const wrap = iconButton('wrap', '自动换行', { size: 15, tooltip: tab.wrap ? '关闭自动换行' : '自动换行' });
  wrap.setAttribute('aria-pressed', String(!!tab.wrap));
  wrap.hidden = !previewIsText(selected.id) || selected.id === 'csv';
  wrap.addEventListener('click', () => { tab.wrap = !tab.wrap; persistRightbar(); renderRightbar(); });
  const copy = iconButton('copy', '复制文件内容', { size: 15, tooltip: '复制文件内容' });
  copy.disabled = !previewIsText(selected.id) || tab.content === undefined;
  copy.addEventListener('click', async () => {
    if (tab.content === undefined) return;
    const ok = await copyText(api, tab.content, { quiet: true, showFailure: true });
    toast(ok ? '已复制文件内容' : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 1600 });
  });
  const diffFile = previewDiffFile(path);
  const review = iconButton('diff', '查看本轮改动', { size: 15, tooltip: '查看本轮改动' });
  review.hidden = !diffFile;
  review.addEventListener('click', () => {
    const changes = openRightbarTab('changes');
    if (!changes) return;
    changes.selected = diffFile.path;
    persistRightbar();
    renderRightbar();
  });
  const reload = iconButton('refresh', '重新读取文件', { size: 15, tooltip: '重新读取文件' });
  reload.disabled = !previewIsText(selected.id) && !previewIsImage(selected.id);
  reload.addEventListener('click', () => void loadPreview(tab, { force: true }));
  const open = el('div', 'open-in-app-pane');
  const reference = iconButton('paperclip', '引用到消息', { size: 15, tooltip: '引用到消息' });
  reference.disabled = !path || !sessionFileRoot();
  reference.addEventListener('click', () => void referenceWorkspaceFile(path));
  toolbar.append(pathNode, renderer, wrap, copy, reference, review, reload, open);
  renderOpenInAppInto(open, path, 'file');
  const body = el('div', `preview-body${tab.wrap ? ' wrap' : ''}`);

  const loadingState = () => {
    if (!tab.loading && !tab.error) void loadPreview(tab);
    if (tab.error) {
      const status = el('div', 'review-status error');
      status.append(el('span', undefined, tab.error));
      const retry = el('button', 'button secondary small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => void loadPreview(tab, { force: true }));
      status.append(retry);
      return status;
    }
    return el('div', 'review-status', previewIsImage(selected.id) ? '正在读取图片…' : '正在读取文件…');
  };

  if (previewIsImage(selected.id)) {
    if (tab.loading || tab.image === undefined || tab.error) body.append(loadingState());
    else {
      const image = el('img', 'preview-image');
      image.src = tab.image;
      image.alt = path.split(/[\\/]/).filter(Boolean).at(-1) ?? '图片预览';
      image.addEventListener('error', () => {
        body.replaceChildren(el('div', 'review-status error', '图片无法解码或已损坏'));
      });
      const frame = el('div', 'preview-image-frame');
      frame.append(image, el('div', 'preview-image-meta', `${tab.imageMime ?? ''} · ${selected.label}`));
      body.append(frame);
    }
  } else if (!previewIsText(selected.id)) {
    body.append(previewUnavailable(selected.label, path));
  } else if (tab.loading || tab.content === undefined || tab.error) {
    body.append(loadingState());
  } else if (selected.id === 'markdown') {
    const markdown = el('div', 'markdown');
    renderMarkdown(markdown, tab.content, {
      onLink: openMessageLink,
      onImage: (placeholder, src) => {
        const reference = localFileReference(src);
        if (!reference || !current?.session?.id) return;
        api.filesImage({ sessionId: current.session.id, path: reference.path }).then(result => {
          const image = el('img', 'preview-md-image');
          image.src = result.dataUrl;
          image.alt = placeholder.dataset.alt ?? reference.path;
          placeholder.replaceWith(image);
        }).catch(() => {
          placeholder.textContent = `[图片无法加载：${placeholder.dataset.alt ?? reference.path}]`;
        });
      },
    });
    addCodeActions(markdown);
    body.append(markdown);
  } else if (selected.id === 'csv') body.append(previewCsvBody(tab.content, path));
  else if (selected.id === 'code') body.append(previewCodeBody(tab.content, path));
  else body.append(el('pre', undefined, tab.content));
  if (tab.truncated) body.append(el('div', 'preview-truncated', '文件超过 1 MiB，仅显示开头 1 MiB。'));

  if (tab.targetLine) {
    requestAnimationFrame(() => {
      const target = body.querySelector(`.preview-code-line[data-line="${tab.targetLine}"]`);
      if (!target) return;
      const end = Math.max(tab.targetLine, Math.min(tab.targetLineEnd ?? tab.targetLine, tab.targetLine + 200));
      for (let line = tab.targetLine; line <= end; line += 1) {
        body.querySelector(`.preview-code-line[data-line="${line}"]`)?.classList.add('target-line');
      }
      target.scrollIntoView({ block: 'center' });
    });
  }
  view.append(toolbar, body);
  return view;
}

function planView() {
  const steps = current?.plan?.steps ?? [];
  if (!steps.length) {
    const empty = el('div', 'right-empty');
    empty.append(el('h3', undefined, '暂无执行计划'), el('p', undefined, 'Agent 创建计划后，步骤会显示在这里。'));
    return empty;
  }
  const view = el('div', 'plan-view');
  const stateLabel = current?.plan?.state === 'completed' ? '（已完成）' : current?.plan?.state === 'interrupted' ? '（已中断）' : '';
  view.append(el('h2', 'plan-title', `计划${stateLabel}`));
  for (const step of steps) {
    const row = el('div', 'plan-step-row');
    row.dataset.planStatus = step.status;
    row.append(el('span', 'step-mark', { pending: '○', running: '●', done: '✓', failed: '✕', skipped: '–', abandoned: '⊘' }[step.status] ?? '?'));
    row.append(el('span', 'step-text', step.description), el('span', 'step-status', planStepLabel(step.status)));
    view.append(row);
  }
  return view;
}

function subagentView() {
  const children = current?.children ?? [];
  const view = el('div', 'subagent-list');
  if (!children.length) {
    const empty = el('div', 'right-empty');
    empty.append(el('h3', undefined, '暂无子智能体'), el('p', undefined, 'Agent 委派子任务后，这里会显示协作分工总览。'));
    view.append(empty);
  }
  for (const child of children) {
    const card = el('div', 'subagent-card');
    const name = child.nickname || child.title || child.id;
    const lineage = el('div', 'subagent-lineage');
    const root = el('button', 'subagent-lineage-crumb', '主会话');
    root.type = 'button';
    root.title = '回到主会话';
    root.addEventListener('click', () => { closeRightbar(); document.querySelector('#message')?.focus(); });
    lineage.append(root, iconNode('chevronRight', { size: 12 }), el('span', 'subagent-lineage-current', name));
    card.append(lineage);
    const head = el('button', 'subagent-head');
    head.type = 'button';
    head.setAttribute('aria-expanded', 'false');
    head.append(iconNode('bot', { size: 16 }), el('span', 'subagent-name', name));
    const state = childIsSettled(child) ? (child.ok === false ? '失败' : '已完成') : child.phase || '运行中';
    const badge = el('span', 'subagent-state', state);
    badge.dataset.status = childIsSettled(child) ? child.ok === false ? 'failed' : 'done' : 'running';
    head.append(badge);
    head.append(iconNode('chevronRight', { size: 12, className: 'subagent-expand' }));
    card.append(head);
    const detail = childIsSettled(child) ? child.role : child.phase || child.tool || child.preview || child.detail || child.role;
    if (detail) card.append(el('div', 'subagent-detail', String(detail)));
    if (child.input_tokens || child.output_tokens) {
      card.append(el('div', 'subagent-usage', `输入 ${child.input_tokens ?? 0} · 输出 ${child.output_tokens ?? 0}`));
    }
    const extra = el('div', 'subagent-extra');
    if (child.purpose) extra.append(el('div', 'subagent-purpose', String(child.purpose)));
    if (child.summary) {
      extra.append(el('strong', undefined, '结果摘要'), el('div', 'subagent-purpose', child.summary));
    }
    const readonly = el('div', 'subagent-readonly');
    readonly.setAttribute('role', 'status');
    readonly.append(
      el('strong', undefined, '主对话只读下钻'),
      el('span', undefined, '点击在主对话中查看委派事实；Runtime 未提供子会话输入接口。'),
    );
    extra.append(readonly);
    card.append(extra);
    head.addEventListener('click', () => { openAgentDrilldown(child); });
    view.append(card);
  }
  const binding = botNav.active();
  const group = binding?.group;
  if (group) {
    const section = el('section', 'collab-bot-members');
    section.append(el('h3', 'collab-bot-title', 'Bot 协作者'));
    for (const member of group.members ?? []) {
      const bot = botNav.bots().find(item => item.id === member);
      const name = botNav.memberName(member);
      const sid = group.sessions?.[member];
      const row = el('button', 'collab-bot-row');
      row.type = 'button';
      const [state, tone] = sid ? ['已绑定独立会话', 'done'] : ['尚无独立会话', 'warning'];
      row.append(iconNode('bot', { size: 15 }), el('span', 'collab-bot-name', name), el('span', 'collab-bot-state', state));
      row.dataset.tone = tone;
      row.disabled = !sid || !bot;
      if (sid && bot) {
        row.addEventListener('click', () => {
          void openBotSession(sid, group.workspace ?? current?.session.repository ?? null, {
            shortcut: true, valid: () => current?.session.id !== sid || true, kind: currentExecutionKind || 'project',
            source: botNav.source(), label: name, view: { selectedBot: bot.id, groupId: group.id },
          });
        });
      }
      section.append(row);
    }
    view.append(section);
  }
  return view;
}

/* ----------------------------------------------------------------- layout */

function layout() {
  const narrow = innerWidth < 1024;
  const sidebarOpen = narrow && document.body.classList.contains('sidebar-open');
  const sidebarCollapsed = narrow ? !sidebarOpen : wideSidebarCollapsed;
  document.body.classList.toggle('sidebar-collapsed', sidebarCollapsed);
  $('sidebar').inert = sidebarCollapsed;
  $('sidebar').setAttribute('aria-hidden', String(sidebarCollapsed));
  const sidebarWidth = sidebarCollapsed ? 0 : 280;
  $('leading-seat').hidden = !sidebarCollapsed;
  const available = innerWidth - sidebarWidth - 400;
  const overlay = innerWidth < 768 || available < 300;
  document.body.classList.toggle('rightbar-overlay', overlay && rightbarOpen && !rightbarExpanded);
  const preferredWidth = Math.max(300, rightbarWidth ?? Math.round(innerWidth * 0.45));
  const renderedWidth = overlay ? innerWidth : Math.max(300, Math.min(preferredWidth, Math.min(available, Math.round(innerWidth * 0.7))));
  renderedRightWidth = rightbarOpen ? renderedWidth : 0;
  root.style.setProperty('--right-width', `${overlay && rightbarOpen ? innerWidth : renderedWidth}px`);
  $('right-resize').hidden = !rightbarOpen || overlay || rightbarExpanded;
  $('rightbar').hidden = !rightbarOpen;
  const nextMode = nextSummaryMode();
  if (nextMode !== summaryMode) renderSummary();
  else updateSummaryButtons();
  const mainWidth = $('main').clientWidth;
  const chatWidth = Math.round(Math.min(920, Math.max(320, Math.min(Math.max(680, mainWidth * 0.64), mainWidth - 32))));
  root.style.setProperty('--chat-width', `${chatWidth}px`);
  positionContextOverview();
  scheduleBrowserSurface();
}

function closeNarrowSidebar() {
  if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
  layout();
}

/* --------------------------------------------------------------- settings */

function openSettings(section = 'general') {
  settingsSection = section;
  if (section === 'models') void refreshProviders({ quiet: true });
  if (section === 'search') { searchForm = null; searchSaveNote = null; void refreshSearchSettings(); }
  if (section === 'storage') openStorageSettings();
  if (section === 'presets') {
    void refreshThinkingSettings();
    void refreshBrowserSettings();
    requestSkills({ quiet: true });
  }
  if (section === 'mcp') openMcpPage();
  else stopMcpPolling();
  renderSettings();
  if (!$('settings-dialog').open) $('settings-dialog').showModal();
  $('settings-nav-list').querySelector('[aria-current="page"]')?.focus();
  if (section === 'general' && updateState.phase === 'idle') checkForUpdate();
  scheduleBrowserSurface();
}
function closeSettings() {
  stopMcpPolling();
  $('settings-dialog').close();
  $('settings-content').dataset.section = '';
  settingsRuntimeProbe = null;
  expandedProviders.clear();
  scheduleBrowserSurface();
}

function settingRow(label, desc, control, extra = null) {
  const row = el('div', 'setting-row');
  const copy = el('div', 'setting-copy');
  copy.append(el('div', 'setting-label', label));
  if (desc) copy.append(el('div', 'setting-desc', desc));
  row.append(copy);
  const wrap = el('div', 'setting-control');
  wrap.append(control);
  if (extra) wrap.append(extra);
  row.append(wrap);
  return row;
}

function menuControl(value, options, onChange, { disabled = false, label = '' } = {}) {
  const button = el('button', 'select-button');
  button.type = 'button';
  button.disabled = disabled;
  button.setAttribute('aria-label', label);
  button.setAttribute('aria-haspopup', 'menu');
  const currentOption = options.find(option => option.value === value) ?? options[0];
  const displayValue = el('span', undefined, currentOption?.label ?? '');
  button.append(displayValue, iconNode('chevronDown', { size: 14, className: 'select-chevron' }));
  button.addEventListener('click', () => openMenu({
    anchor: button, align: 'end', width: 260,
    items: options.map(option => ({
      label: option.label, checked: option.value === value, disabled: option.disabled,
      badge: option.badge, onSelect: () => {
        value = option.value;
        displayValue.textContent = option.label;
        onChange(value);
        if (!button.isConnected) {
          $('settings-content').querySelector(`.select-button[aria-label="${CSS.escape(label)}"]`)?.focus({ preventScroll: true });
        }
      },
    })),
  }));
  return button;
}

function switchControl(checked, onChange, { disabled = false, label = '' } = {}) {
  const wrap = el('label', 'switch');
  const input = el('input');
  input.type = 'checkbox';
  input.checked = checked;
  input.disabled = disabled;
  if (label) input.setAttribute('aria-label', label);
  input.addEventListener('change', () => {
    onChange(input.checked);
    if (!input.isConnected && label) {
      $('settings-content').querySelector(`.switch input[aria-label="${CSS.escape(label)}"]`)?.focus({ preventScroll: true });
    }
  });
  wrap.append(input, el('span', 'switch-track'));
  return wrap;
}

function settingsNav() {
  const nav = $('settings-nav-list');
  if (nav.childElementCount) {
    for (const button of nav.children) {
      const current = button.dataset.section === settingsSection;
      button.setAttribute('aria-current', current ? 'page' : 'false');
      if (current) button.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
    return;
  }
  for (const [id, label, icon] of [
    ['general', '通用设置', 'settings'], ['models', '模型与 Provider', 'layers'],
    ['search', '搜索', 'search'],
    ['budget', '资源预算', 'sliders'],
    ['storage', '存储管理', 'archive'],
    ['mcp', 'MCP 服务', 'plugins'],
    ['presets', 'Agent 与技能', 'bot'],
  ]) {
    const button = el('button');
    button.type = 'button';
    button.dataset.section = id;
    button.setAttribute('aria-current', settingsSection === id ? 'page' : 'false');
    button.append(iconNode(icon, { size: 16 }), el('span', undefined, label));
    button.addEventListener('click', () => {
      const enteringModels = id === 'models' && settingsSection !== id;
      settingsSection = id;
      if (enteringModels) void refreshProviders({ quiet: true });
      if (id === 'mcp') openMcpPage();
      else stopMcpPolling();
      if (id === 'search') { searchForm = null; searchSaveNote = null; void refreshSearchSettings(); }
      if (id === 'budget') { budgetForm = null; budgetSettingsView = null; budgetNote = null; void refreshBudgetSettings(); }
      if (id === 'storage') openStorageSettings();
      if (id === 'presets') {
        agentOptionsForm = null; agentOptionsNote = null;
        void refreshAgentOptions();
        requestSkills({ quiet: true });
      }
      renderSettings();
    });
    nav.append(button);
  }
  nav.querySelector('[aria-current="page"]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
}

function renderSettings() {
  settingsNav();
  const content = $('settings-content');
  const sameSection = content.dataset.section === settingsSection;
  const priorScroll = content.scrollTop;
  content.replaceChildren();
  content.dataset.section = settingsSection;
  if (settingsSection === 'general') renderGeneralSettings(content);
  else if (settingsSection === 'models') renderModelSettings(content);
  else if (settingsSection === 'search') renderSearchSettings(content);
  else if (settingsSection === 'budget') renderBudgetSettings(content);
  else if (settingsSection === 'storage') renderStorageSettings(content);
  else if (settingsSection === 'mcp') renderMcpSettings(content);
  else renderPresetSettings(content);
  content.scrollTop = sameSection ? priorScroll : 0;
}

function themeCards() {
  const group = el('div', 'theme-cards');
  group.setAttribute('role', 'radiogroup');
  group.setAttribute('aria-label', '外观');
  for (const [value, label, icon] of [['light', '浅色', 'sun'], ['dark', '深色', 'moon'], ['system', '跟随系统', 'monitor']]) {
    const button = el('button', 'theme-card');
    button.type = 'button';
    button.setAttribute('role', 'radio');
    button.setAttribute('aria-checked', String(settings.theme === value));
    button.tabIndex = settings.theme === value ? 0 : -1;
    button.append(iconNode(icon, { size: 16 }), el('span', undefined, label));
    button.addEventListener('click', () => {
      settings.theme = value;
      saveSettings();
      applyTheme();
      for (const choice of group.children) {
        choice.setAttribute('aria-checked', String(choice === button));
        choice.tabIndex = choice === button ? 0 : -1;
      }
    });
    group.append(button);
  }
  group.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
    const choices = [...group.children];
    const index = choices.indexOf(event.target);
    if (index < 0) return;
    event.preventDefault();
    const offset = ['ArrowLeft', 'ArrowUp'].includes(event.key) ? -1 : 1;
    const next = choices[(index + offset + choices.length) % choices.length];
    next.focus();
    next.click();
  });
  return group;
}

function fontSizeControl(value, min, max, onChange, { expander = false } = {}) {
  const wrap = el('div', 'font-size-control');
  const stepper = el('div', 'font-stepper');
  const displayValue = el('span', 'font-stepper-value', String(value));
  stepper.append(displayValue);
  const arrows = el('div', 'font-stepper-arrows');
  const up = el('button', 'font-stepper-arrow');
  up.type = 'button';
  up.setAttribute('aria-label', '增大字号');
  up.disabled = value >= max;
  up.append(iconNode('chevronUp', { size: 9 }));
  const down = el('button', 'font-stepper-arrow');
  down.type = 'button';
  down.setAttribute('aria-label', '减小字号');
  down.disabled = value <= min;
  down.append(iconNode('chevronDown', { size: 9 }));
  const adjust = (delta, source, other) => {
    value = Math.min(max, Math.max(min, value + delta));
    displayValue.textContent = String(value);
    const hadFocus = source === document.activeElement;
    up.disabled = value >= max;
    down.disabled = value <= min;
    if (hadFocus && source.disabled) other.focus({ preventScroll: true });
    onChange(value);
  };
  up.addEventListener('click', () => adjust(1, up, down));
  down.addEventListener('click', () => adjust(-1, down, up));
  arrows.append(up, down);
  stepper.append(arrows);
  wrap.append(stepper, el('span', 'font-size-unit', 'px'));
  if (expander) {
    const toggle = iconButton('chevronDown', '更多字体设置', { size: 12, className: 'font-expander', tooltip: '更多字体设置' });
    toggle.setAttribute('aria-expanded', String(fontSettingsOpen));
    if (fontSettingsOpen) toggle.classList.add('open');
    toggle.addEventListener('click', () => {
      fontSettingsOpen = !fontSettingsOpen;
      renderSettings();
      $('settings-content').querySelector('.font-expander')?.focus({ preventScroll: true });
    });
    wrap.append(toggle);
  }
  return wrap;
}

function fontFamilyControl(value, onChange, label) {
  const input = el('input', 'settings-input');
  input.value = value ?? '';
  input.placeholder = '默认';
  input.maxLength = 200;
  input.setAttribute('aria-label', label);
  let committed = value ?? '';
  const commit = () => {
    if (input.value === committed) return;
    committed = input.value;
    onChange(input.value);
  };
  input.addEventListener('change', commit);
  input.addEventListener('blur', commit);
  input.addEventListener('keydown', event => {
    if (event.key === 'Enter') { event.preventDefault(); commit(); input.blur(); }
  });
  return input;
}

let updateState = { phase: 'idle' };

function checkForUpdate() {
  if (sideMode) return;
  if (updateState.phase === 'checking') return;
  updateState = { phase: 'checking' };
  paintUpdateControl();
  api.checkUpdate().then(result => {
    updateState = result.available ? { phase: 'available', ...result } : { phase: 'current', ...result };
    paintUpdateControl();
  }).catch(() => {
    updateState = { phase: 'failed' };
    paintUpdateControl();
  });
}

function paintUpdateControl() {
  const badge = $('sidebar-update');
  badge.hidden = updateState.phase !== 'available';
  if (!badge.hidden) {
    badge.replaceChildren(iconNode('download', { size: 13 }), el('span', undefined, '新版本'));
    badge.dataset.tooltip = `发现 v${updateState.latest}，查看更新`;
  }
  const row = $('settings-dialog').open && $('settings-content').querySelector('.desktop-update-indicator');
  if (!row) return;
  const hadFocus = row.contains(document.activeElement);
  row.replaceChildren(...updateControl().children);
  if (hadFocus) (row.querySelector('button') ?? row).focus({ preventScroll: true });
}

function updateControl() {
  const wrap = el('div', 'desktop-update-indicator');
  wrap.tabIndex = -1;
  wrap.setAttribute('aria-live', 'polite');
  if (updateState.phase === 'checking') {
    wrap.append(el('span', 'desktop-update-spinner'), el('span', 'desktop-update-label', '正在检查更新…'));
    return wrap;
  }
  if (updateState.phase === 'available') {
    wrap.append(iconNode('download', { size: 14 }), el('span', 'desktop-update-label', `新版本：v${updateState.latest}`));
    const view = el('button', 'button ghost small', '查看');
    view.type = 'button';
    view.title = `当前 v${updateState.current}；安装请运行 leveler update`;
    view.addEventListener('click', () => action(() => api.openExternal('https://github.com/dengmengmian/CodeLeveler/releases')));
    wrap.append(view);
    return wrap;
  }
  if (updateState.phase === 'current') {
    wrap.append(iconNode('check', { size: 14 }), el('span', 'desktop-update-label', `已是最新 · v${updateState.latest}`));
    const again = el('button', 'button ghost small', '重新检查');
    again.type = 'button';
    again.addEventListener('click', checkForUpdate);
    wrap.append(again);
    return wrap;
  }
  if (updateState.phase === 'failed') {
    wrap.append(el('span', 'desktop-update-dot'), el('span', 'desktop-update-label', '检查更新失败'));
    const retry = el('button', 'button ghost small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', checkForUpdate);
    wrap.append(retry);
    return wrap;
  }
  const check = el('button', 'button ghost small', '检查更新');
  check.type = 'button';
  check.addEventListener('click', checkForUpdate);
  wrap.append(check);
  return wrap;
}

function settingsBlock(title) {
  const block = el('section', 'settings-block');
  block.append(el('h3', 'settings-block-title', title));
  return block;
}

const STORAGE_CATEGORY_LABELS = {
  sessions: '会话和执行记录', media: '附件', artifacts: '工具产物', cache: '缓存',
  logs: '日志', memory: '长期记忆', other: '其他应用数据',
};
let storageUsage = null;
let storagePhase = 'idle';
let storageNotice = null;
let managedWorkspaceBase = null;
let managedWorkspacePending = false;
let managedWorkspaceError = null;
let storageOverviewSessions = null;
let storageSessions = null;
let storageSessionsLoading = false;
let storageSessionsError = false;
let storageSessionRequest = 0;
let storageSessionSearchTimer = null;
let storageSessionSearchComposing = false;
let storageSessionView = 'overview';
let storageSessionRequestedPage = 1;
let storageOverviewScroll = 0;
let storageSessionFilters = { sort: 'size', query: '', archive: 'all', workspace: null };
let storageSessionAction = null;
let storageSessionNotice = null;
const storageSelectedSessions = new Map();
const STORAGE_OVERVIEW_PAGE_SIZE = 5;
const STORAGE_SESSIONS_PAGE_SIZE = 20;

function storageSize(bytes) {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${bytes.toLocaleString('zh-CN', { maximumFractionDigits: 1 })} ${units[unit]}`;
}

function paintStorageSettings() {
  if (!$('settings-dialog').open || settingsSection !== 'storage') return;
  const active = document.activeElement;
  const control = active?.dataset.storageControl;
  if (control === 'session-search' && storageSessionSearchComposing) return;
  storageSessionSearchComposing = false;
  const selection = control === 'session-search'
    ? [active.selectionStart, active.selectionEnd, active.selectionDirection] : null;
  renderSettings();
  if (!control) return;
  const content = $('settings-content');
  const replacement = content.querySelector(`[data-storage-control="${CSS.escape(control)}"]:enabled`);
  const pageFallback = (control === 'next-page' || control === 'previous-page')
    ? content.querySelector('[data-storage-control="previous-page"]:enabled, [data-storage-control="next-page"]:enabled')
      ?? content.querySelector('[data-storage-control="session-search"]:enabled')
    : null;
  (replacement ?? pageFallback ?? $('settings-nav-list').querySelector('[aria-current="page"]'))?.focus({ preventScroll: true });
  if (selection && replacement) replacement.setSelectionRange(...selection);
}

async function refreshStorageUsage() {
  if (storagePhase === 'loading' || storagePhase === 'cleaning') return;
  storagePhase = 'loading';
  paintStorageSettings();
  try {
    storageUsage = await api.storageUsage();
    storagePhase = 'ready';
  } catch {
    storageUsage = null;
    storagePhase = 'error';
  }
  paintStorageSettings();
}

async function cleanStorage() {
  if (storagePhase !== 'ready' || !storageUsage?.preview_id || !storageUsage.reclaimable_entries) return;
  storagePhase = 'cleaning';
  storageNotice = null;
  paintStorageSettings();
  try {
    const result = await api.cleanSafeStorage(storageUsage.preview_id);
    const notes = [`已释放 ${storageSize(result.freed_bytes)}。`];
    const removedFiles = result.removed_entries - (result.compacted_entries ?? 0);
    if (removedFiles > 0) notes.push(`清理 ${removedFiles} 项。`);
    if (result.compacted_entries) notes.push(`整理 ${result.compacted_entries} 个数据库。`);
    if (result.skipped_entries) notes.push(`跳过 ${result.skipped_entries} 项。`);
    if (result.failed_entries) notes.push(`${result.failed_entries} 项清理失败。`);
    storageNotice = { text: notes.join(' '), error: result.failed_entries > 0 };
  } catch {
    storageNotice = { text: '无法确认本次清理结果。请查看刷新后的占用。', error: true };
  }
  storagePhase = 'idle';
  await refreshStorageUsage();
}

async function updateManagedWorkspaceBase(method) {
  if (managedWorkspacePending) return;
  managedWorkspacePending = true;
  managedWorkspaceError = null;
  paintStorageSettings();
  try {
    const value = await api[method]();
    if (typeof value?.path === 'string') managedWorkspaceBase = value;
  } catch {
    if (method === 'getManagedWorkspaceBase') managedWorkspaceBase = null;
    managedWorkspaceError = method === 'openManagedWorkspaceBase'
      ? '无法打开工作目录，请确认文件夹可访问。'
      : '无法读取或保存工作目录位置，请重试。';
  }
  managedWorkspacePending = false;
  paintStorageSettings();
}

function openStorageSettings() {
  storageSessionView = 'overview';
  storageOverviewScroll = 0;
  storageSessionSearchComposing = false;
  storageSessions = null;
  storageSelectedSessions.clear();
  storageSessionNotice = null;
  void refreshStorageUsage();
  void refreshStorageSessions();
  void updateManagedWorkspaceBase('getManagedWorkspaceBase');
}

function refreshStorageSettings() {
  void refreshStorageUsage();
  void refreshStorageSessions({ refresh: true });
}

function storageSessionKey(task) { return JSON.stringify([task.source_id, task.id]); }

async function refreshStorageSessions({ page = 1, refresh = false } = {}) {
  clearTimeout(storageSessionSearchTimer);
  storageSessionSearchTimer = null;
  const request = ++storageSessionRequest;
  const overview = storageSessionView === 'overview';
  const filters = overview ? { sort: 'size', query: '', archive: 'all', workspace: null } : storageSessionFilters;
  const requestedPage = overview ? 1 : page;
  storageSessionRequestedPage = requestedPage;
  storageSessionsLoading = true;
  storageSessionsError = false;
  paintStorageSettings();
  try {
    const result = await api.storageSessions({
      page: requestedPage,
      page_size: overview ? STORAGE_OVERVIEW_PAGE_SIZE : STORAGE_SESSIONS_PAGE_SIZE, ...filters, refresh,
    });
    if (request !== storageSessionRequest) return;
    if (overview) storageOverviewSessions = result;
    else storageSessions = result;
    for (const task of result.sessions) {
      const key = storageSessionKey(task);
      if (!storageSelectedSessions.has(key)) continue;
      if (task.active) storageSelectedSessions.delete(key);
      else storageSelectedSessions.set(key, task);
    }
  } catch {
    if (request !== storageSessionRequest) return;
    storageSessionsError = true;
  }
  storageSessionsLoading = false;
  paintStorageSettings();
}

function changeStorageSessionView(view) {
  const content = $('settings-content');
  if (view === 'all') storageOverviewScroll = content.scrollTop;
  storageSessionView = view;
  storageSessionFilters = { sort: 'size', query: '', archive: 'all', workspace: null };
  storageSessionNotice = null;
  storageSessions = null;
  storageSelectedSessions.clear();
  void refreshStorageSessions();
  content.scrollTop = view === 'all' ? 0 : storageOverviewScroll;
  content.querySelector(`[data-storage-control="${view === 'all' ? 'session-search' : 'manage-all'}"]`)?.focus({ preventScroll: true });
}

function setStorageSessionFilter(filter, value) {
  if (storageSessionFilters[filter] === value) return;
  storageSessionFilters = { ...storageSessionFilters, [filter]: value };
  if (filter !== 'sort') storageSelectedSessions.clear();
  storageSessionNotice = null;
  void refreshStorageSessions();
}

function scheduleStorageSessionSearch(query) {
  if (storageSessionFilters.query === query) return;
  storageSessionFilters = { ...storageSessionFilters, query };
  storageSelectedSessions.clear();
  storageSessionNotice = null;
  // Ignore a response for the previous query immediately, including during the debounce.
  storageSessionRequest += 1;
  clearTimeout(storageSessionSearchTimer);
  storageSessionSearchTimer = setTimeout(() => { void refreshStorageSessions(); }, 180);
}

async function exportStorageSession(task) {
  if (storageSessionAction || storageSessionsLoading || storageSessionSearchTimer !== null) return;
  storageSessionAction = 'export';
  storageSessionNotice = null;
  paintStorageSettings();
  try {
    const result = await api.exportStoredConversation({ id: task.id, source_id: task.source_id });
    if (result.status === 'exported') storageSessionNotice = { text: '对话文本已导出。' };
    if (result.status === 'unknown') storageSessionNotice = { text: '未收到导出确认，请检查所选位置。', error: true };
  } catch {
    storageSessionNotice = { text: '无法导出。请确认会话有对话文本，并选择一个新文件名。', error: true };
  }
  storageSessionAction = null;
  paintStorageSettings();
}

async function deleteSelectedStorageSessions() {
  if (storageSessionAction || storageSessionsLoading || storageSessionsError || storageSessionSearchTimer !== null || loading || uncertain || !storageSessions) return;
  const selected = [...storageSelectedSessions.values()];
  const page = storageSessions.page;
  if (!selected.length) return;
  storageSessionAction = 'confirm';
  const confirmed = await confirmDialog({
    title: '删除选中的会话？',
    body: `将永久删除 ${selected.length} 个会话的记录和附件。导出仅包含当前保留的文本，已压缩内容可能只有摘要。工作文件会保留。`,
    confirm: '删除会话', danger: true,
  });
  if (!confirmed || loading || uncertain) {
    storageSessionAction = null;
    $('settings-content').querySelector('[data-storage-control="delete-selected"]:enabled')?.focus({ preventScroll: true });
    return;
  }
  storageSessionAction = 'delete';
  storageSessionNotice = null;
  paintStorageSettings();
  let deleted = 0;
  let unknown = 0;
  let failed = 0;
  for (const task of selected) {
    try {
      if (await removeStoredTask(task)) {
        storageSelectedSessions.delete(storageSessionKey(task));
        deleted += 1;
      } else {
        unknown += 1;
      }
    } catch {
      failed += 1;
    }
  }
  const summary = [`已删除 ${deleted} 个会话。`];
  if (failed) summary.push(`${failed} 个删除失败。`);
  if (unknown) summary.push(`${unknown} 个未收到删除确认。`);
  storageSessionNotice = { text: summary.join(' '), error: failed + unknown > 0 };
  await Promise.allSettled([refreshTasks(), refreshStorageSessions({ page, refresh: true }), refreshStorageUsage()]);
  storageSessionAction = null;
  paintStorageSettings();
}

function storageButton(id, label, onClick, { primary = false, disabled = false } = {}) {
  const button = el('button', primary ? 'button primary' : 'button secondary', label);
  button.type = 'button';
  button.dataset.storageControl = id;
  button.disabled = disabled;
  button.addEventListener('click', onClick);
  return button;
}

function renderStorageSessionStatus(block, sessions) {
  if (storageSessionView === 'all' && storageSessionNotice) {
    const result = el('p', `settings-note ${storageSessionNotice.error ? 'settings-error' : 'settings-success'}`, storageSessionNotice.text);
    result.setAttribute('role', 'status');
    block.append(result);
  }
  if (storageSessionsLoading) {
    if (storageSessionView === 'overview' || !sessions?.total) {
      const status = el('p', 'settings-note', '正在读取会话…');
      status.setAttribute('role', 'status');
      block.append(status);
    }
  } else if (storageSessionsError) {
    const status = el('p', 'settings-note settings-error', '无法读取会话占用。');
    status.setAttribute('role', 'status');
    block.append(status);
  } else if (sessions?.incomplete) {
    block.append(el('p', 'settings-note', '部分会话来源未能读取。'));
  }
}

function renderStorageSessionOverview(content) {
  const block = settingsBlock('会话管理');
  const heading = el('div', 'storage-session-overview-head');
  heading.append(block.firstElementChild, storageButton('manage-all', '管理全部会话', () => changeStorageSessionView('all')));
  block.append(heading);
  renderStorageSessionStatus(block, storageOverviewSessions);
  if (storageOverviewSessions?.sessions.length) {
    block.append(el('p', 'settings-lead', `占用最大的 ${storageOverviewSessions.sessions.length} 个会话（估算）`));
    for (const task of storageOverviewSessions.sessions) {
      const row = el('div', 'storage-session-row storage-session-preview');
      const title = botSessionTitle(task.title) || '未命名会话';
      const copy = el('div', 'setting-copy');
      const label = el('div', 'setting-label', title);
      label.title = title;
      copy.append(label, el('div', 'setting-desc', formatDateTime(task.updated_at)));
      row.append(copy, el('span', 'storage-size', task.logical_bytes == null ? '占用未知' : storageSize(task.logical_bytes)));
      block.append(row);
    }
  } else if (!storageSessionsLoading && !storageSessionsError) {
    block.append(el('p', 'settings-note', '没有可管理的会话。'));
  }
  content.append(block);
}

function renderStorageSessionSearch(disabled) {
  const search = el('input', 'settings-input storage-session-search');
  search.type = 'text';
  search.maxLength = 512;
  search.value = storageSessionFilters.query;
  search.placeholder = '搜索会话标题、ID 或项目路径';
  search.setAttribute('aria-label', '搜索会话');
  search.dataset.storageControl = 'session-search';
  search.disabled = disabled;
  search.addEventListener('compositionstart', () => { storageSessionSearchComposing = true; });
  search.addEventListener('compositionend', () => {
    storageSessionSearchComposing = false;
    if (search.value === storageSessionFilters.query) paintStorageSettings();
    else scheduleStorageSessionSearch(search.value);
  });
  search.addEventListener('input', event => {
    if (!event.isComposing) scheduleStorageSessionSearch(search.value);
  });
  return search;
}

function renderStorageSessionPagination({ page, page_size: pageSize, total, sessions }) {
  const start = (page - 1) * pageSize + 1;
  const end = start + sessions.length - 1;
  const pagination = el('div', 'storage-session-pagination');
  const summary = el('span', 'settings-note', storageSessionsLoading ? '正在读取会话…' : `第 ${start}–${end} 条，共 ${total} 条`);
  summary.setAttribute('role', 'status');
  pagination.append(summary);
  for (const [id, label, target, atBoundary] of [
    ['previous-page', '上一页', page - 1, page <= 1],
    ['next-page', '下一页', page + 1, end >= total],
  ]) {
    const button = storageButton(id, label, () => {
      if (storageSessionsLoading || storageSessionSearchTimer !== null || storageSessionAction) return;
      void refreshStorageSessions({ page: target });
    }, { disabled: atBoundary || storageSessionAction !== null });
    if (storageSessionsLoading && !button.disabled) button.setAttribute('aria-disabled', 'true');
    pagination.append(button);
  }
  return pagination;
}

function renderStorageSessions(content) {
  const head = el('div', 'settings-page-head');
  const busy = storageSessionAction !== null;
  head.append(el('h2', undefined, '全部会话'),
    storageButton('storage-overview', '返回存储管理', () => changeStorageSessionView('overview'), { disabled: busy }));
  content.append(head);
  const block = el('section', 'settings-block');
  block.setAttribute('aria-label', '会话管理');
  const actions = el('div', 'storage-session-actions');
  const facets = storageSessions ?? storageOverviewSessions;
  const projects = [{ value: null, label: '全部项目' }];
  if (facets?.has_no_workspace) projects.push({ value: '', label: '无项目' });
  for (const project of facets?.projects ?? []) projects.push({ value: project, label: project });
  // Retain the selected filter if a reload removes the last session in that project.
  if (!projects.some(option => option.value === storageSessionFilters.workspace)) {
    const value = storageSessionFilters.workspace;
    projects.push({ value, label: value || '无项目' });
  }
  for (const [filter, label, options] of [
    ['workspace', '项目筛选', projects],
    ['archive', '归档状态', [{ value: 'all', label: '全部状态' }, { value: 'unarchived', label: '未归档' }, { value: 'archived', label: '已归档' }]],
    ['sort', '会话排序', [{ value: 'size', label: '占用从大到小' }, { value: 'recent', label: '最近使用优先' }]],
  ]) {
    const control = menuControl(storageSessionFilters[filter], options, value => setStorageSessionFilter(filter, value), { label, disabled: busy });
    control.dataset.storageControl = `filter-${filter}`;
    actions.append(control);
  }
  const unavailable = storageSessionsLoading || storageSessionsError || busy || storageSessionSearchTimer !== null;
  const count = storageSelectedSessions.size;
  actions.append(storageButton('delete-selected', count ? `删除选中会话 (${count})` : '删除选中会话', () => {
    void deleteSelectedStorageSessions();
  }, { disabled: unavailable || !count || loading || uncertain }));
  block.append(renderStorageSessionSearch(busy), actions,
    el('p', 'settings-lead', '会话大小按记录估算。Markdown 导出当前保留的文本，已压缩内容可能只有摘要。附件需要单独保存。'));
  content.append(block);
  renderStorageSessionStatus(block, storageSessions);
  if (storageSessionsError) {
    block.append(storageButton('retry-sessions', '重新读取会话', () => {
      void refreshStorageSessions({ page: storageSessionRequestedPage, refresh: true });
    }, { disabled: busy }));
    return;
  }
  if (storageSessions?.total) block.append(renderStorageSessionPagination(storageSessions));
  if (storageSessionsLoading || !storageSessions) return;
  const { sessions } = storageSessions;
  if (!sessions.length) block.append(el('p', 'settings-note', '没有符合条件的会话。'));

  for (const [index, task] of sessions.entries()) {
    const key = storageSessionKey(task);
    const title = botSessionTitle(task.title) || '未命名会话';
    const size = task.logical_bytes == null ? '占用未知' : `约 ${storageSize(task.logical_bytes)}`;
    const details = [size, formatDateTime(task.updated_at), task.primary_workspace ? workspaceDisplayName(task.primary_workspace) : '',
      task.archived_at ? '已归档' : '', task.active ? '运行或等待中' : ''].filter(Boolean);
    const exportButton = storageButton(`export-${index}`, '导出当前文本', () => { void exportStorageSession(task); }, { disabled: unavailable });
    const row = el('div', 'storage-session-row');
    const checkbox = el('input');
    checkbox.type = 'checkbox';
    checkbox.checked = storageSelectedSessions.has(key);
    checkbox.disabled = unavailable || task.active;
    checkbox.dataset.storageControl = `select-${index}`;
    checkbox.setAttribute('aria-label', `选中会话：${title}`);
    checkbox.addEventListener('change', () => {
      if (checkbox.checked) storageSelectedSessions.set(key, task);
      else storageSelectedSessions.delete(key);
      paintStorageSettings();
    });
    row.append(checkbox, settingRow(title, details.join(' · '), exportButton));
    block.append(row);
  }
}

function renderStorageSettings(content) {
  if (storageSessionView === 'all') {
    renderStorageSessions(content);
    return;
  }
  const busy = storagePhase === 'loading' || storagePhase === 'cleaning';
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '存储管理'), storageButton('refresh', '刷新占用', refreshStorageSettings,
    { disabled: busy || storageSessionsLoading || !!storageSessionAction }));
  content.append(head);

  const status = el('p', `settings-note${storagePhase === 'error' || storageNotice?.error ? ' settings-error' : ''}`);
  status.setAttribute('role', 'status');
  if (storagePhase === 'error') status.textContent = '无法读取本机占用，请刷新重试。';
  else if (storagePhase === 'loading') status.textContent = '正在统计占用…';
  else if (storagePhase === 'cleaning') status.textContent = '正在安全清理…';
  if (status.textContent) content.append(status);
  if (storageNotice && !busy) {
    const result = el('p', `settings-note ${storageNotice.error ? 'settings-error' : 'settings-success'}`, storageNotice.text);
    result.setAttribute('role', 'status');
    content.append(result);
  }
  const knowledgeStorage = settingsBlock('知识空间');
  const paths = el('button', 'settings-shortcut-button', '配置存储路径');
  paths.type = 'button';
  paths.addEventListener('click', () => action(() => api.openMindspace({ settings: true })));
  knowledgeStorage.append(settingRow('本地存储', '在知识空间中查看或更换笔记、资料和状态目录', paths));

  content.append(knowledgeStorage);
  renderStorageSessionOverview(content);
  if (storageUsage) {
    const usage = settingsBlock('应用占用');
    const amount = bytes => el('span', 'storage-size', storageSize(bytes));
    usage.append(settingRow('合计', null, amount(storageUsage.total_bytes)));
    for (const { kind, bytes } of storageUsage.categories) {
      usage.append(settingRow(STORAGE_CATEGORY_LABELS[kind] ?? '其他应用数据', null, amount(bytes)));
    }
    if (storageUsage.incomplete) usage.append(el('p', 'settings-note', '部分目录无法读取，占用仅包含已统计的项目。'));
    const cleanup = settingsBlock('可安全释放');
    const count = storageUsage.reclaimable_entries;
    if (storageUsage.compaction_entries) {
      cleanup.append(el('p', 'settings-lead', `包含 ${storageUsage.compaction_entries} 个数据库的可回收空间，约 ${storageSize(storageUsage.compaction_bytes)}。`));
    }
    cleanup.append(settingRow(count ? `${storageSize(storageUsage.reclaimable_bytes)} · ${count} 项` : '当前没有可安全清理的项目。',
      count ? '仅清理可回收的应用数据，保留聊天记录和工作文件。' : null,
      storageButton('clean', '安全清理', () => { void cleanStorage(); },
        { primary: true, disabled: busy || !count || !storageUsage.preview_id })));
    content.append(usage, cleanup);
  }

  const files = settingsBlock('工作文件');
  const workspacePath = managedWorkspaceBase?.path;
  const label = workspacePath ?? (managedWorkspacePending ? '正在读取默认位置…' : '默认位置暂不可用');
  const workspaceActions = document.createDocumentFragment();
  workspaceActions.append(
    storageButton('open-workspace', '打开存放位置', () => { void updateManagedWorkspaceBase('openManagedWorkspaceBase'); },
      { disabled: managedWorkspacePending || !workspacePath }),
    storageButton('choose', '更改位置', () => { void updateManagedWorkspaceBase('chooseManagedWorkspaceBase'); },
      { disabled: managedWorkspacePending }),
  );
  if (managedWorkspaceBase?.custom || (!managedWorkspaceBase && managedWorkspaceError)) {
    workspaceActions.append(storageButton('reset', '恢复默认', () => { void updateManagedWorkspaceBase('resetManagedWorkspaceBase'); },
      { disabled: managedWorkspacePending }));
  }
  files.append(settingRow('新建无项目会话的位置', label, workspaceActions));
  if (typeof storageUsage?.managed_workspace_bytes === 'number') {
    files.append(settingRow('已关联会话的工作文件', '已删除会话保留的文件可从「打开存放位置」查看。',
      el('span', 'storage-size', storageSize(storageUsage.managed_workspace_bytes))));
  }
  if (managedWorkspaceError) files.append(el('p', 'settings-note settings-error', managedWorkspaceError));
  content.append(files);
}

function renderGeneralSettings(content) {
  const appearance = settingsBlock('外观');
  appearance.append(themeCards());
  appearance.append(settingRow('字号大小', '仅影响会话内容的字号', fontSizeControl(settings.fontSize, 10, 22, value => {
    settings.fontSize = value; saveSettings(); applyContentFont();
  }, { expander: true })));
  if (fontSettingsOpen) {
    appearance.append(settingRow('文本字体', '用逗号分隔多个字体；留空使用默认字体', fontFamilyControl(settings.textFontFamily, value => {
      settings.textFontFamily = value; saveSettings(); applyContentFont();
    }, '文本字体')));
    appearance.append(settingRow('代码字体', '用于代码块、行内代码和工具输出', fontFamilyControl(settings.codeFontFamily, value => {
      settings.codeFontFamily = value; saveSettings(); applyContentFont();
    }, '代码字体')));
    appearance.append(settingRow('代码字号', '仅影响代码块、行内代码和工具输出', fontSizeControl(settings.codeFontSize, 10, 16, value => {
      settings.codeFontSize = value; saveSettings(); applyContentFont();
    })));
    appearance.append(settingRow('终端字体', '用于侧边栏终端', fontFamilyControl(settings.terminalFontFamily, value => {
      settings.terminalFontFamily = value; saveSettings(); applyContentFont();
    }, '终端字体')));
    appearance.append(settingRow('终端字号', '仅影响侧边栏终端', fontSizeControl(settings.terminalFontSize, 10, 20, value => {
      settings.terminalFontSize = value; saveSettings(); applyContentFont();
    })));
  }

  const session = settingsBlock('会话');
  session.append(settingRow('权限', '新会话的默认权限模式', menuControl(settings.defaultPermission, PERMISSION_MODES.map(([value, label]) => ({ value, label })), value => {
    settings.defaultPermission = value; saveSettings(); toast('默认权限已更新', { tone: 'success', holdMs: 1600 });
  }, { label: '权限' })));
  session.append(settingRow('网页链接默认打开方式', '对话里的链接在哪里打开', menuControl(settings.linkOpen, [
    { value: 'side', label: '应用内侧边栏' }, { value: 'system', label: '默认浏览器' },
  ], value => { settings.linkOpen = value; saveSettings(); }, { label: '网页链接默认打开方式' })));
  session.append(settingRow('繁忙时的发送行为', '运行中 Enter 的行为。⌘↩ 用另一种。', menuControl(settings.busySend, [
    { value: 'queue', label: '排队发送' }, { value: 'steer', label: '插话发送' },
  ], value => { settings.busySend = value; saveSettings(); renderComposerMeta(); controls(); }, { label: '繁忙时的发送行为' })));
  session.append(settingRow('性能与用量', '用量信息的详细程度', menuControl(settings.performance, [
    { value: 'detailed', label: '详细' }, { value: 'compact', label: '简洁' },
  ], value => { settings.performance = value; saveSettings(); renderConversation(); renderContextMeter(); }, { label: '性能与用量' })));

  const system = settingsBlock('系统');
  const shortcuts = el('button', 'settings-shortcut-button', '查看快捷键');
  shortcuts.type = 'button';
  shortcuts.addEventListener('click', () => showShortcuts());
  system.append(settingRow('快捷键', '当前可用的快捷键和输入操作', shortcuts));
  const updateRow = settingRow('Runtime 更新', '检查命令行 Runtime 的可用版本', updateControl());
  updateRow.classList.add('setting-row-compact');
  system.append(updateRow);
  content.append(appearance, session, system);
  const footer = el('div', 'settings-footer');
  const runtime = el('span', 'settings-runtime');
  runtime.setAttribute('role', 'status');
  footer.append(el('span', 'settings-product-version'), runtime);
  content.append(footer);
  paintSettingsRuntime();
}

let settingsRuntimeProbe = null;
const RUNTIME_CONNECTION_LABELS = {
  connecting: '正在连接…',
  starting: '正在启动…',
  disconnected: '连接已断开',
  reconnecting: '正在重连…',
  restoring: '正在恢复会话…',
  restore_failed: '会话恢复失败',
  failed: '连接失败',
  closed: '连接已关闭',
  handshaking: '正在连接 Runtime…',
  incompatible: '协议不兼容',
  unavailable: 'Runtime 不可用',
  unverified: '打开会话后连接',
};

function paintSettingsRuntime() {
  const content = $('settings-content');
  if (content.dataset.section !== 'general') return;
  const runtime = content.querySelector('.settings-runtime');
  if (!runtime) return;
  const productVersion = $('brand-version').textContent;
  const version = content.querySelector('.settings-product-version');
  const versionText = `版本 ${productVersion || '未知'}`;
  if (version.textContent !== versionText) version.textContent = versionText;

  const sessionId = current?.session.id;
  const runtimeState = runtimeOf(connectionState);
  let state = connectionState.state;
  let label = RUNTIME_CONNECTION_LABELS[state] ?? '连接状态未知';
  if (state === 'connected') {
    if (runtimeState.state === 'incompatible') {
      state = 'incompatible'; label = RUNTIME_CONNECTION_LABELS.incompatible;
    } else if (runtimeState.state === 'unavailable') {
      state = 'unavailable'; label = RUNTIME_CONNECTION_LABELS.unavailable;
    } else if (runtimeState.state === 'restore_failed') {
      state = 'restore_failed'; label = RUNTIME_CONNECTION_LABELS.restore_failed;
    } else if (runtimeState.state === 'reconnecting') {
      state = 'reconnecting'; label = RUNTIME_CONNECTION_LABELS.reconnecting;
    } else if (runtimeState.state === 'handshaking') {
      state = 'handshaking'; label = RUNTIME_CONNECTION_LABELS.handshaking;
    } else if (runtimeState.state === 'ready') {
      const runtimeVersion = runtimeState.version ? ` · ${productVersionLabel(runtimeState.version) || runtimeState.version}` : '';
      label = `已连接${runtimeVersion}${runtimeState.build_differs ? '（与 Desktop 构建不同）' : ''}`;
    } else if (openingTask) {
      state = 'opening';
      label = '正在打开会话…';
    } else if (!sessionId) {
      state = 'idle';
      label = '打开会话后连接';
    } else {
      if (settingsRuntimeProbe?.sessionId !== sessionId) {
        const probe = { sessionId, state: 'reading', label: '正在读取版本…' };
        settingsRuntimeProbe = probe;
        void api.runtimeInfo().then(info => {
          probe.state = 'connected';
          probe.label = info?.version ? `已连接 · ${productVersionLabel(info.version) || info.version}` : '已连接';
        }, () => {
          probe.state = 'unknown';
          probe.label = '连接状态未确认';
        }).then(() => {
          if (settingsRuntimeProbe === probe) paintSettingsRuntime();
        });
      }
      ({ state, label } = settingsRuntimeProbe);
    }
  }
  runtime.dataset.state = state;
  const text = `Runtime：${label}`;
  if (runtime.textContent !== text) runtime.textContent = text;
}


/* ------------------------------------------------------------ budget settings */

let budgetSettingsView = null;
let budgetForm = null;
let budgetNote = null;

async function refreshBudgetSettings() {
  try {
    budgetSettingsView = await api.budgetSettings();
    const global = budgetSettingsView.global ?? {};
    budgetForm = {
      max_model_tokens: global.max_model_tokens == null ? '' : String(global.max_model_tokens),
      max_cost_usd: global.max_cost_usd_micros == null ? '' : String(global.max_cost_usd_micros / 1_000_000),
      max_duration_minutes: global.max_duration_seconds == null ? '' : String(global.max_duration_seconds / 60),
      soft_limit_percent: global.soft_limit_percent == null ? '' : String(global.soft_limit_percent),
    };
  } catch (error) {
    budgetSettingsView = { error: error.message };
    budgetForm = null;
  }
  if ($('settings-dialog').open && settingsSection === 'budget') renderSettings();
}

function budgetScopeText(view, key) {
  const label = { max_model_tokens: 'Token', max_cost_usd_micros: '费用', max_duration_seconds: '时长', soft_limit_percent: '提醒阈值' }[key];
  const fmt = value => key === 'max_cost_usd_micros'
    ? budgetCostText(value)
    : key === 'max_duration_seconds' ? budgetDurationText((value ?? 0) * 1000)
      : key === 'soft_limit_percent' ? `${value}%` : budgetTokenText(value);
  const effective = view.effective?.[key];
  const global = view.global?.[key];
  const project = view.project?.[key];
  const source = project != null ? '项目覆盖' : global != null ? '全局默认' : '未设置';
  return `${label}：${effective == null ? '未设置（不限制）' : fmt(effective)} · 来源 ${source}`;
}

function budgetNumberField(key, label, unit, placeholder, step = '1') {
  const wrap = el('div', 'budget-number');
  const input = el('input', 'settings-input budget-input');
  input.type = 'number';
  input.min = '0';
  input.step = step;
  input.value = budgetForm?.[key] ?? '';
  input.placeholder = placeholder;
  input.setAttribute('aria-label', label);
  input.addEventListener('input', () => { if (budgetForm) budgetForm[key] = input.value; });
  wrap.append(input, el('span', 'budget-unit', unit));
  return wrap;
}

function budgetDraftFromForm() {
  const parse = (key, scale = 1) => {
    const raw = String(budgetForm?.[key] ?? '').trim();
    if (!raw) return null;
    const value = Number(raw);
    if (!Number.isFinite(value) || value < 0) throw new Error('预算数值必须是非负数或留空');
    const scaled = Math.round(value * scale);
    if (!Number.isSafeInteger(scaled) || scaled > 1e12) throw new Error('预算数值过大');
    return scaled;
  };
  const draft = {
    max_model_tokens: parse('max_model_tokens'),
    max_cost_usd_micros: parse('max_cost_usd', 1_000_000),
    max_duration_seconds: parse('max_duration_minutes', 60),
    soft_limit_percent: parse('soft_limit_percent'),
  };
  if (draft.soft_limit_percent != null && (draft.soft_limit_percent < 1 || draft.soft_limit_percent > 100)) {
    throw new Error('提醒阈值必须在 1 到 100 之间');
  }
  return draft;
}

async function saveBudgetSettings({ reset = false } = {}) {
  if (!budgetForm) return;
  try {
    const draft = reset
      ? { max_model_tokens: null, max_cost_usd_micros: null, max_duration_seconds: null, soft_limit_percent: null }
      : budgetDraftFromForm();
    const result = await api.saveBudget(draft);
    budgetSettingsView = result;
    const global = result.global ?? {};
    budgetForm = {
      max_model_tokens: global.max_model_tokens == null ? '' : String(global.max_model_tokens),
      max_cost_usd: global.max_cost_usd_micros == null ? '' : String(global.max_cost_usd_micros / 1_000_000),
      max_duration_minutes: global.max_duration_seconds == null ? '' : String(global.max_duration_seconds / 60),
      soft_limit_percent: global.soft_limit_percent == null ? '' : String(global.soft_limit_percent),
    };
    budgetNote = {
      tone: 'success',
      text: result.runtime_reload
        ? '已保存，下一回合生效。'
        : '已保存。Runtime 下次启动时读取。',
    };
    toast('预算设置已保存', { tone: 'success', holdMs: 1800 });
    refreshBudget();
  } catch (error) {
    budgetNote = { tone: 'error', text: error.message };
  }
  if ($('settings-dialog').open && settingsSection === 'budget') renderSettings();
}

function renderBudgetSettings(content) {
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '资源预算'));
  content.append(head, el('p', 'settings-lead', '留空为不限制。达到硬限制会停止这次运行，软阈值只提醒。下一回合生效。'));
  if (!budgetForm) {
    if (budgetSettingsView?.error) content.append(el('p', 'settings-note settings-error', `读取预算设置失败：${budgetSettingsView.error}`));
    else content.append(el('p', 'settings-note', '读取中…'));
    return;
  }
  const view = budgetSettingsView ?? {};
  const group = el('div', 'settings-group');
  group.append(el('h3', 'settings-group-title', '全局默认'));
  group.append(settingRow('Token 上限', '输入与输出合计', budgetNumberField('max_model_tokens', 'Token 上限', 'tokens', '不限制')));
  group.append(settingRow('费用上限', '按模型价格计算', budgetNumberField('max_cost_usd', '费用上限', 'USD', '不限制', '0.000001')));
  group.append(settingRow('时长上限', '单次运行', budgetNumberField('max_duration_minutes', '时长上限', '分钟', '不限制')));
  group.append(settingRow('软提醒阈值', '只提醒，不停止', budgetNumberField('soft_limit_percent', '软提醒阈值', '%', '默认 80')));
  content.append(group);

  const effective = el('div', 'settings-group');
  effective.append(el('h3', 'settings-group-title', '当前生效值'));
  for (const key of ['max_model_tokens', 'max_cost_usd_micros', 'max_duration_seconds', 'soft_limit_percent']) {
    const row = el('div', 'budget-effective-row');
    row.append(el('span', 'budget-effective-text', budgetScopeText(view, key)));
    effective.append(row);
  }
  if (view.project_invalid) {
    effective.append(el('p', 'settings-note settings-error', `项目配置无法解析，Runtime 会退回全局默认：${view.project_config_path ?? '.leveler/config.yaml'}`));
  } else if (view.project_present) {
    const overridden = ['max_model_tokens', 'max_cost_usd_micros', 'max_duration_seconds', 'soft_limit_percent']
      .filter(key => view.project?.[key] != null).length;
    effective.append(el('p', 'settings-note', `当前工作区${overridden ? `有 ${overridden} 项覆盖` : '没有项目覆盖'}，写在 ${view.project_config_path ?? '.leveler/config.yaml'}。这里只读。`));
  } else {
    effective.append(el('p', 'settings-note', '当前工作区没有预算覆盖。'));
  }
  if (view.global_error) effective.append(el('p', 'settings-note settings-error', `全局配置无法解析：${view.global_error}`));
  if (budgetNote) effective.append(el('p', `settings-note ${budgetNote.tone === 'error' ? 'settings-error' : 'settings-success'}`, budgetNote.text));
  content.append(effective);

  const actions = el('div', 'settings-actions');
  const save = el('button', 'button primary', '保存');
  save.type = 'button';
  save.addEventListener('click', () => { void saveBudgetSettings(); });
  const reset = el('button', 'button secondary', '清除全局上限');
  reset.type = 'button';
  reset.addEventListener('click', () => { void saveBudgetSettings({ reset: true }); });
  actions.append(save, reset);
  content.append(actions);
}

function showShortcuts() {
  openMenu({
    anchor: $('settings-close'), align: 'end', width: 320,
    items: [
      { heading: '快捷键' },
      { label: '新建会话', shortcut: '⌘ N', disabled: true },
      { label: '打开设置', shortcut: '⌘ ,', disabled: true },
      { label: '搜索当前对话', shortcut: '⌘ F', disabled: true },
      { label: '快捷键列表', shortcut: '⌘ /', disabled: true },
      { label: '切换右侧边栏', shortcut: '⌥ ⌘ B', disabled: true },
      { label: '切换侧边栏', shortcut: '⌘ B', disabled: true },
      { label: '工作区文件', shortcut: '⌘ P', disabled: true },
      { label: '新建终端', shortcut: '⌃ `', disabled: true },
      { label: '新建浏览器标签', shortcut: '⌘ T', disabled: true },
      { label: '关闭标签页', shortcut: '⌘ W', disabled: true },
      { label: '用本地应用打开', shortcut: '⌥ ⌘ O', disabled: true },
      { heading: '输入' },
      { label: '发送', shortcut: 'Enter', disabled: true },
      { label: '换行', shortcut: 'Shift Enter', disabled: true },
      { label: '命令菜单', shortcut: '/', disabled: true },
    ],
  });
}

/* ------------------------------------------------- providers / onboarding */

function providerContextNow() {
  return providerContext({ selection: selection?.id ?? null, sessionId: current?.session.id ?? null });
}
function providerContextKey(context) {
  return `${context?.sessionId ?? ''}\u0000${context?.selection ?? ''}`;
}

/** Read the effective provider configuration from the host.
 * The renderer stores only this projection: masked facts and model refs. */
async function refreshProviders({ quiet = false } = {}) {
  if (sideMode) return providerState;
  const context = providerContextNow();
  const request = ++providerState.request;
  if (!quiet && providerState.status !== 'ready') providerState = { ...providerState, status: 'loading' };
  let next;
  try {
    const data = await api.providers(context);
    if (request !== providerState.request) return providerState;
    if (providerContextKey(providerContextNow()) !== providerContextKey(context)) return providerState;
    next = { status: 'ready', data, error: null, context, request };
  } catch (error) {
    if (request !== providerState.request) return providerState;
    next = {
      status: 'error',
      data: providerState.data,
      error: error?.message ?? '无法读取 Provider 配置',
      context,
      request,
    };
  }
  providerState = next;
  renderProviderSetup();
  renderComposerMeta();
  if ($('settings-dialog').open && settingsSection === 'models') renderSettings();
  controls();
  return providerState;
}

/** Whether an action that would start a new session has a configured model. */
async function ensureProviderState() {
  // A click can arrive before the first host read answers. Wait for that read
  // instead of reporting an unconfigured profile that was never checked.
  if (providerState.status !== 'ready') await refreshProviders({ quiet: true });
  return providerState;
}

function providerConfigurationBlocksStart() {
  return providerState.status !== 'ready' || !configurationUsable(providerState.data);
}

function providerSetupMessage() {
  if (providerState.status === 'loading' || providerState.status === 'idle') return '正在读取 Provider 配置，请稍候';
  if (providerState.status === 'error') return '无法读取 Provider 配置，请在设置中处理';
  return '尚未配置可用的模型 Provider，请先完成配置';
}

function renderProviderSetup() {
  if (sideMode) return;
  const node = $('provider-setup');
  if (!node) return;
  const guidance = setupGuidance(providerState);
  const show = Boolean(guidance) && document.body.classList.contains('home');
  node.hidden = !show;
  if (!show) return;
  const signature = JSON.stringify([guidance, providerState.status]);
  if (signature === providerSetupSignature) return;
  providerSetupSignature = signature;
  node.replaceChildren();
  node.dataset.tone = guidance.tone;
  const copy = el('div', 'provider-setup-copy');
  copy.append(el('div', 'provider-setup-title', guidance.title), el('div', 'provider-setup-detail', guidance.detail));
  const actions = el('div', 'provider-setup-actions');
  const add = (label, id, kind) => {
    const button = el('button', `button ${kind} small`, label);
    button.type = 'button';
    button.addEventListener('click', () => runProviderGuidance(id, guidance));
    actions.append(button);
  };
  if (guidance.action === 'retry') add('重试', 'retry', 'primary');
  else if (guidance.action === 'open-settings') add('打开模型设置', 'open-settings', 'primary');
  else if (guidance.action === 'add-model') add('添加模型', 'add-model', 'primary');
  else add('配置 Provider', 'add-provider', 'primary');
  if (guidance.secondary === 'open-config') add('打开配置文件', 'open-config', 'ghost');
  else if (guidance.secondary === 'open-settings') add('模型设置', 'open-settings', 'ghost');
  else if (guidance.secondary === 'retry') add('重试', 'retry', 'ghost');
  node.append(copy, actions);
}

function runProviderGuidance(id, guidance) {
  if (id === 'retry') { void refreshProviders(); return; }
  if (id === 'open-config') { action(() => api.openConfig()); return; }
  if (id === 'open-settings') { openSettings('models'); return; }
  if (id === 'add-model') {
    const provider = providerState.data?.providers?.find(candidate => candidate.id === guidance.providerId)
      ?? providerState.data?.providers?.[0];
    if (provider) openAddModelDialog(provider);
    return;
  }
  openProviderEditor({ mode: 'add' });
}

/* --------------------------------------------------- provider settings */

function protocolLabel(protocol) {
  return ({
    openai_chat: 'OpenAI Chat',
    openai_responses: 'OpenAI Responses',
    anthropic_messages: 'Anthropic Messages',
    gemini_generate_content: 'Gemini',
  })[protocol] ?? protocol;
}

function providerErrorCard(message) {
  const card = el('div', 'settings-card provider-error-card');
  card.append(
    el('h3', undefined, '无法读取 Provider 配置'),
    el('p', undefined, message || 'Host 未能读取配置文件'),
  );
  const row = el('div', 'settings-actions');
  const retry = el('button', 'button secondary small', '重试');
  retry.type = 'button';
  retry.addEventListener('click', () => void refreshProviders());
  const open = el('button', 'button ghost small', '打开配置文件');
  open.type = 'button';
  open.addEventListener('click', () => action(() => api.openConfig()));
  row.append(retry, open);
  card.append(row);
  return card;
}

function renderModelSettings(content) {
  const data = providerState.data;
  const models = data?.models ?? [];
  const reference = data?.resolved_default_model;
  const defaultModel = models.find(model => model.provider === reference?.provider && model.model === reference?.model);
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '模型与 Provider'));
  content.append(head, providerDefaultCard(data, defaultModel, models));
  if (providerState.status === 'error') content.append(providerErrorCard(providerState.error));

  const providerHead = el('div', 'settings-page-head provider-list-head');
  providerHead.append(el('h3', undefined, '模型服务商'));
  const tools = el('div', 'settings-toolbar');
  const add = el('button', 'button primary small', '添加 Provider');
  add.type = 'button';
  add.disabled = providerState.status === 'loading';
  add.addEventListener('click', () => openProviderEditor({ mode: 'add' }));
  const refresh = el('button', 'button ghost small', '刷新');
  refresh.type = 'button';
  refresh.addEventListener('click', () => void refreshProviders());
  tools.append(add, refresh);
  providerHead.append(tools);
  content.append(providerHead);
  if (!data) return;

  if (data.issues?.length && data.providers.length) {
    content.append(el('div', 'settings-note provider-issues', data.issues.join('；')));
  }
  const runtime = runtimeConfigState(data.runtime, { waitingForSession: !current && connectionState.state === 'connected' });
  if (runtime.canReload) content.append(providerRuntimeNote(runtime));
  if (!data.providers.length) {
    const empty = el('div', 'settings-card');
    empty.append(el('p', undefined, '添加服务商和模型后，即可开始新会话。'));
    content.append(empty);
  }
  for (const provider of data.providers) content.append(providerCard(provider, data));

  const advanced = el('details', 'provider-config-details');
  const meta = el('div', 'provider-config-meta');
  meta.append(el('span', 'provider-config-path', `配置文件：${data.config_path}${data.config_exists ? '' : '（尚未创建）'}`));
  if (!runtime.canReload) meta.append(providerRuntimeNote(runtime));
  if (models.length) {
    meta.append(el('span', undefined, '模型能力、上下文和价格来自运行时配置。可在 config.toml 的 [models.<id>] 中覆盖。'));
  }
  advanced.append(el('summary', undefined, '配置与运行时'), meta);
  content.append(advanced);
}

function providerDefaultCard(data, defaultModel, models) {
  const card = el('div', 'settings-card provider-default-card');
  const copy = el('div', 'provider-default-copy');
  copy.append(el('h3', undefined, '新会话默认模型'));
  card.append(copy);
  if (!data) {
    copy.append(el('p', undefined, providerState.status === 'error' ? '无法读取默认模型。' : '正在读取模型配置…'));
    return card;
  }
  if (defaultModel) {
    const identity = el('div', 'provider-default-identity');
    identity.append(el('strong', undefined, defaultModel.model), el('span', undefined, defaultModel.provider));
    copy.append(identity);
    for (const badge of modelRouteBadges(defaultModel.effective_route)) {
      const route = el('span', 'provider-badge', badge.label);
      route.title = badge.title;
      identity.append(route);
    }
  } else if (models.length) {
    copy.append(el('p', undefined, data.default_model
      ? `已设的 ${data.default_model} 在当前环境不可用，由运行时自动选择。`
      : '尚未设定，由运行时自动选择。'));
  } else {
    copy.append(el('p', undefined, '暂无可用模型。'));
  }
  if (current && models.length) copy.append(el('p', undefined, '可在输入区切换当前会话的模型。'));
  if (models.length) {
    const change = el('button', 'button secondary small provider-default-change', providerBusy ? '设置中…' : (defaultModel ? '更换' : '选择'));
    change.type = 'button';
    change.disabled = Boolean(providerBusy);
    change.setAttribute('aria-haspopup', 'menu');
    change.setAttribute('aria-expanded', 'false');
    change.addEventListener('click', () => openMenu({
      anchor: change, align: 'end', width: 240, className: 'provider-default-menu',
      items: models.map(model => ({
        label: model.model, badge: model.provider, title: `${model.provider}/${model.model}`,
        checked: model === defaultModel,
        onSelect: () => {
          if (model === defaultModel) change.focus();
          else void setDefaultModelFlow(model);
        },
      })),
    }));
    card.append(change);
  }
  return card;
}

function providerRuntimeNote(runtime) {
  const note = el('div', 'provider-runtime-note');
  note.append(el('span', `provider-runtime ${runtime.tone}`, runtime.text));
  if (runtime.canReload) {
    const reload = el('button', 'button ghost small', '立即重载');
    reload.type = 'button';
    reload.addEventListener('click', () => action(async () => {
      await api.reloadRuntime();
      toast('已请求 Runtime 重新加载配置', { tone: 'info', holdMs: 2200 });
      await refreshProviders({ quiet: true });
    }));
    note.append(reload);
  }
  return note;
}

function providerCard(provider, data) {
  const card = el('details', 'settings-card provider-card');
  const key = `${provider.source}:${provider.id}`;
  card.open = expandedProviders.has(key);
  const summary = el('summary', 'provider-card-summary');
  summary.addEventListener('click', event => {
    event.preventDefault();
    card.open = !card.open;
    if (card.open) expandedProviders.add(key);
    else expandedProviders.delete(key);
  });
  const head = el('span', 'provider-card-head');
  const name = el('span', 'provider-name', provider.id);
  head.append(name);
  if (data.resolved_default_model?.provider === provider.id) {
    head.append(el('span', 'provider-tag accent', '默认来源'));
  }
  if (!provider.editable) head.append(el('span', 'provider-tag', '项目配置'));
  const summaryMeta = el('span', 'provider-card-meta');
  summaryMeta.append(el('span', undefined, `${provider.model_count} 个模型`));
  const credential = el('span', `provider-credential${!provider.api_key_configured && provider.api_key_env ? ' missing' : ''}`, providerCredentialText(provider));
  summaryMeta.append(credential);
  if (providerTest?.providerId === provider.id && providerTest.status === 'done') {
    const result = connectionPresentation(providerTest.result);
    const status = el('span', 'provider-connection-summary', result.label);
    status.dataset.tone = result.tone;
    summaryMeta.append(status);
  }
  summary.append(head, summaryMeta, iconNode('chevronDown', { size: 14, className: 'provider-card-chevron' }));
  card.append(summary);

  const details = el('div', 'provider-card-details');
  const facts = el('div', 'provider-facts');
  const base = el('span', 'provider-fact provider-endpoint', `Base URL：${provider.base_url || '未设置'}`);
  base.title = provider.base_url || '';
  facts.append(base, el('span', 'provider-tag', protocolLabel(provider.protocol)));
  details.append(facts);

  const models = (data.models ?? []).filter(model => model.provider === provider.id);
  if (models.length) {
    const list = el('div', 'provider-model-list');
    for (const model of models) {
      const row = el('div', 'provider-row provider-model-row');
      const main = el('div', 'provider-model-main');
      const name = el('span', 'provider-name', model.model);
      name.title = model.model;
      main.append(name);
      if (model.thinking) main.append(el('span', 'provider-badge', `思考：${model.thinking}`));
      // Capability, limit and price belong to the profile the runtime uses.
      // They are shown, never edited here: a false vision or price claim would
      // change what the runtime advertises or admits.
      if (model.vision) main.append(el('span', 'provider-badge', '视觉'));
      if (model.reasoning) main.append(el('span', 'provider-badge', '推理'));
      // Effective route capabilities come from the Runtime's canonical
      // model×protocol resolution; the UI never guesses them from model names.
      for (const badge of modelRouteBadges(model.effective_route)) {
        const node = el('span', 'provider-badge', badge.label);
        node.title = badge.title;
        main.append(node);
      }
      // Unknown declared capabilities run on the safe-default policy; keep
      // that distinct from a declared false so a person is not misled.
      const unknown = model.unknown_capabilities ?? [];
      if (unknown.length) {
        const badge = el('span', 'provider-badge', '能力未验证');
        badge.title = `尚未声明或发现，当前按安全默认策略运行：${unknown.join('、')}`;
        main.append(badge);
      }
      const conflicts = model.conflicts ?? [];
      if (conflicts.length) {
        const badge = el('span', 'provider-badge', '配置覆盖冲突');
        badge.title = conflicts.join('\n');
        main.append(badge);
      }
      if (Number.isFinite(model.context_window)) {
        const size = model.context_window >= 1024 * 1024
          ? `${(model.context_window / (1024 * 1024)).toFixed(model.context_window % (1024 * 1024) ? 1 : 0)}M`
          : `${Math.round(model.context_window / 1024)}K`;
        const limit = el('span', 'provider-fact', `上下文 ${size}`);
        const reliability = model.reliable_context_measured ? '已测量' : '名义上限，非测量值';
        limit.title = `可靠上下文 ${model.reliable_context ?? '未知'}（${reliability}）\n来源：${model.limits_source || '未知'}`;
        main.append(limit);
      }
      if (model.pricing) {
        const cached = model.pricing.cached_input_usd_per_mtok;
        name.title = `${model.model}\n价格 $${model.pricing.input_usd_per_mtok}/$${model.pricing.output_usd_per_mtok} 每百万${cached != null ? ` · 缓存 $${cached}` : ''}`;
      }
      row.append(main);
      if (model.default) row.append(el('span', 'provider-tag accent', '默认'));
      list.append(row);
    }
    details.append(list);
  }

  const actions = el('div', 'settings-actions provider-actions');
  const test = el('button', 'button secondary small', '测试连接');
  test.type = 'button';
  test.disabled = providerTest?.status === 'running';
  test.addEventListener('click', () => void runProviderTest(provider, data));
  actions.append(test);
  if (provider.editable) {
    const addModel = el('button', 'button ghost small', '添加模型');
    addModel.type = 'button';
    addModel.addEventListener('click', () => openAddModelDialog(provider));
    const edit = el('button', 'button ghost small', '编辑');
    edit.type = 'button';
    edit.addEventListener('click', () => openProviderEditor({ mode: 'edit', provider }));
    const remove = el('button', 'button ghost small provider-danger', '移除');
    remove.type = 'button';
    remove.addEventListener('click', () => void removeProviderFlow(provider, data));
    actions.append(addModel, edit, remove);
  } else {
    actions.append(el('span', 'provider-note', '由项目配置提供，桌面不能修改'));
  }
  details.append(actions);

  if (providerTest?.providerId === provider.id) {
    const line = el('div', 'provider-test');
    if (providerTest.status === 'running') {
      line.dataset.tone = 'running';
      line.textContent = '正在测试连接…';
    } else {
      const view = connectionPresentation(providerTest.result);
      line.dataset.tone = view.tone;
      line.textContent = `${view.label}：${view.message}`;
      if (view.retryable) {
        const retry = el('button', 'button ghost small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => void runProviderTest(provider, data));
        line.append(' ', retry);
      }
    }
    details.append(line);
  }
  card.append(details);
  return card;
}

async function runProviderTest(provider, data) {
  if (providerTest?.status === 'running') return;
  providerTest = { providerId: provider.id, status: 'running' };
  renderSettings();
  const models = (data.models ?? []).filter(model => model.provider === provider.id);
  const chosen = models.find(model => model.default) ?? models[0] ?? null;
  let result;
  try {
    result = await api.testProvider({
      ...providerContextNow(),
      id: provider.id,
      model: chosen ? { provider: provider.id, model: chosen.model } : null,
    });
  } catch (error) {
    result = { status: 'error', message: error?.message ?? '连接测试失败' };
  }
  providerTest = { providerId: provider.id, status: 'done', result };
  if ($('settings-dialog').open && settingsSection === 'models') renderSettings();
}

async function setDefaultModelFlow(model) {
  if (providerBusy) return;
  providerBusy = `default:${model.provider}/${model.model}`;
  if ($('settings-dialog').open) renderSettings();
  try {
    const result = await api.setDefaultModel({
      ...providerContextNow(),
      model: { provider: model.provider, model: model.model },
    });
    providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: providerState.request };
    toast(`默认模型已设置为 ${model.provider}/${model.model}`, { tone: 'success', holdMs: 2400 });
    renderProviderSetup();
    renderComposerMeta();
  } catch (error) {
    toast(`默认模型保存失败：${error?.message ?? '未知错误'}`, { tone: 'error', holdMs: 5000 });
  } finally {
    providerBusy = null;
    if ($('settings-dialog').open && settingsSection === 'models') {
      renderSettings();
      if (document.activeElement === document.body || document.activeElement === $('settings-dialog')) {
        $('settings-content').querySelector('.provider-default-change')?.focus({ preventScroll: true });
      }
    }
  }
}

async function removeProviderFlow(provider, data) {
  const models = (data.models ?? []).filter(model => model.provider === provider.id);
  const isDefault = models.some(model => model.default);
  const lines = [
    `将从全局配置移除 Provider ${provider.id} 及其 ${models.length} 个模型。`,
    '使用该 Provider 的已有会话将无法继续，直到重新配置。',
  ];
  if (isDefault) lines.push('默认模型会被清空；新会话将使用 Runtime 的后备模型。');
  const ok = await confirmDialog({
    title: `移除 Provider ${provider.id}？`,
    body: lines.join('\n'),
    confirm: '移除',
    danger: true,
  });
  if (!ok) return;
  try {
    const result = await api.removeProvider({ ...providerContextNow(), id: provider.id });
    providerTest = null;
    providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: providerState.request };
    const removed = (result.removed_models ?? []).length;
    toast(`已移除 ${provider.id}${removed ? `（${removed} 个模型）` : ''}${result.default_cleared ? '；默认模型已清空' : ''}`, { tone: 'success', holdMs: 3200 });
    if ($('settings-dialog').open) renderSettings();
    renderProviderSetup();
    renderComposerMeta();
    controls();
  } catch (error) {
    toast(`移除失败：${error?.message ?? '未知错误'}`, { tone: 'error', holdMs: 5200 });
  }
}

function editorInput(value, { type = 'text', placeholder = '', disabled = false, maxLength = 2048, list = null } = {}) {
  const input = el('input', 'provider-editor-input');
  input.type = type;
  input.value = value ?? '';
  input.placeholder = placeholder;
  input.disabled = disabled;
  input.maxLength = maxLength;
  input.autocomplete = 'off';
  input.spellcheck = false;
  if (list) input.setAttribute('list', list);
  return input;
}

function editorSelect(options, value, { disabled = false } = {}) {
  const select = el('select', 'provider-editor-input');
  select.disabled = disabled;
  for (const [key, label] of options) {
    const option = el('option', undefined, label);
    option.value = key;
    select.append(option);
  }
  select.value = value;
  return select;
}

function editorField(label, control, hint) {
  const row = el('label', 'provider-editor-row');
  row.append(el('span', 'provider-editor-label', label));
  const body = el('span', 'provider-editor-control');
  body.append(control);
  if (hint) body.append(el('small', 'provider-editor-hint', hint));
  row.append(body);
  return row;
}

function editorCaption(text) {
  return el('div', 'provider-editor-caption', text);
}

function discoveredModelField(modelSelect) {
  const row = editorField('模型列表', modelSelect);
  row.classList.add('provider-model-list-field');
  row.hidden = true;
  return row;
}

function providerModelEntry(modelInput, discoverButton) {
  const row = el('div', 'provider-model-entry');
  row.append(editorField('模型 ID', modelInput), discoverButton);
  return row;
}

function providerEditorDialog({ title, body, saveLabel, onSave }) {
  const dialog = el('dialog', 'modal provider-editor');
  dialog.setAttribute('aria-label', title);
  const card = el('form', 'modal-card provider-editor-card');
  card.addEventListener('submit', event => event.preventDefault());
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, title));
  const close = iconButton('close', '关闭', { size: 16, tooltip: '关闭' });
  head.append(close);
  const error = el('p', 'provider-editor-error');
  error.hidden = true;
  error.setAttribute('role', 'alert');
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  const save = el('button', 'button primary', saveLabel);
  save.type = 'button';
  actions.append(cancel, save);
  card.append(head, body, error, actions);
  dialog.append(card);
  document.body.append(dialog);
  const closeDialog = () => dialog.close();
  close.addEventListener('click', closeDialog);
  cancel.addEventListener('click', closeDialog);
  dialog.addEventListener('close', () => {
    dialog.remove();
    // The settings page may have re-rendered behind the dialog; focus the
    // still-live control instead of leaving it on a removed node.
    const target = $('settings-dialog')?.open ? $('settings-close') : $('message');
    target?.focus();
  }, { once: true });
  dialog.addEventListener('cancel', event => { event.preventDefault(); closeDialog(); });
  save.addEventListener('click', () => onSave({ error, save, close: closeDialog }));
  dialog.showModal();
  return { dialog, save, error };
}

function openProviderEditor({ mode = 'add', provider = null } = {}) {
  if (mode === 'edit' && !provider) return;
  const presets = providerState.data?.presets ?? [];
  const editing = mode === 'edit';
  const originalBaseUrl = editing ? provider.base_url : '';
  const body = el('div', 'provider-editor-body provider-editor-compact');

  const presetSelect = editing ? null : editorSelect(
    [['custom', '自定义 Provider'], ...presets.map(preset => [preset.id, preset.label])],
    presets[0]?.id ?? 'custom',
  );
  const idInput = editorInput(editing ? provider.id : '', { placeholder: '例如 bigmodel', maxLength: 64, disabled: editing });
  const protocolSelect = editorSelect([
    ['openai_chat', 'OpenAI Chat'],
    ['openai_responses', 'OpenAI Responses'],
    ['anthropic_messages', 'Anthropic Messages'],
    ['gemini_generate_content', 'Gemini Generate Content'],
  ], editing ? provider.protocol : 'openai_chat');
  presetSelect?.setAttribute('aria-label', 'Provider 预设');
  idInput.setAttribute('aria-label', 'Provider ID');
  protocolSelect.setAttribute('aria-label', '接口协议');
  const baseInput = editorInput(editing ? provider.base_url : '', { placeholder: 'https://api.example.com/v1', maxLength: 2048 });
  baseInput.setAttribute('aria-label', 'Base URL');
  const keyInput = editorInput('', {
    type: 'password',
    maxLength: 16 * 1024,
    placeholder: editing
      ? (provider.api_key_configured
        ? (provider.key_source === 'environment' ? '当前使用环境变量（留空保持不变）' : '已保存密钥（留空保持不变）')
        : '粘贴 API Key（留空保持不变）')
      : '粘贴 API Key',
  });
  keyInput.setAttribute('aria-label', 'API Key');
  const envInput = editorInput(editing ? (provider.api_key_env ?? '') : '', { placeholder: '可选，例如 BIGMODEL_API_KEY', maxLength: 128 });
  envInput.setAttribute('aria-label', '环境变量名');
  const advanced = el('details', 'provider-editor-advanced');
  const advancedFields = el('div', 'provider-editor-fields');
  advanced.append(el('summary', undefined, '高级'), advancedFields);
  const consoleLink = el('a', 'provider-editor-console');
  consoleLink.target = '_blank';
  consoleLink.rel = 'noreferrer';
  consoleLink.hidden = true;
  consoleLink.textContent = '获取 API Key';

  const modelSelect = editorSelect([], null);
  modelSelect.hidden = true;
  modelSelect.setAttribute('aria-label', '模型列表');
  const modelListRow = discoveredModelField(modelSelect);
  modelSelect.addEventListener('change', () => { if (modelSelect.value) modelInput.value = modelSelect.value; });
  const modelInput = editorInput('', { placeholder: '例如 glm-5.3', maxLength: 128, list: 'provider-model-options' });
  modelInput.setAttribute('aria-label', '模型 ID');
  const modelOptions = el('datalist');
  modelOptions.id = 'provider-model-options';
  const contextInput = editorInput('', { type: 'number', placeholder: '例如 131072', maxLength: 12 });
  contextInput.min = '1024';
  contextInput.max = '16777216';
  contextInput.setAttribute('aria-label', '上下文窗口');
  const discoverButton = el('button', 'button secondary small', '获取模型');
  discoverButton.type = 'button';
  const discoverStatus = el('span', 'provider-discover-status');
  discoverStatus.setAttribute('role', 'status');
  const modelSection = el('div', 'provider-editor-fields');
  modelSection.append(
    editorCaption('模型'),
    providerModelEntry(modelInput, discoverButton),
    modelListRow,
    discoverStatus,
    modelOptions,
  );
  const connectionFields = el('div', 'provider-editor-fields provider-editor-connection');
  connectionFields.append(
    editorCaption('连接'),
    editorField('Provider ID', idInput),
    editorField('接口协议', protocolSelect),
    editorField('Base URL', baseInput),
  );
  const credentialCaption = editorCaption('凭据');
  const keyField = el('div', 'provider-editor-key');
  keyField.append(editorField('API Key', keyInput), consoleLink);
  if (!editing) {
    body.append(editorField('Provider 预设', presetSelect));
    advancedFields.append(editorField('上下文窗口', contextInput, '未知模型可填写，留空使用默认值。'));
  }
  advancedFields.append(editorField('环境变量名', envInput, '已保存的 API Key 优先。'));
  body.append(connectionFields, credentialCaption, keyField);
  if (!editing) body.append(modelSection);
  body.append(advanced);

  let discovery = 0;
  function clearDiscovery() {
    discovery += 1;
    modelOptions.replaceChildren();
    modelSelect.replaceChildren();
    modelSelect.hidden = true;
    modelListRow.hidden = true;
    discoverButton.disabled = false;
    discoverStatus.textContent = '';
    delete discoverStatus.dataset.tone;
  }

  let choice = null;
  if (!editing) {
    const draftFields = [idInput, protocolSelect, baseInput, modelInput, contextInput, envInput];
    const drafts = new Map();
    const choosePreset = () => {
      const next = presetSelect.value;
      if (choice === next) return;
      if (choice !== null) {
        drafts.set(choice, draftFields.map(field => field.value));
        keyInput.value = '';
        clearDiscovery();
      }
      choice = next;
      const preset = presets.find(candidate => candidate.id === next);
      const values = drafts.get(next) ?? [
        preset?.id ?? '', preset?.protocol ?? 'openai_chat', preset?.base_url ?? '',
        preset?.suggested_model ?? '', '', '',
      ];
      draftFields.forEach((field, index) => { field.value = values[index]; });
      if (preset) advancedFields.prepend(connectionFields);
      else body.insertBefore(connectionFields, credentialCaption);
      consoleLink.hidden = !preset?.console_url;
      if (preset?.console_url) consoleLink.href = preset.console_url;
      else consoleLink.removeAttribute('href');
    };
    presetSelect.addEventListener('change', choosePreset);
    choosePreset();
    for (const field of [idInput, protocolSelect, baseInput, keyInput, envInput]) {
      field.addEventListener('input', clearDiscovery);
    }
  }

  const { dialog, error: saveErrorNode } = providerEditorDialog({
    title: editing ? `编辑 Provider ${provider.id}` : '添加 Provider',
    body,
    saveLabel: '保存',
    onSave: async ({ error: errorNode, save: saveButton, close }) => {
      const modelId = modelInput.value.trim();
      if (!editing && !modelId) {
        errorNode.textContent = '请选择或填写一个模型 ID';
        errorNode.hidden = false;
        return;
      }
      // The preset already supplies the model facts; the context field is
      // only sent when the person explicitly entered an override.
      const contextWindow = contextInput.value.trim() === '' ? null : Number(contextInput.value);
      const draftModels = editing ? [] : [{ id: modelId, context_window: contextWindow }];
      const surfaceError = providerFormError({
        mode,
        id: idInput.value,
        protocol: protocolSelect.value,
        baseUrl: baseInput.value,
        apiKey: keyInput.value,
        apiKeyEnv: envInput.value.trim(),
        models: draftModels,
      });
      if (surfaceError) {
        if (!contextInput.validity.valid) advanced.open = true;
        errorNode.textContent = surfaceError;
        errorNode.hidden = false;
        return;
      }
      const baseUrl = editing && baseInput.value.trim() === originalBaseUrl ? null : baseInput.value.trim();
      const request = {
        id: idInput.value.trim(),
        protocol: protocolSelect.value,
        base_url: baseUrl,
        api_key_env: envInput.value.trim(),
        api_key: keyInput.value ? keyInput.value : null,
        models: draftModels,
      };
      saveButton.disabled = true;
      saveButton.textContent = '正在保存…';
      errorNode.hidden = true;
      try {
        const result = await api.saveProvider({ ...providerContextNow(), mode, provider: request });
        keyInput.value = '';
        // A prior connection result described the configuration that just
        // changed; it is no longer evidence for the new one.
        providerTest = null;
        providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: providerState.request };
        close();
        toast(editing ? `Provider ${request.id} 已更新` : `Provider ${request.id} 已添加`, { tone: 'success', holdMs: 2600 });
        renderProviderSetup();
        renderComposerMeta();
        if ($('settings-dialog').open) renderSettings();
        controls();
      } catch (saveError) {
        errorNode.textContent = saveError?.message ?? '保存失败';
        errorNode.hidden = false;
        saveButton.disabled = false;
        saveButton.textContent = '保存';
      }
    },
  });
  dialog.addEventListener('close', () => { keyInput.value = ''; clearDiscovery(); }, { once: true });

  discoverButton.addEventListener('click', async () => {
    saveErrorNode.hidden = true;
    const surfaceError = providerFormError({
      mode: 'add',
      id: idInput.value || 'draft',
      protocol: protocolSelect.value,
      baseUrl: baseInput.value,
      apiKey: keyInput.value,
      apiKeyEnv: envInput.value.trim(),
      models: [{ id: 'probe', context_window: null }],
    });
    if (surfaceError) {
      discoverStatus.textContent = surfaceError;
      discoverStatus.dataset.tone = 'error';
      return;
    }
    discoverButton.disabled = true;
    discoverStatus.textContent = '正在连接 Provider 并读取模型…';
    discoverStatus.dataset.tone = 'running';
    const request = ++discovery;
    try {
      const result = await api.listProviderModels({
        ...providerContextNow(),
        id: null,
        provider: {
          id: idInput.value.trim() || 'draft',
          protocol: protocolSelect.value,
          base_url: baseInput.value.trim(),
          api_key_env: envInput.value.trim() || null,
          api_key: keyInput.value ? keyInput.value : null,
        },
      });
      if (request !== discovery) return;
      const view = connectionPresentation(result);
      if (result.status === 'ok') {
        const suggestedModel = presets.find(candidate => candidate.id === (editing ? provider.id : choice))?.suggested_model ?? '';
        const selection = listingModelSelection({
          models: view.models,
          suggestedModel,
          currentValue: modelInput.value,
        });
        modelOptions.replaceChildren();
        modelSelect.replaceChildren();
        modelSelect.append(el('option', undefined, '选择一个模型'));
        for (const model of view.models) {
          const label = model === suggestedModel ? `${model}（推荐）` : model;
          const option = el('option', undefined, label);
          option.value = model;
          modelOptions.append(option);
          modelSelect.append(option.cloneNode(true));
        }
        modelSelect.hidden = view.models.length === 0;
        modelListRow.hidden = modelSelect.hidden;
        modelSelect.value = view.models.includes(suggestedModel) ? suggestedModel : '';
        modelInput.value = selection.value;
        const truncatedNote = result.truncated ? '（仅显示前 2000 个）' : '';
        discoverStatus.textContent = `${selection.notice}${truncatedNote}`;
        discoverStatus.dataset.tone = selection.tone;
      } else {
        discoverStatus.textContent = view.message;
        discoverStatus.dataset.tone = view.tone;
      }
    } catch (discoverError) {
      if (request !== discovery) return;
      discoverStatus.textContent = discoverError?.message ?? '读取模型失败';
      discoverStatus.dataset.tone = 'error';
    } finally {
      if (request === discovery) discoverButton.disabled = false;
    }
  });
}

function openAddModelDialog(provider) {
  if (!provider) return;
  const body = el('div', 'provider-editor-body provider-editor-compact');
  const modelSelect = editorSelect([], null);
  modelSelect.hidden = true;
  const modelInput = editorInput('', { placeholder: '例如 glm-5.3', maxLength: 128, list: 'add-model-options' });
  modelInput.setAttribute('aria-label', '模型 ID');
  modelSelect.setAttribute('aria-label', '模型列表');
  const modelListRow = discoveredModelField(modelSelect);
  const modelOptions = el('datalist');
  modelOptions.id = 'add-model-options';
  const contextInput = editorInput('', { type: 'number', placeholder: '例如 131072', maxLength: 12 });
  contextInput.min = '1024';
  contextInput.max = '16777216';
  contextInput.setAttribute('aria-label', '上下文窗口');
  const discoverButton = el('button', 'button secondary small', '获取模型');
  discoverButton.type = 'button';
  const discoverStatus = el('span', 'provider-discover-status');
  discoverStatus.setAttribute('role', 'status');
  const advanced = el('details', 'provider-editor-advanced');
  const advancedFields = el('div', 'provider-editor-fields');
  advancedFields.append(editorField('上下文窗口', contextInput, '未知模型可填写，留空使用默认值。'));
  advanced.append(el('summary', undefined, '高级'), advancedFields);
  modelSelect.addEventListener('change', () => { if (modelSelect.value) modelInput.value = modelSelect.value; });
  body.append(
    editorCaption('模型'),
    providerModelEntry(modelInput, discoverButton),
    modelListRow,
    discoverStatus,
    modelOptions,
    advanced,
  );
  const { dialog, error: saveErrorNode } = providerEditorDialog({
    title: `为 ${provider.id} 添加模型`,
    body,
    saveLabel: '添加',
    onSave: async ({ error: errorNode, save: saveButton, close }) => {
      const id = modelInput.value.trim();
      const context = contextInput.value.trim() === '' ? null : Number(contextInput.value);
      const formError = providerFormError({
        mode: 'add',
        id: provider.id,
        protocol: provider.protocol,
        baseUrl: provider.base_url,
        apiKey: null,
        apiKeyEnv: provider.api_key_env ?? '',
        models: [{ id, context_window: context }],
      });
      if (formError) {
        if (!contextInput.validity.valid) advanced.open = true;
        errorNode.textContent = formError;
        errorNode.hidden = false;
        return;
      }
      saveButton.disabled = true;
      saveButton.textContent = '正在添加…';
      errorNode.hidden = true;
      try {
        const result = await api.saveProvider({
          ...providerContextNow(),
          mode: 'edit',
          provider: {
            id: provider.id,
            protocol: provider.protocol,
            base_url: null,
            api_key_env: provider.api_key_env ?? '',
            api_key: null,
            models: [{ id, context_window: context }],
          },
        });
        providerTest = null;
        providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: providerState.request };
        close();
        toast(`模型 ${id} 已添加`, { tone: 'success', holdMs: 2400 });
        if ($('settings-dialog').open) renderSettings();
        renderProviderSetup();
      } catch (saveError) {
        errorNode.textContent = saveError?.message ?? '添加失败';
        errorNode.hidden = false;
        saveButton.disabled = false;
        saveButton.textContent = '添加';
      }
    },
  });
  discoverButton.addEventListener('click', async () => {
    saveErrorNode.hidden = true;
    discoverButton.disabled = true;
    discoverStatus.textContent = '正在读取模型列表…';
    discoverStatus.dataset.tone = 'running';
    try {
      const result = await api.listProviderModels({ ...providerContextNow(), id: provider.id, provider: null });
      if (!dialog.open) return;
      const view = connectionPresentation(result);
      if (result.status === 'ok') {
        modelOptions.replaceChildren();
        modelSelect.replaceChildren();
        modelSelect.append(el('option', undefined, '选择一个模型'));
        for (const model of view.models) {
          const option = el('option', undefined, model);
          option.value = model;
          modelOptions.append(option);
          modelSelect.append(option.cloneNode(true));
        }
        modelSelect.hidden = view.models.length === 0;
        modelListRow.hidden = modelSelect.hidden;
        discoverStatus.textContent = `已读取 ${view.models.length} 个模型`;
        discoverStatus.dataset.tone = 'success';
      } else {
        discoverStatus.textContent = view.message;
        discoverStatus.dataset.tone = view.tone;
      }
    } catch (discoverError) {
      discoverStatus.textContent = discoverError?.message ?? '读取模型失败';
      discoverStatus.dataset.tone = 'error';
    } finally {
      discoverButton.disabled = false;
    }
  });
}

/* --------------------------------------------------------------- skills */

// The Skills projection is one runtime answer per selected session. Both the
// settings page and the composer's slash catalog read it, so the two surfaces
// cannot disagree about what exists or whether it is usable.

function emptySkillRead(owner) {
  return { owner, status: 'idle', data: null, error: null, id: null, at: 0 };
}

const SKILL_QUIET_REFRESH_MS = 5000;

function requestHomeSkills({ force = false } = {}) {
  if (current?.session.id) return;
  const key = selection?.id ?? '';
  if (!force && homeSkills.key === key && homeSkills.status === 'pending') return;
  if (!force && homeSkills.key === key && (homeSkills.status === 'ready' || homeSkills.status === 'failed') && Date.now() - homeSkills.at < SKILL_QUIET_REFRESH_MS) return;
  const keep = homeSkills.key === key ? homeSkills.skills : [];
  homeSkills = { key, status: 'pending', skills: keep, at: homeSkills.at };
  api.skillCatalog(key || null).then(result => {
    if (current?.session.id || (selection?.id ?? '') !== key) return;
    homeSkills = {
      key,
      status: 'ready',
      skills: Array.isArray(result?.skills) ? result.skills : [],
      at: Date.now(),
    };
    refreshCommandMenu();
  }).catch(error => {
    if ((selection?.id ?? '') !== key) return;
    homeSkills = { key, status: 'failed', skills: [], at: Date.now() };
    toast(error?.message ?? '无法读取技能', { tone: 'warning', holdMs: 4000 });
  });
}

function requestSkills({ quiet = false, force = false } = {}) {
  if (!current) return;
  const owner = current.session.id;
  if (skillRead?.owner !== owner) skillRead = emptySkillRead(owner);
  if (!force && skillRead.status === 'pending' && skillRead.id) return;
  // A failed read is not retried by every repaint; the page's 刷新 button and
  // the next explicit action ask again.
  if (!force && skillRead.status === 'unknown') return;
  if (quiet && !force && skillRead.status === 'confirmed' && Date.now() - skillRead.at < SKILL_QUIET_REFRESH_MS) return;
  const id = crypto.randomUUID();
  skillRead = { ...skillRead, status: 'pending', id, error: null };
  if ($('settings-dialog').open && settingsSection === 'presets') paintSkills();
  api.deliver(commandEnvelope(owner, { type: 'list_skills', session_id: owner, query_id: id }, current.session.last_sequence ?? 0))
    .then(result => {
      if (!result?.ok) throw new Error(result?.error?.message ?? 'Runtime 拒绝了技能查询');
    })
    .catch(error => {
      if (skillRead?.owner !== owner || skillRead?.id !== id) return;
      skillRead = { ...skillRead, status: 'unknown', error: error.message };
      paintSkills();
    });
}

function selectSkill(name) {
  const owner = current?.session.id;
  if (!owner) return;
  const id = crypto.randomUUID();
  skillDetail = { owner, name, id, status: 'pending', data: null, error: null };
  paintSkills();
  api.deliver(commandEnvelope(owner, { type: 'get_skill', session_id: owner, name, query_id: id }, current.session.last_sequence ?? 0))
    .then(result => {
      if (!result?.ok) throw new Error(result?.error?.message ?? 'Runtime 拒绝了技能详情查询');
    })
    .catch(error => {
      if (skillDetail?.owner !== owner || skillDetail?.id !== id) return;
      skillDetail = { ...skillDetail, status: 'failed', error: error.message };
      paintSkills();
    });
}

function consumeSkillEvent(frame) {
  const owner = current?.session.id;
  if (!owner) return false;
  const list = skillListAnswer(frame, owner);
  if (list && skillRead?.owner === owner && skillRead.id === list.queryId) {
    skillRead = { ...skillRead, status: 'confirmed', data: list, error: null, at: Date.now() };
    paintSkills();
    // The menu may be open while discovery finishes; rebuild its candidates
    // from the same answer instead of leaving a stale empty list.
    refreshCommandMenu();
    renderConversation();
    return true;
  }
  const detail = skillDetailAnswer(frame, owner);
  if (detail && skillDetail?.owner === owner && skillDetail.id === detail.queryId) {
    skillDetail = {
      ...skillDetail,
      status: detail.error ? 'failed' : 'confirmed',
      data: detail.skill,
      error: detail.error,
    };
    paintSkills();
    return true;
  }
  return false;
}

function consumeReviewEvent(frame) {
  const owner = current?.session?.id;
  if (!owner || frame?.event !== 'runtime') return false;
  const data = frame.data;
  const type = String(data?.type ?? '');
  if (!type.startsWith('review_') || frame.session_id !== owner) return false;
  if (type === 'review_scopes_loaded') {
    if (!reviewFacts || reviewFacts.owner !== owner || reviewFacts.id !== data.query_id) return true;
    if (reviewFacts.timer) clearTimeout(reviewFacts.timer);
    const facts = data.facts ?? {};
    // The recommendation is only valid for the workspace it was read from.
    reviewFacts = { owner, id: data.query_id, status: 'confirmed', facts, error: null, timer: null };
    paintReviewDialog();
    return true;
  }
  if (type === 'review_report_loaded') {
    for (const [queryId, pending] of reviewReportQueries) {
      if (pending.owner !== owner || pending.reviewId !== data.report?.summary?.id) continue;
      clearTimeout(pending.timer);
      reviewReportQueries.delete(queryId);
    }
    return false; // the report itself is applied to the conversation state
  }
  if (type === 'review_history_loaded') {
    // One outstanding index query at a time: an answer to a superseded query
    // is not applied, so two session opens cannot interleave.
    if (!reviewHistoryQueryId || data.query_id !== reviewHistoryQueryId) return true;
    reviewHistoryQueryId = null;
    return false; // reconciled into the conversation state by applyEvent
  }
  if (type === 'review_scope_required') {
    // Only a bare/auto request reaches this. The words the person typed ride
    // along; the dialog re-issues the same focus against a chosen object.
    openReviewDialog({ focus: String(data.focus ?? '') });
    return true;
  }
  return false;
}

function paintSkills() {
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
}

/** A session change invalidates every projected row: a Skill is resolved for
 *  one workspace and one trust store view, never carried across. */
function resetSkillsForSessionChange() {
  skillRead = null;
  skillDetail = null;
  if (current) requestSkills({ quiet: true });
}

function searchFormFromData(data) {
  return {
    enabled: data.configured ? true : false,
    provider: data.provider ?? 'deepseek',
    apiKey: '',
    clearApiKey: false,
    apiKeyEnv: data.api_key_env ?? '',
    baseUrl: data.base_url ?? '',
    maxResults: data.max_results ?? 5,
    timeoutMs: data.timeout_ms ?? 15000,
  };
}

async function refreshSearchSettings() {
  const request = ++searchState.request;
  searchState = { ...searchState, status: 'loading', error: null, request };
  try {
    const data = await api.searchSettings();
    if (request !== searchState.request) return;
    searchState = { status: 'ready', data, error: null, request };
    if (!searchForm) searchForm = searchFormFromData(data);
  } catch (error) {
    if (request !== searchState.request) return;
    searchState = { status: 'error', data: null, error: error?.message ?? '无法读取搜索设置', request };
  }
  if ($('settings-dialog').open && settingsSection === 'search') renderSettings();
}

function searchKeyState(data) {
  if (searchForm?.clearApiKey) return '保存后将清除已存储的 Key';
  if (data.api_key_configured) return '已在配置文件中保存（不会回显）';
  if (data.env_present) return `桌面端已读取环境变量 ${data.api_key_env}`;
  if (data.configured && data.api_key_env) {
    return `桌面端未读取到环境变量 ${data.api_key_env}。Runtime 缺少搜索凭据时不会提供网页搜索工具。可在这里填写并保存搜索 API Key。`;
  }
  return '启用网页搜索后可填写 API Key，或使用已设置的环境变量。';
}

function searchNumberInput(value, min, max, label, onChange) {
  const input = el('input', 'settings-input search-number');
  input.type = 'number';
  input.min = String(min);
  input.max = String(max);
  input.step = '1';
  input.value = String(value);
  input.setAttribute('aria-label', label);
  input.addEventListener('change', () => {
    const number = Number(input.value);
    if (!Number.isInteger(number) || number < min || number > max) {
      toast(`${label}必须在 ${min}–${max} 之间`, { tone: 'error', holdMs: 3200 });
      input.value = String(value);
      return;
    }
    onChange(number);
  });
  return input;
}

function renderSearchSettings(content) {
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '搜索'));
  content.append(head);
  content.append(el(
    'p',
    'settings-lead',
    '未启用时 Agent 没有 web_search。启用后请求发往所选服务，保存时写入全局 config.toml 并通知 Runtime 重新加载。',
  ));
  if (searchState.status !== 'ready') {
    if (searchState.status === 'error') {
      content.append(el('div', 'settings-note', `读取搜索设置失败：${searchState.error}`));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => refreshSearchSettings());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', '正在读取搜索设置…'));
      if (searchState.status === 'idle') void refreshSearchSettings();
    }
    return;
  }
  const data = searchState.data;
  if (!searchForm) searchForm = searchFormFromData(data);
  const form = searchForm;
  const group = el('div', 'settings-group');
  group.append(settingRow(
    '启用网页搜索',
    '关闭后 Agent 不再获得 web_search。',
    switchControl(form.enabled, value => {
      form.enabled = value;
      renderSettings();
    }, { label: '启用网页搜索' }),
  ));
  const providerOptions = data.defaults.map(item => ({ value: item.id, label: item.label }));
  group.append(settingRow(
    '搜索服务',
    '与对话模型无关。换服务需要对应的 Key。',
    menuControl(form.provider, providerOptions, value => {
      form.provider = value;
      renderSettings();
    }, { disabled: !form.enabled, label: '搜索服务' }),
  ));
  const keyWrap = el('div', 'search-key');
  const keyInput = el('input', 'settings-input');
  keyInput.type = 'password';
  keyInput.autocomplete = 'off';
  keyInput.spellcheck = false;
  keyInput.maxLength = 16384;
  keyInput.placeholder = data.api_key_configured || data.env_present ? '输入新 Key 以替换' : '输入 API Key';
  keyInput.disabled = !form.enabled || form.clearApiKey;
  keyInput.value = form.apiKey;
  keyInput.setAttribute('aria-label', '搜索 API Key');
  keyInput.addEventListener('input', () => { form.apiKey = keyInput.value; });
  keyWrap.append(keyInput);
  if (data.api_key_configured && !form.clearApiKey) {
    const clear = el('button', 'button ghost small', '清除已保存的 Key');
    clear.type = 'button';
    clear.disabled = !form.enabled;
    clear.addEventListener('click', () => {
      form.clearApiKey = true;
      form.apiKey = '';
      renderSettings();
    });
    keyWrap.append(clear);
  }
  group.append(settingRow('API Key', searchKeyState(data), keyWrap));
  const advanced = el('details', 'search-advanced');
  if (form.advancedOpen) advanced.open = true;
  advanced.addEventListener('toggle', () => { form.advancedOpen = advanced.open; });
  advanced.append(el('summary', undefined, '高级设置'));
  advanced.append(settingRow('Key 环境变量', '留空使用所选服务的默认变量；保存在配置里的 Key 优先于环境变量。', (() => {
    const input = el('input', 'settings-input');
    input.value = form.apiKeyEnv;
    input.maxLength = 256;
    input.disabled = !form.enabled;
    input.setAttribute('aria-label', 'Key 环境变量');
    input.addEventListener('input', () => { form.apiKeyEnv = input.value.trim(); });
    return input;
  })()));
  advanced.append(settingRow('API 地址', '留空使用所选服务的默认地址；只接受 http(s) URL。', (() => {
    const input = el('input', 'settings-input');
    input.value = form.baseUrl;
    input.maxLength = 2048;
    input.disabled = !form.enabled;
    input.placeholder = data.defaults.find(item => item.id === form.provider)?.base_url ?? '';
    input.setAttribute('aria-label', 'API 地址');
    input.addEventListener('input', () => { form.baseUrl = input.value.trim(); });
    return input;
  })()));
  advanced.append(settingRow('结果数量', '每次搜索最多返回的来源数（1–50）。', searchNumberInput(form.maxResults, 1, 50, '结果数量', value => { form.maxResults = value; })));
  advanced.append(settingRow('超时（毫秒）', '单次搜索请求的超时（1–600000）。', searchNumberInput(form.timeoutMs, 1, 600000, '超时', value => { form.timeoutMs = value; })));
  group.append(advanced);
  const saveRow = el('div', 'search-save-row');
  if (searchSaveNote) saveRow.append(el('span', `search-save-note ${searchSaveNote.tone ?? ''}`, searchSaveNote.text));
  const save = el('button', 'button primary', searchSaving ? '正在保存…' : '保存搜索设置');
  save.type = 'button';
  save.disabled = searchSaving;
  save.addEventListener('click', () => saveSearchSettings());
  saveRow.append(save);
  group.append(saveRow);
  content.append(group);
}

async function saveSearchSettings() {
  if (searchSaving || !searchForm) return;
  const form = searchForm;
  if (form.enabled && !form.provider) { toast('请选择搜索服务', { tone: 'error', holdMs: 3000 }); return; }
  if (form.enabled && !form.apiKey && !form.clearApiKey && !form.apiKeyEnv && !searchState.data?.api_key_configured && !searchState.data?.env_present) {
    toast('请填写 API Key 或 Key 环境变量', { tone: 'error', holdMs: 3600 });
    return;
  }
  searchSaving = true;
  searchSaveNote = { text: '正在写入配置…', tone: '' };
  renderSettings();
  try {
    const payload = { enabled: form.enabled };
    if (form.enabled) {
      payload.provider = form.provider;
      payload.api_key = form.apiKey ? form.apiKey : null;
      payload.clear_api_key = form.clearApiKey;
      payload.api_key_env = form.apiKeyEnv;
      payload.base_url = form.baseUrl;
      payload.max_results = form.maxResults;
      payload.timeout_ms = form.timeoutMs;
    }
    const result = await api.saveSearch(payload);
    searchState = { status: 'ready', data: result, error: null, request: searchState.request };
    searchForm = searchFormFromData(result);
    searchForm.advancedOpen = form.advancedOpen;
    const reload = result.runtime_reload ?? {};
    if (reload.requested) searchSaveNote = { text: '已保存，Runtime 已请求重新加载；下一回合生效。', tone: 'ok' };
    else if (reload.reason === 'no_runtime') searchSaveNote = { text: '已保存；当前没有运行中的 Runtime，下次启动时生效。', tone: 'ok' };
    else if (reload.reason === 'request_failed') searchSaveNote = { text: `已保存；Runtime 重载请求失败：${reload.message ?? '未知原因'}`, tone: 'error' };
    else searchSaveNote = { text: '已保存。', tone: 'ok' };
    toast('搜索设置已保存', { tone: 'success', holdMs: 1800 });
  } catch (error) {
    searchSaveNote = { text: `保存失败：${error?.message ?? '未知错误'}`, tone: 'error' };
    toast('搜索设置保存失败', { tone: 'error', holdMs: 3800 });
  } finally {
    searchSaving = false;
    if ($('settings-dialog').open && settingsSection === 'search') renderSettings();
  }
}

async function refreshAgentOptions() {
  const request = ++agentOptionsState.request;
  agentOptionsState = { ...agentOptionsState, status: 'loading', error: null, request };
  try {
    const data = await api.agentOptions();
    if (request !== agentOptionsState.request) return;
    agentOptionsState = { status: 'ready', data, error: null, request };
    if (!agentOptionsForm) agentOptionsForm = { ...data };
  } catch (error) {
    if (request !== agentOptionsState.request) return;
    agentOptionsState = { status: 'error', data: null, error: error?.message ?? '无法读取执行选项', request };
  }
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
}

async function saveAgentOptions() {
  if (agentOptionsSaving || !agentOptionsForm) return;
  agentOptionsSaving = true;
  agentOptionsNote = { text: '正在保存…', tone: '' };
  renderSettings();
  try {
    const result = await api.saveAgentOptions({ ...agentOptionsForm });
    agentOptionsState = { status: 'ready', data: result, error: null, request: agentOptionsState.request };
    agentOptionsForm = {
      delegation: result.delegation,
      co_author: result.co_author,
      prompt_suggestions: result.prompt_suggestions,
      away_summary: result.away_summary,
    };
    const reload = result.runtime_reload ?? {};
    if (reload.requested) agentOptionsNote = { text: '已保存，Runtime 已请求重新加载；下一回合生效。', tone: 'ok' };
    else if (reload.reason === 'no_runtime') agentOptionsNote = { text: '已保存；当前没有运行中的 Runtime，下次启动时生效。', tone: 'ok' };
    else if (reload.reason === 'request_failed') agentOptionsNote = { text: `已保存；Runtime 重载请求失败：${reload.message ?? '未知原因'}`, tone: 'error' };
    else agentOptionsNote = { text: '已保存。', tone: 'ok' };
    toast('执行选项已保存', { tone: 'success', holdMs: 1600 });
  } catch (error) {
    agentOptionsNote = { text: `保存失败：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    agentOptionsSaving = false;
    if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  }
}

async function refreshThinkingSettings() {
  const request = ++thinkingSettingsState.request;
  thinkingSettingsState = { ...thinkingSettingsState, status: 'loading', error: null, request };
  try {
    const data = await api.thinkingSettings();
    if (request !== thinkingSettingsState.request) return;
    thinkingSettingsState = { status: 'ready', data, error: null, request };
    if (thinkingDraft === undefined || thinkingDraft === null) thinkingDraft = data.configured;
  } catch (error) {
    if (request !== thinkingSettingsState.request) return;
    thinkingSettingsState = { status: 'error', data: null, error: error?.message ?? '无法读取 Thinking 默认', request };
  }
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
}

async function saveThinkingSettings() {
  if (thinkingSaving) return;
  thinkingSaving = true;
  thinkingNote = null;
  try {
    const result = await api.saveThinkingSettings({ level: thinkingDraft ?? null });
    thinkingSettingsState = { status: 'ready', data: result, error: null, request: thinkingSettingsState.request };
    thinkingDraft = result.configured ?? null;
    const reload = result.runtime_reload ?? {};
    if (reload.requested) thinkingNote = { text: '已保存，Runtime 已请求重新加载；下一回合生效。', tone: 'ok' };
    else if (reload.reason === 'no_runtime') thinkingNote = { text: '已保存；当前没有运行中的 Runtime，下次启动时生效。', tone: 'ok' };
    else if (reload.reason === 'request_failed') thinkingNote = { text: `已保存；Runtime 重载请求失败：${reload.message ?? '未知原因'}`, tone: 'error' };
    else thinkingNote = { text: '已保存。', tone: 'ok' };
    toast('Thinking 默认已保存', { tone: 'success', holdMs: 1600 });
  } catch (error) {
    thinkingNote = { text: `保存失败：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    thinkingSaving = false;
    if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  }
}

function renderThinkingSettings(content) {
  content.append(el('h3', 'settings-block-title', '全局 Thinking 默认'));
  content.append(el(
    'p',
    'settings-lead',
    '新会话未单独指定时的思考强度。模型配置和 /thinking 优先，写不了该强度时退回自动。',
  ));
  if (thinkingSettingsState.status !== 'ready') {
    if (thinkingSettingsState.status === 'error') {
      content.append(el('div', 'settings-note', `读取 Thinking 默认失败：${thinkingSettingsState.error}`));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => void refreshThinkingSettings());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', '正在读取 Thinking 默认…'));
      if (thinkingSettingsState.status === 'idle') void refreshThinkingSettings();
    }
    return;
  }
  if (thinkingDraft === null || thinkingDraft === undefined) thinkingDraft = thinkingSettingsState.data.configured ?? null;
  const data = thinkingSettingsState.data;
  const labels = { auto: '自动', off: '关闭', minimal: '最低', low: '低', medium: '中', high: '高', max: '最高' };
  const options = [
    { value: null, label: data.configured === null ? `跟随默认（${labels[data.effective] ?? data.effective}）` : '跟随默认（高）' },
    ...(data.choices ?? []).map(level => ({ value: level, label: labels[level] ?? level })),
  ];
  const group = el('div', 'settings-group');
  group.append(settingRow('默认强度', '选择显式默认，或移除默认让模型使用产品默认（高）', menuControl(thinkingDraft, options, value => {
    thinkingDraft = value;
    renderSettings();
  }, { label: 'Thinking 默认强度' })));
  const row = el('div', 'search-save-row');
  if (thinkingNote) row.append(el('span', `search-save-note ${thinkingNote.tone ?? ''}`, thinkingNote.text));
  const save = el('button', 'button primary', thinkingSaving ? '正在保存…' : '保存 Thinking 默认');
  save.type = 'button';
  save.disabled = thinkingSaving;
  save.addEventListener('click', () => void saveThinkingSettings());
  row.append(save);
  group.append(row);
  content.append(group);
}

async function refreshBrowserSettings() {
  const request = ++browserSettingsState.request;
  browserSettingsState = { ...browserSettingsState, status: 'loading', error: null, request };
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  try {
    const data = await api.browserSettings();
    if (request !== browserSettingsState.request) return;
    const previousLanguage = browserSettingsState.data?.language;
    if (previousLanguage !== data.language) browserProfileNote = null;
    browserSettingsState = { status: 'ready', data, error: null, request };
    if (browserDraft === undefined) browserDraft = data.configured ?? null;
    // The authoritative verification state now lives in the refreshed view;
    // drop completed local overlays but keep in-flight tests.
    for (const [id, state] of browserTestStates) {
      if (state.status === 'done' || state.status === 'cancelled') browserTestStates.delete(id);
    }
  } catch (error) {
    if (request !== browserSettingsState.request) return;
    browserSettingsState = { status: 'error', data: null, error: error?.message ?? '无法读取浏览器配置', request };
  }
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
}

async function saveBrowserSettings(override) {
  if (browserSaving) return;
  const value = override !== undefined ? override : (browserDraft ?? null);
  const isEn = browserSettingsState.data?.language === 'en';
  browserSaving = true;
  browserNote = null;
  try {
    const result = await api.saveBrowserSettings({ default: value });
    browserSettingsState = { status: 'ready', data: result, error: null, request: browserSettingsState.request };
    browserDraft = result.configured ?? null;
    browserNote = {
      text: isEn
        ? 'Saved. Applied from the next turn without restarting the Runtime.'
        : '已保存，从下一回合起生效，无需重启 Runtime。',
      tone: 'ok',
    };
    toast(isEn ? 'Browser default saved' : '浏览器默认已保存', { tone: 'success', holdMs: 1800 });
  } catch (error) {
    browserNote = {
      text: `${isEn ? 'Save failed' : '保存失败'}：${error?.message ?? (isEn ? 'unknown error' : '未知错误')}`,
      tone: 'error',
    };
  } finally {
    browserSaving = false;
    if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  }
}

function browserText(isEn, en, zh) {
  return isEn ? en : zh;
}

function browserVerificationState(item) {
  return item?.verification?.state ?? 'unverified';
}

function browserVerificationBadge(item, isEn) {
  const state = browserVerificationState(item);
  if (state === 'unverified') return browserText(isEn, 'Discovered · not verified', '已发现 · 待首次启动验证');
  if (state === 'verifying') return browserText(isEn, 'Testing connection…', '正在测试连接…');
  if (state === 'verified') return browserText(isEn, 'Verified · usable', '已验证 · 可使用');
  if (state === 'partial') return browserText(isEn, 'Verified · partial', '已验证 · 部分可用');
  if (state === 'unsupported') return browserText(isEn, 'Unsupported', '当前原生不支持');
  return browserText(isEn, 'Verification failed', '验证失败');
}

function consumeBrowserTestEvent(frame) {
  if (frame.event !== 'browser_test') return false;
  const data = frame.data ?? {};
  const testId = data.test_id;
  const candidate = data.candidate;
  const result = data.result ?? {};
  const state = browserTestStates.get(candidate);
  if (!state || state.testId !== testId) return true;
  if (state.status === 'cancelled') {
    // Late result for an explicitly cancelled test must not replace it.
    void refreshBrowserSettings();
    return true;
  }
  let next = state;
  if (state.status === 'cancelling') {
    const cancelledNow = result.state === 'failed' && result.kind === 'cancelled';
    next = { ...state, status: cancelledNow ? 'cancelled' : 'done', result };
  } else if (state.status === 'testing') {
    next = { ...state, status: 'done', result };
  }
  browserTestStates.set(candidate, next);
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  void refreshBrowserSettings();
  return true;
}

async function startBrowserTest(item) {
  if (browserTestStates.get(item.id)?.status === 'testing') return;
  const testId = `bt-${Date.now().toString(36)}-${++browserTestSeq}`;
  browserTestStates.set(item.id, { testId, status: 'testing', detail: { ...item } });
  browserNote = null;
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  try {
    await api.startBrowserTest({ test_id: testId, candidate: item.id });
  } catch (error) {
    const current = browserTestStates.get(item.id);
    if (current?.testId === testId) {
      browserTestStates.delete(item.id);
      browserNote = { text: `${browserText(browserSettingsState.data?.language === 'en', 'Test failed to start', '无法开始测试')}：${error?.message ?? 'unknown error'}`, tone: 'error' };
    }
    if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  }
}

async function cancelBrowserTest(item) {
  const state = browserTestStates.get(item.id);
  if (!state || state.status !== 'testing') return;
  const testId = state.testId;
  browserTestStates.set(item.id, { ...state, status: 'cancelling' });
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  try {
    await api.cancelBrowserTest({ test_id: testId });
  } catch (error) {
    browserNote = { text: `取消测试失败：${error?.message ?? '未知错误'}`, tone: 'error' };
  }
  const current = browserTestStates.get(item.id);
  if (current?.testId === testId && current.status === 'cancelling') {
    browserTestStates.set(item.id, { ...current, status: 'cancelled', result: { state: 'failed', kind: 'cancelled' } });
    void refreshBrowserSettings();
  }
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
}

async function addCustomBrowser() {
  if (browserCustomBusy) return;
  const isEn = browserSettingsState.data?.language === 'en';
  browserCustomBusy = true;
  browserNote = null;
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  try {
    const result = await api.addCustomBrowser({});
    if (result === null) {
      browserNote = { text: browserText(isEn, 'Add cancelled.', '已取消添加。'), tone: null };
    } else if (result && typeof result === 'object') {
      browserSettingsState = { status: 'ready', data: result, error: null, request: browserSettingsState.request };
      browserDraft = result.configured ?? browserDraft;
      const added = result.added;
      browserNote = {
        text: browserText(isEn, `Added ${added?.name ?? 'browser'}. Run Test connection to verify it.`, `已添加 ${added?.name ?? '浏览器'}，请点击“测试连接”验证。`),
        tone: 'ok',
      };
      toast(browserText(isEn, 'Browser added', '已添加浏览器'), { tone: 'success' });
    }
  } catch (error) {
    browserNote = { text: `${browserText(isEn, 'Add failed', '添加失败')}：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    browserCustomBusy = false;
    if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  }
}

async function removeCustomBrowser(item) {
  if (browserCustomBusy) return;
  const isEn = browserSettingsState.data?.language === 'en';
  browserCustomBusy = true;
  browserNote = null;
  if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  try {
    const result = await api.removeCustomBrowser({ id: item.id });
    browserSettingsState = { status: 'ready', data: result, error: null, request: browserSettingsState.request };
    browserDraft = result.configured ?? null;
    const cleared = result.removed?.default_cleared === true;
    browserNote = {
      text: cleared
        ? browserText(isEn, 'Manual browser removed and its default setting cleared. The browser application itself was not deleted.', '已移除手动浏览器，并清除了它的默认浏览器设置。浏览器应用本身未被删除。')
        : browserText(isEn, 'Manual browser configuration removed. The browser application itself was not deleted.', '已移除手动浏览器配置。浏览器应用本身未被删除。'),
      tone: 'ok',
    };
    toast(browserText(isEn, 'Browser configuration removed', '已移除浏览器配置'), { tone: 'success' });
  } catch (error) {
    browserNote = { text: `${browserText(isEn, 'Remove failed', '移除失败')}：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    browserCustomBusy = false;
    if ($('settings-dialog').open && settingsSection === 'presets') renderSettings();
  }
}

function browserSourceLabel(source, isEn) {
  const labels = {
    launch_services: ['Launch Services', '系统注册（Launch Services）'],
    system_application: ['System Applications', '系统应用目录'],
    user_application: ['User Applications', '用户应用目录'],
    standard_install: ['Standard install path', '标准安装位置'],
    path: ['PATH', 'PATH'],
    desktop_entry: ['Desktop entry', '桌面条目'],
    registry: ['System registry', '系统注册表'],
    app_path: ['App Paths', 'App Paths'],
    flatpak: ['Flatpak', 'Flatpak'],
    snap: ['Snap', 'Snap'],
    manual: ['Manual', '手动添加'],
  };
  const entry = labels[source];
  if (!entry) return source;
  return isEn ? entry[0] : entry[1];
}


function browserProfileKindLabel(kind, isEn) {
  if (kind === 'persistent') return browserText(isEn, 'Persistent', '持久化');
  if (kind === 'temporary') return browserText(isEn, 'Temporary', '临时');
  if (kind === 'legacy') return browserText(isEn, 'Legacy', '旧版兼容');
  return kind;
}

function browserProfileModeLabel(mode, isEn) {
  return mode === 'headed'
    ? browserText(isEn, 'Headed', '有界面')
    : browserText(isEn, 'Headless', '无界面');
}

function browserProfileStateLabel(profile, isEn) {
  const owner = profile.owner ? ` · ${profile.owner}` : '';
  const labels = {
    closed: browserText(isEn, 'Closed', '未打开'),
    starting: browserText(isEn, 'Starting…', '启动中…'),
    in_use: browserText(isEn, 'In use', '使用中'),
    busy: browserText(isEn, 'Busy (another process)', '被其他任务占用'),
    disconnected: browserText(isEn, 'Disconnected', '已断开'),
    closing: browserText(isEn, 'Closing…', '正在关闭…'),
    invalid: browserText(isEn, 'Configuration invalid', '配置失效'),
    unavailable: browserText(isEn, 'Unavailable', '浏览器不可用'),
  };
  return `${labels[profile.state] ?? profile.state}${owner}`;
}

function browserProfileBrowserLabel(profile) {
  const browser = profile.browser ?? {};
  const family = browser.product ?? browser.family ?? 'browser';
  const channel = browser.channel ? ` · ${browser.channel}` : '';
  const candidate = browser.candidate_id ? ` · ${browser.candidate_id}` : '';
  return `${family}${channel}${candidate}`;
}

async function refreshBrowserProfiles(silent = false) {
  const request = ++browserProfilesState.request;
  if (!silent) {
    browserProfilesState = { ...browserProfilesState, status: 'loading', error: null, request };
    paintBrowserProfilesSection();
  }
  try {
    const data = await api.browserProfiles();
    if (request !== browserProfilesState.request) return;
    const fingerprint = JSON.stringify(data);
    const changed = fingerprint !== browserProfilesFingerprint;
    browserProfilesState = { status: 'ready', data, error: null, request };
    if (!silent || changed) {
      browserProfilesFingerprint = fingerprint;
      paintBrowserProfilesSection();
    }
  } catch (error) {
    if (request !== browserProfilesState.request) return;
    if (silent) return;
    browserProfilesState = { status: 'error', data: null, error: error?.message ?? '无法读取浏览器环境', request };
    paintBrowserProfilesSection();
  }
}

function paintBrowserProfilesSection(focusFirst = false) {
  const host = $('browser-profiles-section');
  if (!host) return;
  const scroll = host.getBoundingClientRect?.().top;
  host.replaceChildren();
  renderBrowserProfilesSection(host);
  if (focusFirst) {
    const first = host.querySelector('input, button, select');
    if (first) first.focus({ preventScroll: true });
  }
  if (scroll !== undefined && window.scrollY > 0) {
    // Keep the settings content scroll stable after a section repaint.
  }
}

function profileBrowserChoices() {
  const data = browserSettingsState.data;
  const choices = [];
  const seen = new Set();
  for (const item of data?.discovered ?? []) {
    if (!item?.id || !item.available || item.state !== 'candidate') continue;
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    const label = item.product
      ? `${item.label}${item.channel && item.channel !== 'stable' ? ` · ${item.channel}` : ''}`
      : item.label;
    choices.push({ value: item.id, label });
  }
  for (const option of data?.options ?? []) {
    if (!option?.id || seen.has(option.id) || !option.available) continue;
    seen.add(option.id);
    choices.push({ value: option.id, label: option.label });
  }
  if (!choices.length) {
    const fallback = data?.effective ?? 'chrome';
    choices.push({ value: fallback, label: data?.effective_label ?? fallback });
  }
  return choices;
}

function defaultProfileBrowserSelector() {
  const data = browserSettingsState.data;
  const choices = profileBrowserChoices();
  const preferred = data?.configured ?? data?.effective ?? choices[0]?.value;
  return choices.find(choice => choice.value === preferred)?.value ?? choices[0]?.value ?? 'chrome';
}

function editorBrowserSelectorFor(profile) {
  const browser = profile.browser ?? {};
  if (browser.product) {
    const match = (browserSettingsState.data?.discovered ?? []).find(item =>
      item.product === browser.product && item.channel === browser.channel && item.available && item.state === 'candidate');
    if (match) return match.id;
    return browser.product;
  }
  return browser.candidate_id ?? defaultProfileBrowserSelector();
}

function openProfileEditor(profile = null, legacy = null) {
  browserProfileNote = null;
  browserProfileConfirm = null;
  if (profile) {
    browserProfileEditor = {
      id: profile.id,
      original: profile,
      name: profile.display_name,
      browser: editorBrowserSelectorFor(profile),
      browserChanged: false,
      mode: profile.preferred_mode,
      kind: profile.kind,
      agent_accessible: profile.agent_accessible,
      projectKey: null,
    };
  } else if (legacy) {
    browserProfileEditor = {
      id: null,
      original: null,
      name: `Legacy ${legacy.repository_name}`,
      browser: defaultProfileBrowserSelector(),
      browserChanged: true,
      mode: 'headed',
      kind: 'legacy',
      agent_accessible: true,
      projectKey: legacy.project_key,
    };
  } else {
    browserProfileEditor = {
      id: null,
      original: null,
      name: '',
      browser: defaultProfileBrowserSelector(),
      browserChanged: true,
      mode: 'headless',
      kind: 'persistent',
      agent_accessible: true,
      projectKey: null,
    };
  }
  paintBrowserProfilesSection();
  requestAnimationFrame(() => {
    const host = $('browser-profiles-section');
    host?.querySelector('input[aria-label="环境名称"], input[aria-label="Environment name"]')?.focus();
    host?.scrollIntoView({ block: 'nearest' });
  });
}

async function saveBrowserProfileEditor() {
  if (browserProfileBusy || !browserProfileEditor) return;
  const isEn = browserSettingsState.data?.language === 'en';
  const name = (browserProfileEditor.name ?? '').trim();
  if (!name || name.length > 120 || /[\x00-\x1f\x7f]/.test(name)) {
    browserProfileNote = { text: browserText(isEn, 'Environment name must be 1–120 characters without control characters.', '环境名称需为 1–120 个字符且不含控制字符。'), tone: 'error' };
    paintBrowserProfilesSection();
    return;
  }
  browserProfileBusy = true;
  browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    let result;
    if (browserProfileEditor.projectKey) {
      result = await api.enableLegacyBrowserProfile({
        name,
        project_key: browserProfileEditor.projectKey,
        browser: browserProfileEditor.browser,
        mode: browserProfileEditor.mode,
        agent_accessible: browserProfileEditor.agent_accessible,
      });
    } else if (browserProfileEditor.id) {
      const payload = {
        id: browserProfileEditor.id,
        display_name: name,
        preferred_mode: browserProfileEditor.mode,
        agent_accessible: browserProfileEditor.agent_accessible,
      };
      if (browserProfileEditor.browserChanged) payload.browser = browserProfileEditor.browser;
      result = await api.updateBrowserProfile(payload);
    } else {
      result = await api.createBrowserProfile({
        name,
        browser: browserProfileEditor.browser,
        mode: browserProfileEditor.mode,
        kind: browserProfileEditor.kind,
        agent_accessible: browserProfileEditor.agent_accessible,
      });
    }
    browserProfilesState = { status: 'ready', data: result, error: null, request: browserProfilesState.request };
    browserProfilesFingerprint = JSON.stringify(result);
    browserProfileNote = {
      text: browserText(isEn, 'Saved. Applied from the next turn without restarting the Runtime.', '已保存，从下一回合起生效，无需重启 Runtime。'),
      tone: 'ok',
    };
    toast(browserText(isEn, 'Browser environment saved', '浏览器环境已保存'), { tone: 'success' });
    browserProfileEditor = null;
  } catch (error) {
    browserProfileNote = {
      text: `${browserText(isEn, 'Save failed', '保存失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function saveBrowserProfilesSettings(patch, successText) {
  if (browserProfileBusy) return;
  const isEn = browserSettingsState.data?.language === 'en';
  browserProfileBusy = true;
  browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const result = await api.saveBrowserProfilesSettings(patch);
    browserProfilesState = { status: 'ready', data: result, error: null, request: browserProfilesState.request };
    browserProfilesFingerprint = JSON.stringify(result);
    browserProfileNote = {
      text: successText ?? browserText(isEn, 'Saved. Applied from the next turn without restarting the Runtime.', '已保存，从下一回合起生效，无需重启 Runtime。'),
      tone: 'ok',
    };
    toast(browserText(isEn, 'Browser environment settings saved', '浏览器环境设置已保存'), { tone: 'success' });
  } catch (error) {
    browserProfileNote = {
      text: `${browserText(isEn, 'Save failed', '保存失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function openBrowserProfile(profile, modeOverride = null) {
  if (browserProfileBusy) return;
  const isEn = browserSettingsState.data?.language === 'en';
  browserProfileBusy = true;
  browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const request = { id: profile.id };
    if (modeOverride) request.mode = modeOverride;
    const result = await api.openBrowserProfile(request);
    browserProfilesState = { status: 'ready', data: result, error: null, request: browserProfilesState.request };
    browserProfilesFingerprint = JSON.stringify(result);
    const opened = result.opened ?? {};
    browserProfileNote = opened.mode === 'headed'
      ? { text: browserText(isEn, 'Browser window opened. Sign in yourself, then close the window; environment data is kept.', '浏览器窗口已打开。请在窗口中自行完成登录，完成后关闭窗口；环境数据会保留。'), tone: 'ok' }
      : { text: browserText(isEn, 'Environment opened in headless mode.', '环境已以无界面模式打开。'), tone: 'ok' };
  } catch (error) {
    browserProfileNote = {
      text: `${browserText(isEn, 'Open failed', '打开失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function closeBrowserProfile(profile) {
  if (browserProfileBusy) return;
  const isEn = browserSettingsState.data?.language === 'en';
  browserProfileBusy = true;
  browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const result = await api.closeBrowserProfile({ id: profile.id });
    browserProfilesState = { status: 'ready', data: result, error: null, request: browserProfilesState.request };
    browserProfilesFingerprint = JSON.stringify(result);
    browserProfileNote = {
      text: browserText(isEn, 'Browser closed gracefully; environment data is kept.', '浏览器已正常关闭；环境数据已保留。'),
      tone: 'ok',
    };
  } catch (error) {
    browserProfileNote = {
      text: `${browserText(isEn, 'Close failed', '关闭失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function confirmBrowserProfileAction() {
  if (browserProfileBusy || !browserProfileConfirm) return;
  const isEn = browserSettingsState.data?.language === 'en';
  const action = browserProfileConfirm;
  browserProfileBusy = true;
  browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const result = action.kind === 'delete'
      ? await api.deleteBrowserProfileData({ id: action.profile.id, confirm: true })
      : await api.removeBrowserProfile({ id: action.profile.id });
    browserProfilesState = { status: 'ready', data: result, error: null, request: browserProfilesState.request };
    browserProfilesFingerprint = JSON.stringify(result);
    if (action.kind === 'delete') {
      const freed = result.deleted?.freed_bytes;
      browserProfileNote = {
        text: browserText(isEn, `Browser data deleted${freed !== undefined ? ` (${freed} bytes freed)` : ''}; configuration retained.`, `浏览器数据已删除${freed !== undefined ? `（释放 ${freed} 字节）` : ''}；配置保留。`),
        tone: 'ok',
      };
      toast(browserText(isEn, 'Browser data deleted', '浏览器数据已删除'), { tone: 'success' });
    } else {
      const cleared = result.removed?.default_cleared === true;
      browserProfileNote = {
        text: cleared
          ? browserText(isEn, 'Configuration removed and default reset; browser data kept on disk.', '配置已移除并重置默认环境；浏览器数据仍保留在磁盘。')
          : browserText(isEn, 'Configuration removed; browser data kept on disk.', '配置已移除；浏览器数据仍保留在磁盘。'),
        tone: 'ok',
      };
      toast(browserText(isEn, 'Browser environment removed', '已移除浏览器环境'), { tone: 'success' });
    }
    browserProfileConfirm = null;
  } catch (error) {
    browserProfileNote = {
      text: `${browserText(isEn, 'Action failed', '操作失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

function renderBrowserProfileEditor(host, isEn) {
  const editor = browserProfileEditor;
  const card = el('div', 'settings-card browser-profile-editor');
  const header = el('div', 'browser-profile-editor-head');
  header.append(el('h3', undefined,
    editor.projectKey
      ? browserText(isEn, 'Enable legacy project data', '启用旧版项目数据')
      : editor.id
        ? browserText(isEn, 'Edit browser environment', '编辑浏览器环境')
        : browserText(isEn, 'New browser environment', '新建浏览器环境')));
  if (editor.id) header.append(el('span', 'browser-profile-id', editor.id));
  card.append(header);
  if (editor.projectKey) {
    card.append(el('p', 'settings-lead', browserText(isEn,
      'The detected legacy directory stays in place: nothing is moved, copied, renamed or deleted. Enabling only adds a named reference after explicit browser selection.',
      '检测到的旧版目录保持原位：不移动、不复制、不重命名、不删除。启用只会创建命名引用并明确选择浏览器。')));
  }
  const fields = el('div', 'browser-profile-fields');
  const nameField = el('label', 'browser-profile-field');
  nameField.append(el('span', 'setting-label', browserText(isEn, 'Name', '名称')));
  const nameInput = el('input', 'settings-input');
  nameInput.type = 'text';
  nameInput.maxLength = 120;
  nameInput.value = editor.name ?? '';
  nameInput.setAttribute('aria-label', browserText(isEn, 'Environment name', '环境名称'));
  nameInput.disabled = browserProfileBusy;
  nameInput.addEventListener('input', () => { editor.name = nameInput.value; });
  nameInput.addEventListener('keydown', event => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); browserProfileEditor = null; paintBrowserProfilesSection(); }
    if (event.key === 'Enter') { event.preventDefault(); void saveBrowserProfileEditor(); }
  });
  nameField.append(nameInput);
  fields.append(nameField);

  const choices = profileBrowserChoices();
  const browserLabel = required => browserText(isEn, required ? 'Browser (required)' : 'Browser', required ? '浏览器（必选）' : '浏览器');
  const browserOptions = choices.some(choice => choice.value === editor.browser)
    ? choices
    : [...choices, {
        value: editor.browser,
        label: editor.original ? browserProfileBrowserLabel(editor.original) : editor.browser,
      }];
  const browserField = el('label', 'browser-profile-field');
  browserField.append(el('span', 'setting-label', browserLabel(true)));
  browserField.append(menuControl(
    editor.browser,
    browserOptions,
    value => {
      editor.browser = value;
      editor.browserChanged = !editor.original || value !== editorBrowserSelectorFor(editor.original);
      paintBrowserProfilesSection();
    },
    { disabled: browserProfileBusy, label: browserText(isEn, 'Environment browser', '环境浏览器') },
  ));
  fields.append(browserField);

  const modeField = el('label', 'browser-profile-field');
  modeField.append(el('span', 'setting-label', browserText(isEn, 'Default launch mode', '默认运行模式')));
  modeField.append(menuControl(
    editor.mode,
    [
      { value: 'headless', label: browserText(isEn, 'Headless', '无界面运行') },
      { value: 'headed', label: browserText(isEn, 'Headed', '有界面运行') },
    ],
    value => { editor.mode = value; paintBrowserProfilesSection(); },
    { disabled: browserProfileBusy, label: browserText(isEn, 'Environment default mode', '环境默认运行模式') },
  ));
  fields.append(modeField);

  if (!editor.id && !editor.projectKey) {
    const kindField = el('label', 'browser-profile-field');
    kindField.append(el('span', 'setting-label', browserText(isEn, 'Type', '类型')));
    kindField.append(menuControl(
      editor.kind,
      [
        { value: 'persistent', label: browserText(isEn, 'Persistent (data kept until deleted)', '持久化（数据保留直至主动删除）') },
        { value: 'temporary', label: browserText(isEn, 'Temporary (data removed on close)', '临时（关闭时清理数据）') },
      ],
      value => { editor.kind = value; paintBrowserProfilesSection(); },
      { disabled: browserProfileBusy, label: browserText(isEn, 'Environment type', '环境类型') },
    ));
    fields.append(kindField);
  }
  const accessibleField = el('label', 'browser-profile-field browser-profile-switch');
  accessibleField.append(el('span', 'setting-label', browserText(isEn, 'Allow Agent use', '允许 Agent 使用')));
  accessibleField.append(switchControl(editor.agent_accessible, value => {
    editor.agent_accessible = value;
  }, { disabled: browserProfileBusy, label: browserText(isEn, 'Allow Agent use', '允许 Agent 使用') }));
  fields.append(accessibleField);
  card.append(fields);
  if (editor.original?.last_browser_version) {
    card.append(el('p', 'settings-lead', browserText(isEn,
      `Last verified browser version: ${editor.original.last_browser_version}`,
      `上次验证的浏览器版本：${editor.original.last_browser_version}`)));
  }
  const actions = el('div', 'browser-profile-actions');
  const cancel = el('button', 'button ghost small', browserText(isEn, 'Cancel', '取消'));
  cancel.type = 'button';
  cancel.disabled = browserProfileBusy;
  cancel.addEventListener('click', () => { browserProfileEditor = null; browserProfileNote = null; paintBrowserProfilesSection(); });
  const save = el('button', 'button primary small', browserProfileBusy
    ? browserText(isEn, 'Saving…', '正在保存…')
    : editor.projectKey
      ? browserText(isEn, 'Enable environment', '启用为环境')
      : browserText(isEn, 'Save environment', '保存环境'));
  save.type = 'button';
  save.disabled = browserProfileBusy;
  save.addEventListener('click', () => void saveBrowserProfileEditor());
  actions.append(cancel, save);
  card.append(actions);
  host.append(card);
}

function renderBrowserProfileConfirm(host, isEn) {
  const confirm = browserProfileConfirm;
  const deleting = confirm.kind === 'delete';
  const card = el('div', 'settings-card browser-profile-confirm');
  card.append(el('h3', undefined, deleting
    ? browserText(isEn, `Delete browser data for "${confirm.profile.display_name}"?`, `删除「${confirm.profile.display_name}」的浏览器数据？`)
    : browserText(isEn, `Remove configuration for "${confirm.profile.display_name}"?`, `移除「${confirm.profile.display_name}」的配置？`)));
  card.append(el('p', 'browser-profile-warning', deleting
    ? browserText(isEn,
      'This permanently deletes the browser profile data kept by this environment (cookies, localStorage, IndexedDB and site data). It cannot be undone. The browser application, other environments and your personal browser are not deleted.',
      '此操作会永久删除该环境保存的浏览器数据（Cookies、localStorage、IndexedDB 与站点数据），无法恢复。不会删除浏览器应用、其他环境或你的日常浏览器。')
    : browserText(isEn,
      'The configuration entry is removed, but the browser data stays on disk. No browser application or other environment is deleted.',
      '只移除环境配置，浏览器数据仍保留在磁盘。不会删除浏览器应用或其他环境。')));
  const actions = el('div', 'browser-profile-actions');
  const cancel = el('button', 'button ghost small', browserText(isEn, 'Cancel', '取消'));
  cancel.type = 'button';
  cancel.dataset.action = 'cancel-confirm';
  cancel.disabled = browserProfileBusy;
  cancel.addEventListener('click', () => { browserProfileConfirm = null; browserProfileNote = null; paintBrowserProfilesSection(); });
  const submit = el('button', deleting ? 'button danger small' : 'button primary small',
    browserProfileBusy
      ? browserText(isEn, 'Working…', '正在处理…')
      : deleting
        ? browserText(isEn, 'Delete data', '确认删除数据')
        : browserText(isEn, 'Remove configuration', '确认移除配置'));
  submit.type = 'button';
  submit.disabled = browserProfileBusy;
  submit.addEventListener('click', () => void confirmBrowserProfileAction());
  actions.append(cancel, submit);
  card.append(actions);
  host.append(card);
  requestAnimationFrame(() => cancel.focus({ preventScroll: true }));
}

function renderBrowserProfilesSection(host) {
  const isEn = browserSettingsState.data?.language === 'en';
  const titleRow = el('div', 'browser-profiles-title');
  titleRow.append(el('h3', 'settings-block-title', browserText(isEn, 'Browser environments', '浏览器环境')));
  const refresh = el('button', 'button ghost small', browserText(isEn, 'Refresh', '刷新'));
  refresh.type = 'button';
  refresh.disabled = browserProfilesState.status === 'loading' || browserProfileBusy;
  refresh.addEventListener('click', () => void refreshBrowserProfiles());
  titleRow.append(refresh);
  host.append(titleRow);
  host.append(el('p', 'settings-lead', browserText(
    isEn,
    'Named Agent browser environments keep separate browser data and sign-in state. Normal tasks use an isolated temporary environment automatically without configuration. This configures Agent browser environments, not the manual browser panel.',
    '命名环境使用独立的浏览器数据与登录状态；普通任务无需配置，会自动使用隔离的临时环境。这里配置的是 Agent 浏览器环境，不是右侧手动浏览器。',
  )));
  if (browserProfilesState.status === 'loading' || browserProfilesState.status === 'idle') {
    host.append(el('div', 'settings-note', browserText(isEn, 'Reading browser environments…', '正在读取浏览器环境…')));
    if (browserProfilesState.status === 'idle') void refreshBrowserProfiles();
    return;
  }
  if (browserProfilesState.status === 'error') {
    host.append(el('div', 'settings-note', `${browserText(isEn, 'Failed to read browser environments', '读取浏览器环境失败')}：${browserProfilesState.error}`));
    return;
  }
  const data = browserProfilesState.data;
  const profiles = data.profiles ?? [];
  const group = el('div', 'settings-group');
  const defaultOptions = [
    {
      value: 'ephemeral',
      label: browserText(isEn, 'Temporary isolated environment (per session)', '临时隔离环境（按会话）'),
    },
    ...profiles.map(profile => ({
      value: profile.id,
      label: `${profile.display_name} (${profile.id})`,
    })),
  ];
  if (!defaultOptions.some(option => option.value === data.default_environment)) {
    defaultOptions.push({ value: data.default_environment, label: data.default_environment });
  }
  group.append(settingRow(
    browserText(isEn, 'Default environment', '默认环境'),
    browserText(isEn, 'Used by new top-level sessions when no environment is named. Child agents always start with their own temporary environment.', '新顶层会话未显式指定环境时使用；子 Agent 始终从自己的临时环境开始。'),
    menuControl(
      data.default_environment,
      defaultOptions,
      value => void saveBrowserProfilesSettings({ default_environment: value }),
      { disabled: browserProfileBusy, label: browserText(isEn, 'Default browser environment', '默认浏览器环境') },
    ),
  ));
  group.append(settingRow(
    browserText(isEn, 'Temporary launch mode', '临时环境运行模式'),
    browserText(isEn, 'Headed shows a real browser window; headless runs in the background. Mode changes apply to new launches only.', '有界面会显示真实浏览器窗口；无界面在后台运行。模式修改只影响后续启动。'),
    menuControl(
      data.ephemeral_mode,
      [
        { value: 'headless', label: browserText(isEn, 'Headless', '无界面运行') },
        { value: 'headed', label: browserText(isEn, 'Headed', '有界面运行') },
      ],
      value => void saveBrowserProfilesSettings({ ephemeral_mode: value }),
      { disabled: browserProfileBusy, label: browserText(isEn, 'Temporary launch mode', '临时环境运行模式') },
    ),
  ));
  host.append(group);

  const list = el('div', 'browser-profile-list');
  if (!profiles.length) {
    list.append(el('div', 'settings-note', browserText(
      isEn,
      'No named browser environments yet. Normal tasks automatically use a temporary environment and need no configuration.',
      '还没有命名浏览器环境。普通任务会自动使用临时环境，无需配置。',
    )));
  }
  for (const profile of profiles) {
    const row = el('div', 'browser-profile-item');
    row.dataset.profileId = profile.id;
    const head = el('div', 'browser-discovery-head');
    const names = el('div', 'browser-profile-names');
    names.append(el('div', 'browser-discovery-name', profile.display_name));
    names.append(el('div', 'browser-profile-id', profile.id));
    head.append(names);
    const badges = el('span', 'browser-discovery-badges');
    if (data.default_environment === profile.id) {
      badges.append(el('span', 'browser-status-badge default', browserText(isEn, 'Default', '默认')));
    }
    const stateClass = profile.state === 'invalid' ? 'invalid' : profile.state === 'closed' ? 'candidate' : 'verified';
    badges.append(el('span', `browser-status-badge ${stateClass}`, browserProfileStateLabel(profile, isEn)));
    head.append(badges);
    row.append(head);
    const meta = [
      browserProfileBrowserLabel(profile),
      browserProfileKindLabel(profile.kind, isEn),
      browserProfileModeLabel(profile.preferred_mode, isEn),
    ];
    if (profile.data_present) meta.push(browserText(isEn, 'data on disk', '数据在磁盘'));
    if (!profile.agent_accessible) meta.push(browserText(isEn, 'hidden from Agent', 'Agent 不可选'));
    if (profile.last_browser_version) meta.push(`${browserText(isEn, 'last version', '上次版本')} ${profile.last_browser_version}`);
    row.append(el('div', 'browser-discovery-meta', meta.join(' · ')));
    if (profile.reason) row.append(el('div', 'browser-discovery-reason', profile.reason));
    if (profile.kind === 'legacy') {
      row.append(el('div', 'browser-discovery-reason', browserText(isEn, 'References the original legacy directory in place; data was not moved or copied.', '原位引用原始旧版目录；数据未移动或复制。')));
    }
    const actions = el('div', 'browser-discovery-actions');
    const desktopOwned = profile.state === 'in_use' && profile.owner === 'desktop';
    if (desktopOwned) {
      const close = el('button', 'button ghost small', browserText(isEn, 'Close browser', '关闭浏览器'));
      close.type = 'button';
      close.disabled = browserProfileBusy;
      close.addEventListener('click', () => void closeBrowserProfile(profile));
      actions.append(close);
    } else {
      const blocked = ['in_use', 'busy', 'starting', 'disconnected', 'invalid'].includes(profile.state);
      const open = el('button', 'button ghost small',
        blocked && profile.state === 'in_use'
          ? browserText(isEn, 'In use', '使用中')
          : blocked && profile.state === 'busy'
            ? browserText(isEn, 'Busy', '占用中')
            : profile.state === 'starting'
              ? browserText(isEn, 'Starting…', '启动中…')
              : profile.preferred_mode === 'headed'
                ? browserText(isEn, 'Open browser', '打开浏览器')
                : browserText(isEn, 'Open (headless)', '打开（无界面）'));
      open.type = 'button';
      open.disabled = browserProfileBusy || blocked;
      open.addEventListener('click', () => void openBrowserProfile(profile));
      actions.append(open);
    }
    if (data.default_environment !== profile.id) {
      const setDefault = el('button', 'button ghost small', browserText(isEn, 'Set default', '设为默认'));
      setDefault.type = 'button';
      setDefault.disabled = browserProfileBusy;
      setDefault.addEventListener('click', () => void saveBrowserProfilesSettings({ default_environment: profile.id }));
      actions.append(setDefault);
    }
    const edit = el('button', 'button ghost small', browserText(isEn, 'Edit', '编辑'));
    edit.type = 'button';
    edit.disabled = browserProfileBusy;
    edit.addEventListener('click', () => openProfileEditor(profile));
    actions.append(edit);
    const occupied = ['in_use', 'busy', 'starting'].includes(profile.state);
    const remove = el('button', 'button ghost small', browserText(isEn, 'Remove config', '移除配置'));
    remove.type = 'button';
    remove.disabled = browserProfileBusy || occupied;
    remove.addEventListener('click', () => {
      browserProfileEditor = null;
      browserProfileNote = null;
      browserProfileConfirm = { kind: 'remove', profile };
      paintBrowserProfilesSection();
    });
    actions.append(remove);
    const removeData = el('button', 'button ghost small', browserText(isEn, 'Delete data…', '删除数据…'));
    removeData.type = 'button';
    removeData.disabled = browserProfileBusy || occupied || profile.state === 'invalid' || !profile.data_present;
    removeData.addEventListener('click', () => {
      browserProfileEditor = null;
      browserProfileNote = null;
      browserProfileConfirm = { kind: 'delete', profile };
      paintBrowserProfilesSection();
    });
    actions.append(removeData);
    row.append(actions);
    list.append(row);
  }
  host.append(list);

  const pendingLegacy = (data.legacy_candidates ?? []).filter(candidate => !candidate.adopted_profile_id);
  if (pendingLegacy.length) {
    host.append(el('h3', 'settings-block-title', browserText(isEn, 'Legacy project data', '旧版项目数据')));
    host.append(el('p', 'settings-lead', browserText(
      isEn,
      'Detected browser data from earlier versions remains in its original location. It is not used by default and is never deleted automatically.',
      '检测到旧版本保存的浏览器数据，仍在原位置。默认不会使用，也永远不会自动删除。',
    )));
    const legacyList = el('div', 'browser-profile-list');
    for (const candidate of pendingLegacy) {
      const row = el('div', 'browser-profile-item');
      const head = el('div', 'browser-discovery-head');
      head.append(el('span', 'browser-discovery-name', candidate.repository_name));
      head.append(el('span', 'browser-status-badge candidate', browserText(isEn, 'Kept in place', '原位保留')));
      row.append(head);
      row.append(el('div', 'browser-discovery-meta', `${browserText(isEn, 'project', '项目')} ${candidate.project_key}`));
      const actions = el('div', 'browser-discovery-actions');
      const enable = el('button', 'button ghost small', browserText(isEn, 'Enable as environment…', '启用为环境…'));
      enable.type = 'button';
      enable.disabled = browserProfileBusy;
      enable.addEventListener('click', () => openProfileEditor(null, candidate));
      actions.append(enable);
      row.append(actions);
      legacyList.append(row);
    }
    host.append(legacyList);
  }

  const createRow = el('div', 'search-save-row');
  const create = el('button', 'button primary small', browserText(isEn, 'New environment', '新建环境'));
  create.type = 'button';
  create.disabled = browserProfileBusy || !!browserProfileEditor;
  create.addEventListener('click', () => openProfileEditor());
  createRow.append(create);
  if (browserProfileNote) {
    createRow.append(el('span', `search-save-note ${browserProfileNote.tone ?? ''}`, browserProfileNote.text));
  }
  host.append(createRow);
  if (browserProfileConfirm) renderBrowserProfileConfirm(host, isEn);
  if (browserProfileEditor) renderBrowserProfileEditor(host, isEn);
}

setInterval(() => {
  const dialog = $('settings-dialog');
  if (!dialog?.open || settingsSection !== 'presets' || browserProfilesState.status !== 'ready') return;
  if (browserProfileBusy || browserProfileEditor || browserProfileConfirm) return;
  const section = $('browser-profiles-section');
  const active = document.activeElement;
  if (section && active && section.contains(active) && active.tagName === 'INPUT') return;
  void refreshBrowserProfiles(true);
}, 2000);

function appendBrowserProfilesSection(content) {
  const host = el('div', 'browser-profiles-section');
  host.id = 'browser-profiles-section';
  content.append(host);
  if (browserProfilesState.status === 'idle') {
    void refreshBrowserProfiles();
  } else {
    renderBrowserProfilesSection(host);
  }
}

function renderBrowserSettings(content) {
  const isEn = browserSettingsState.data?.language === 'en';
  content.append(el('h3', 'settings-block-title', browserText(isEn, 'Agent browser', 'Agent 浏览器')));
  content.append(el(
    'p',
    'settings-lead',
    browserText(
      isEn,
      'The browser used by the browser tools, separate from the manual browser panel. Automatic selection prefers a qualified system default, then Chrome, Edge and Chromium; Safari stays opt-in. Configuration applies from the next turn without restarting the Runtime.',
      'browser 工具用的浏览器，不是右侧手动面板。自动选择会优先使用合格的系统默认浏览器，否则按 Chrome、Edge、Chromium 选择；Safari 需要显式开启。配置从下一回合起生效，无需重启 Runtime。重新扫描列表无需重启。',
    ),
  ));
  if (browserSettingsState.status !== 'ready') {
    if (browserSettingsState.status === 'error') {
      content.append(el('div', 'settings-note', `${browserText(isEn, 'Failed to read browser configuration', '读取浏览器配置失败')}：${browserSettingsState.error}`));
      const retry = el('button', 'button ghost small', browserText(isEn, 'Retry', '重试'));
      retry.type = 'button';
      retry.addEventListener('click', () => void refreshBrowserSettings());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', browserText(isEn, 'Reading available browsers…', '正在读取可驱动的浏览器…')));
      if (browserSettingsState.status === 'idle') void refreshBrowserSettings();
    }
    return;
  }
  if (browserDraft === undefined) browserDraft = browserSettingsState.data.configured ?? null;
  const data = browserSettingsState.data;
  const effectiveLabel = data.effective_label ?? data.options?.find(option => option.id === data.effective)?.label ?? data.configured_label ?? data.effective;
  const options = [
    {
      value: null,
      label: browserText(
        isEn,
        effectiveLabel ? `Auto (current: ${effectiveLabel})` : 'Auto',
        effectiveLabel ? `自动（当前：${effectiveLabel}）` : '自动',
      ),
    },
    ...(data.options ?? []).map(option => ({
      value: option.id,
      label: option.label,
      badge: option.available ? (option.state === 'candidate' ? browserText(isEn, 'verify on launch', '待启动验证') : null) : browserText(isEn, 'unavailable', '不可用'),
      disabled: false,
    })),
  ];
  const optionIds = new Set(options.map(option => option.value));
  for (const item of data.discovered ?? []) {
    if (!item?.id || optionIds.has(item.id)) continue;
    optionIds.add(item.id);
    options.push({
      value: item.id,
      label: item.product ? `${item.label} · ${item.id}` : item.label,
      badge: item.available ? browserVerificationBadge(item, isEn) : browserText(isEn, 'unavailable', '不可用'),
      disabled: false,
    });
  }
  const rescan = el('button', 'button ghost small', browserText(isEn, 'Rescan', '重新扫描'));
  rescan.type = 'button';
  rescan.setAttribute('aria-label', '重新扫描浏览器');
  rescan.disabled = browserSaving;
  rescan.addEventListener('click', () => void refreshBrowserSettings());
  const add = el('button', 'button ghost small', browserCustomBusy ? browserText(isEn, 'Adding…', '正在添加…') : browserText(isEn, 'Add browser', '添加浏览器'));
  add.type = 'button';
  add.setAttribute('aria-label', browserText(isEn, 'Add browser', '添加浏览器'));
  add.disabled = browserCustomBusy;
  add.addEventListener('click', () => void addCustomBrowser());
  const group = el('div', 'settings-group');
  group.append(settingRow(
    browserText(isEn, 'Default browser', '默认浏览器'),
    browserText(isEn, 'Used when a browser tool call does not name a browser', 'Agent 浏览器调用未显式指定产品时使用'),
    menuControl(browserDraft, options, value => {
      browserDraft = value;
      renderSettings();
    }, { label: browserText(isEn, 'Agent default browser', 'Agent 默认浏览器') }),
  ));
  for (const option of data.options ?? []) {
    if (option.note) group.append(el('div', 'settings-note', `${option.label}：${option.note}`));
  }
  const row = el('div', 'search-save-row');
  row.append(rescan, add);
  if (browserNote) row.append(el('span', `search-save-note ${browserNote.tone ?? ''}`, browserNote.text));
  const save = el('button', 'button primary', browserSaving ? browserText(isEn, 'Saving…', '正在保存…') : browserText(isEn, 'Save browser default', '保存浏览器默认'));
  save.type = 'button';
  save.disabled = browserSaving;
  save.addEventListener('click', () => void saveBrowserSettings());
  row.append(save);
  group.append(row);
  content.append(group);

  content.append(el('h3', 'settings-block-title', browserText(isEn, 'Discovered browsers', '发现的浏览器')));
  content.append(el(
    'p',
    'settings-lead',
    browserText(
      isEn,
      'Read-only scan of system registrations, standard application directories and PATH; it never executes candidates. Protocol and capability facts appear only after a real isolated test connection or first use.',
      '只读扫描系统注册、标准应用目录与 PATH；不执行候选程序，也不会启动浏览器。协议与操作能力只在真实隔离测试连接或首次使用后标记。',
    ),
  ));
  const discovered = data.discovered ?? [];
  if (!discovered.length) {
    content.append(el('div', 'settings-note', browserText(isEn, 'No browser candidates discovered. Install a supported browser and click Rescan.', '没有发现浏览器候选。安装受支持的浏览器后点击“重新扫描”。')));
    appendBrowserProfilesSection(content);
    return;
  }
  const list = el('div', 'browser-discovery-list');
  for (const item of discovered) {
    const available = item.available !== false && item.state === 'candidate';
    const verificationState = browserVerificationState(item);
    const testState = browserTestStates.get(item.id);
    const testing = testState && (testState.status === 'testing' || testState.status === 'cancelling');
    const cancelled = testState?.status === 'cancelled';
    const badgeClass = available
      ? (verificationState === 'verified' || verificationState === 'partial' ? 'verified' : 'candidate')
      : (item.state === 'invalid' ? 'invalid' : 'unsupported');
    const badgeText = available
      ? (testing
          ? browserText(isEn, 'Testing connection…', '正在测试连接…')
          : cancelled
            ? browserText(isEn, 'Test cancelled', '测试已取消')
            : browserVerificationBadge(item, isEn))
      : (item.state === 'invalid' ? browserText(isEn, 'Unavailable', '不可用') : browserText(isEn, 'Not natively supported', '当前原生不支持'));
    const row = el('div', 'browser-discovery-item');
    row.dataset.candidateId = item.id;
    const head = el('div', 'browser-discovery-head');
    head.append(el('span', 'browser-discovery-name', item.label));
    const badges = el('span', 'browser-discovery-badges');
    if (item.is_os_default) badges.append(el('span', 'browser-status-badge default', browserText(isEn, 'System default', '系统默认')));
    badges.append(el('span', `browser-status-badge ${badgeClass}`, badgeText));
    head.append(badges);
    row.append(head);
    const meta = [];
    if (item.channel && item.channel !== 'stable') meta.push(`${browserText(isEn, 'channel', '渠道')} ${item.channel}`);
    if (item.version) meta.push(`${browserText(isEn, 'version', '版本')} ${item.version}`);
    if (item.source) meta.push(`${browserText(isEn, 'source', '来源')} ${browserSourceLabel(item.source, isEn)}`);
    if (item.trust === 'unverified') meta.push(browserText(isEn, 'unverified source', '未验证来源'));
    if (item.auto_eligible) meta.push(browserText(isEn, 'auto-selectable', '可自动选择'));
    if (meta.length) row.append(el('div', 'browser-discovery-meta', meta.join(' · ')));
    if (item.reason) row.append(el('div', 'browser-discovery-reason', item.reason));
    if (cancelled) row.append(el('div', 'browser-discovery-reason', browserText(isEn, 'Test connection cancelled; late results are ignored.', '测试连接已取消；迟到的结果不会覆盖。')));
    if (item.identity_reason && item.source !== 'manual' && !item.auto_eligible) {
      row.append(el('div', 'browser-discovery-reason', `${browserText(isEn, 'Not auto-selected', '不会自动选择')}：${item.identity_reason}`));
    }
    const verification = item.verification;
    if (verification && verification.state !== 'unverified' && verification.state !== 'verifying') {
      if (verification.state === 'verified' || verification.state === 'partial') {
        const protocol = verification.protocol ? ` · ${verification.protocol}` : '';
        const version = verification.version ? ` ${verification.version}` : '';
        const unsupported = (verification.capabilities ?? []).filter(cap => cap.state === 'unsupported').map(cap => cap.name);
        const line = `${browserText(isEn, 'Verified', '验证结果')}：${verification.state === 'partial' ? browserText(isEn, 'partial capabilities', '部分能力可用') : browserText(isEn, 'usable', '可使用')}${protocol}${version}${unsupported.length ? browserText(isEn, `; unsupported: ${unsupported.join(', ')}`, `；不支持：${unsupported.join('、')}`) : ''}`;
        row.append(el('div', 'browser-discovery-reason', line));
      } else {
        const kind = verification.kind ? ` [${verification.kind}]` : '';
        const message = verification.message ? `：${verification.message}` : '';
        row.append(el('div', 'browser-discovery-reason', `${browserText(isEn, 'Verification', '验证')}${kind}${message}`));
      }
    }
    const actions = el('div', 'browser-discovery-actions');
    if (available) {
      const testButton = el('button', 'button ghost small', testing ? browserText(isEn, 'Cancel test', '取消测试') : browserText(isEn, 'Test connection', '测试连接'));
      testButton.type = 'button';
      testButton.disabled = browserCustomBusy || testState?.status === 'cancelling';
      testButton.setAttribute('aria-label', `${testing ? browserText(isEn, 'Cancel test connection for ', '取消测试连接：') : browserText(isEn, 'Test connection for ', '测试连接：')}${item.label}`);
      testButton.addEventListener('click', () => {
        if (testing) void cancelBrowserTest(item);
        else void startBrowserTest(item);
      });
      actions.append(testButton);
      if (!testing) {
        const setDefault = el('button', 'button ghost small', browserText(isEn, 'Set as default', '设为默认'));
        setDefault.type = 'button';
        setDefault.disabled = browserSaving || browserCustomBusy;
        setDefault.setAttribute('aria-label', `${browserText(isEn, 'Set as default browser: ', '设为默认浏览器：')}${item.label}`);
        setDefault.addEventListener('click', () => {
          browserDraft = item.id;
          void saveBrowserSettings(item.id);
        });
        actions.append(setDefault);
      }
    }
    if (item.source === 'manual') {
      const removeButton = el('button', 'button ghost small', browserText(isEn, 'Remove', '移除'));
      removeButton.type = 'button';
      removeButton.disabled = browserCustomBusy;
      removeButton.setAttribute('aria-label', `${browserText(isEn, 'Remove manual browser configuration: ', '移除手动浏览器配置：')}${item.label}`);
      removeButton.addEventListener('click', () => void removeCustomBrowser(item));
      actions.append(removeButton);
    }
    if (actions.childNodes.length) row.append(actions);
    if (item.path || item.signature || item.publisher || verification?.capabilities?.length) {
      const details = el('details', 'browser-discovery-details');
      details.append(el('summary', undefined, browserText(isEn, 'Path and technical facts', '路径与技术信息')));
      if (item.path) details.append(el('div', 'browser-discovery-path', item.path));
      const technical = [];
      if (item.signature && item.signature !== 'unknown') technical.push(`${browserText(isEn, 'signature', '签名')} ${item.signature}`);
      if (item.publisher) technical.push(`${browserText(isEn, 'publisher', '发布者')} ${item.publisher}`);
      if (item.trust) technical.push(`${browserText(isEn, 'trust', '信任')} ${item.trust}`);
      if (item.protocol_hint) technical.push(`${browserText(isEn, 'protocol hint', '协议提示')} ${item.protocol_hint}`);
      if (verification?.protocol) technical.push(`${browserText(isEn, 'protocol', '协议')} ${verification.protocol}${verification.version ? ` ${verification.version}` : ''}`);
      if (verification?.capabilities?.length) {
        const supported = verification.capabilities.filter(cap => cap.state === 'supported').map(cap => cap.name);
        const unsupported = verification.capabilities.filter(cap => cap.state === 'unsupported').map(cap => cap.name);
        if (supported.length) technical.push(`${browserText(isEn, 'capabilities', '能力')} ${supported.join(', ')}`);
        if (unsupported.length) technical.push(`${browserText(isEn, 'unsupported', '不支持')} ${unsupported.join(', ')}`);
        const unverified = verification.capabilities.filter(cap => cap.state === 'unverified').map(cap => cap.name);
        if (unverified.length) technical.push(`${browserText(isEn, 'unverified', '暂未验证')} ${unverified.join(', ')}`);
      }
      if (technical.length) details.append(el('div', 'browser-discovery-path', technical.join(' · ')));
      row.append(details);
    }
    list.append(row);
  }
  content.append(list);
  appendBrowserProfilesSection(content);
}

function renderAgentOptions(content) {
  content.append(el('h3', 'settings-block-title', '执行与协作'));
  content.append(el(
    'p',
    'settings-lead',
    '作用于之后的回合，写入全局 config.toml。',
  ));
  if (agentOptionsState.status !== 'ready') {
    if (agentOptionsState.status === 'error') {
      content.append(el('div', 'settings-note', `读取执行选项失败：${agentOptionsState.error}`));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => refreshAgentOptions());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', '正在读取执行选项…'));
      if (agentOptionsState.status === 'idle') void refreshAgentOptions();
    }
    return;
  }
  if (!agentOptionsForm) agentOptionsForm = { ...agentOptionsState.data };
  const form = agentOptionsForm;
  const group = el('div', 'settings-group');
  const toggle = (key, label, desc) => group.append(settingRow(label, desc, switchControl(form[key], value => {
    form[key] = value;
    renderSettings();
  }, { label })));
  toggle('delegation', '允许委派子智能体', '关闭后模型不再获得 spawn_agent，已有子任务不受影响。');
  toggle('co_author', 'Git 提交署名', 'Agent 提交时追加 CodeLeveler 与模型署名；关闭后只保留提交者。');
  toggle('prompt_suggestions', '空闲输入建议', '空闲时用模型预测下一条输入；关闭后不再发起该调用。');
  toggle('away_summary', '回合后摘要', '每回合结束后生成一行回顾；关闭后不再发起该调用。');
  const row = el('div', 'search-save-row');
  if (agentOptionsNote) row.append(el('span', `search-save-note ${agentOptionsNote.tone ?? ''}`, agentOptionsNote.text));
  const save = el('button', 'button primary', agentOptionsSaving ? '正在保存…' : '保存执行选项');
  save.type = 'button';
  save.disabled = agentOptionsSaving;
  save.addEventListener('click', () => saveAgentOptions());
  row.append(save);
  group.append(row);
  content.append(group);
}

function presetTabs() {
  const bar = el('div', 'settings-tabs');
  bar.setAttribute('role', 'tablist');
  bar.setAttribute('aria-label', 'Agent 与技能');
  for (const [id, label] of [['agent', 'Agent'], ['skills', '技能']]) {
    const button = el('button', 'settings-tab');
    button.type = 'button';
    button.dataset.pane = id;
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', presetPane === id ? 'true' : 'false');
    button.textContent = label;
    button.addEventListener('click', () => {
      if (presetPane === id) return;
      presetPane = id;
      renderSettings();
      $('settings-content').querySelector(`.settings-tab[data-pane="${id}"]`)?.focus({ preventScroll: true });
    });
    bar.append(button);
  }
  return bar;
}

function renderPresetSettings(content) {
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, 'Agent 与技能'));
  content.append(head, presetTabs());
  if (presetPane === 'skills') {
    renderSkillsSettings(content);
    return;
  }
  content.append(el('p', 'settings-lead', '执行模式在顶栏或输入区切换，只影响之后的回合。'));
  renderAgentOptions(content);
  renderThinkingSettings(content);
  renderBrowserSettings(content);
}

/** The Skills half of "Agent 与技能". The Runtime registry is the only row
 *  source; this section adds presentation, one refresh, and a read-only
 *  inspector. It never approves a definition: authorization happens only when
 *  an Agent's turn actually needs an untrusted package. */
function renderSkillsSettings(content) {
  content.append(el(
    'p',
    'settings-lead',
    '未信任的技能列在这里。只有 Agent 实际使用时才请求授权。',
  ));
  if (!current) {
    content.append(el('div', 'settings-note', '打开会话后可读取 Runtime 的 Skills。'));
    return;
  }
  if (skillRead?.owner !== current.session.id || skillRead.status === 'idle' || skillRead.status === 'pending') {
    content.append(el('div', 'settings-note', '正在从 Runtime 读取技能…'));
    return;
  }
  if (skillRead.status === 'unknown') {
    content.append(el('div', 'settings-note', skillRead.error ?? '技能读取失败'));
    const retry = el('button', 'button ghost small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => requestSkills({ force: true }));
    content.append(retry);
    return;
  }
  const rows = skillRead.data?.skills ?? [];
  const problems = skillRead.data?.problems ?? [];
  const head = el('div', 'provider-page-head skill-page-head');
  const counts = skillCounts(rows);
  head.append(el('div', 'provider-config-meta', `可用 ${counts.available} · 未信任 ${counts.untrusted} · 已禁用 ${counts.disabled} · 无效 ${counts.invalid}`));
  const refresh = el('button', 'button ghost small', '刷新');
  refresh.type = 'button';
  refresh.addEventListener('click', () => {
    skillDetail = null;
    requestSkills({ force: true });
  });
  head.append(refresh);
  content.append(head);
  if (!rows.length && !problems.length) {
    const empty = el('div', 'settings-card');
    empty.append(
      el('h3', undefined, '还没有技能'),
      el('p', undefined, '项目和用户目录里都没有。这里不会安装或下载。'),
    );
    content.append(empty);
  }
  for (const section of skillSections(rows)) {
    const group = el('div', 'skill-section');
    const label = el('div', 'skill-section-head');
    label.append(el('span', `skill-state ${section.tone}`), el('span', 'skill-section-label', `${section.label}（${section.rows.length}）`));
    group.append(label);
    for (const skill of section.rows) group.append(skillCard(skill));
    content.append(group);
  }
  if (problems.length) {
    content.append(el('h4', 'settings-subhead', '无法读取的目录'));
    for (const problem of problems) {
      const card = el('div', 'settings-card skill-problem');
      card.append(el('div', 'skill-name', problem.location));
      card.append(el('div', 'settings-note', `${skillScopeLabel(problem.scope)} · ${skillSourceLabel(problem.source)}：${problem.error}`));
      content.append(card);
    }
  }
}

function skillCounts(rows) {
  return {
    available: rows.filter(skill => skill.status === 'available').length,
    untrusted: rows.filter(skill => skill.status === 'untrusted').length,
    disabled: rows.filter(skill => skill.status === 'disabled').length,
    invalid: rows.filter(skill => skill.status === 'invalid').length,
  };
}

function skillCard(skill) {
  const card = el('div', 'settings-card skill-card');
  card.dataset.skill = skill.name;
  const view = skillStatusView(skill);
  const head = el('div', 'skill-card-head');
  head.append(el('span', `skill-state ${view.tone}`), el('span', 'skill-name', skill.name));
  head.append(el('span', 'provider-tag', skillSourceLabel(skill.source)));
  head.append(el('span', 'provider-tag', skillScopeLabel(skill.scope)));
  head.append(el('span', `skill-state-label ${view.tone}`, view.label));
  card.append(head);
  if (skill.description) card.append(el('div', 'skill-description', skill.description));
  if (skill.status !== 'available') card.append(el('div', 'skill-status-detail', skillStatusDetail(skill)));
  if (skill.location) {
    const location = el('div', 'skill-location', skill.location);
    location.title = skill.location;
    card.append(location);
  }
  for (const flag of skillFlags(skill)) card.append(el('span', 'provider-tag skill-flag', flag));
  if (skill.shadowed?.length) {
    const shadowed = el('div', 'settings-note');
    shadowed.textContent = `遮蔽了：${skill.shadowed.map(item => `${skillScopeLabel(item.scope)} · ${skillSourceLabel(item.source)}${item.error ? `（${item.error}）` : ''}`).join('，')}`;
    card.append(shadowed);
  }
  const actions = el('div', 'settings-actions provider-actions');
  const sameDetail = skillDetail?.name === skill.name;
  const inspect = el('button', 'button ghost small', sameDetail
    ? (skillDetail.status === 'failed' ? '重试' : '收起详情')
    : '查看详情');
  inspect.type = 'button';
  inspect.addEventListener('click', () => {
    if (sameDetail && skillDetail.status !== 'failed') {
      skillDetail = null;
      paintSkills();
      return;
    }
    selectSkill(skill.name);
  });
  actions.append(inspect);
  card.append(actions);
  if (skillDetail?.name === skill.name) card.append(skillDetailPanel());
  return card;
}

function skillDetailPanel() {
  const panel = el('div', 'skill-detail');
  if (skillDetail.status === 'pending') {
    panel.append(el('div', 'settings-note', '正在读取技能内容…'));
    return panel;
  }
  if (skillDetail.status === 'failed') {
    panel.append(el('div', 'schedule-banner error', skillDetail.error ?? '技能内容读取失败'));
    return panel;
  }
  const detail = skillDetail.data;
  if (!detail) {
    panel.append(el('div', 'settings-note', 'Runtime 没有返回技能详情。'));
    return panel;
  }
  const entry = detail.entry ?? {};
  const view = skillStatusView(entry);
  const facts = el('div', 'provider-facts');
  const ownedSlashIds = new Set(commandCatalog().filter(command => command.kind !== 'skill').map(command => command.id));
  for (const [label, value] of [
    ['来源', skillSourceLabel(entry.source)],
    ['范围', skillScopeLabel(entry.scope)],
    ['位置', entry.location],
    ['状态', view.label],
    ['斜杠调用', `/${skillSlashName(entry, ownedSlashIds)}`],
  ]) if (value) facts.append(el('span', 'provider-fact', `${label}：${value}`));
  panel.append(facts);
  if (entry.status === 'untrusted') {
    panel.append(el('div', 'schedule-banner notice', '此技能尚未被信任：下面是当前定义的预览，仅供你审阅，不会进入模型上下文。授权只会在 Agent 实际使用它时请求。'));
  }
  if (detail.body) {
    const body = el('pre', 'skill-body');
    body.textContent = detail.body;
    panel.append(body);
  } else {
    panel.append(el('div', 'settings-note', entry.reason ?? 'Runtime 没有提供技能正文。'));
  }
  if (detail.body_truncated) panel.append(el('div', 'settings-note', '预览已被截断；授权请求会展示其覆盖的完整定义内容。'));
  for (const group of skillBundledFiles(detail)) {
    const line = el('div', 'settings-note', `${group.label}：${group.rows.join('、')}`);
    panel.append(line);
  }
  return panel;
}


/* -------------------------------------------------------------- entry pages */

function openPage(kind, route) {
  if (sideMode) return;
  if (kind === 'bots' && route?.selectedBot) {
    void botsPage.openManager(route);
    return;
  }
  if (kind === 'knowledge') {
    if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
    api.openMindspace?.().catch(error => toast(`无法打开 MindSpace：${error?.message ?? error}`, { tone: 'error', holdMs: 4000 }));
    return;
  }
  if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
  if (entryPage === kind && !(kind === 'bots' && route)) { closePage(); return; }
  if (entryPage === 'automation' && kind !== 'automation') stopSchedulePolling();
  if (entryPage === 'bots' && kind !== 'bots') botsPage.close();
  entryPage = kind;
  const host = $('entry-page');
  host.hidden = false;
  host.classList.toggle('bot-entry', kind === 'bots');
  if (kind === 'automation') openSchedulesPage();
  if (kind === 'bots') {
    for (const button of document.querySelectorAll('.panel-row')) button.setAttribute('aria-current', button.dataset.panel === (route?.view === 'automations' ? 'automation' : 'bots') ? 'page' : 'false');
    void botsPage.open(host, route);
  } else {
    renderEntryPage();
  }
  renderHeader();
  renderConversationPlan();
  layout();
}
function closePage() {
  if (entryPage === 'bots') botsPage.close();
  entryPage = null;
  for (const button of document.querySelectorAll('.panel-row[aria-current]')) button.removeAttribute('aria-current');
  const host = $('entry-page');
  host.hidden = true;
  host.classList.remove('bot-entry');
  stopSchedulePolling();
  renderHeader();
  render();
}

function renderEntryPage() {
  const host = $('entry-page');
  if (!entryPage) { host.hidden = true; return; }
  if (entryPage === 'bots') return;
  host.hidden = false;
  host.classList.remove('bot-entry');
  for (const button of document.querySelectorAll('.panel-row')) button.setAttribute('aria-current', button.dataset.panel === entryPage ? 'page' : 'false');
  const page = el('div', 'entry-inner');
  renderAutomationPage(page);
  host.replaceChildren(page);
}
async function openBotSession(sessionId, workspace, route) {
  if (!sessionId) return;
  try {
    // A Bot session is owned by the runtime that serves its durable execution
    // context. Route by the session's real source (project host, or the
    // no-project host for projectless and managed sessions), never by the
    // Bot's mutable default project.
    if (route.source && route.source !== currentSource) {
      const target = route.kind === 'projectless' || route.kind === 'managed' ? null : (workspace || null);
      let switched;
      try { switched = await switchBotProject(target); }
      catch (error) { throw new Error(botText('原项目不可用或会话已失效：', 'The original project is unavailable or the session expired: ') + (error?.message || error)); }
      if (!switched || switched !== route.source) {
        throw new Error(botText('无法定位 Bot 会话的来源工作区，请重新选择项目。', 'Could not locate the source workspace for this Bot session. Choose the project again.'));
      }
      await botNav.refresh();
      if (route.shortcut && route.valid) {
        try { if (!route.valid()) return; } catch { /* navigation changed during the switch */ }
      }
    }
    await refreshTasks();
    const source = route.source || botNav.source() || currentSource;
    const task = sessionInSource(tasks, sessionId, source) || (source && {
      id: sessionId, title: route.label, source_id: source, primary_workspace: workspace,
    });
    if (!task) { toast('无法定位 Bot 会话的来源工作区', { tone: 'error', holdMs: 4000 }); return; }
    if (route.shortcut ? !route.valid() : (entryPage !== 'bots' && !botsPage.isManagerOpen())) return;
    const origin = route.transfer;
    if (origin && (origin.id !== current?.session.id || origin.source !== currentSource || origin.workspace !== workspace)) return;
    const parent = route.view?.returnSession && route.view.returnSession === botReturn?.sessionId ? botReturn : null;
    botReturn = { sessionId, source, label: route.label, view: route.view, parent, origin: origin && {
      id: origin.id, source_id: origin.source, primary_workspace: origin.workspace, scroll: origin.scroll, rightbarOpen: origin.rightbarOpen,
    } };
    await openTask(task, { executionKind: route.kind || (workspace ? 'project' : null) });
    if (!selectedTask(task)) return;
    renderComposerMeta();
    if (origin && current.session.repository === origin.workspace) appendBotDraft(origin.text);
    if (route.preview) openPreviewForPath(route.preview);
    if (route.diff) openRightbarTab('changes', {
      source: 'confirmed', workerSessionId: sessionId, workerFile: route.workerFile, title: 'Worker 历史变更',
    });
    return true;
  } catch (error) {
    toast(`无法打开 Bot 会话：${error?.message ?? error}`, { tone: 'error', holdMs: 4000 });
  }
}

/* ------------------------------------------------------- scheduled tasks */

// The runtime's schedule store is the only authority. This page holds a
// projection: every read carries a query id on the selected session's stream,
// and only this client's own answers may update it.

const SCHEDULE_FILTERS = ['all', 'enabled', 'paused', 'running', 'needs_attention', 'recent_failure'];
const SCHEDULE_WEEKDAYS = [['mon', '一'], ['tue', '二'], ['wed', '三'], ['thu', '四'], ['fri', '五'], ['sat', '六'], ['sun', '日']];

function emptyScheduleView() {
  return {
    items: [], rules: [], owner: 'all', filter: 'all', status: null, doctor: null, doctorPending: false,
    selected: null, detail: null, runs: [], runsLoaded: false,
    loading: false, loaded: false, busy: false, error: null, notice: null,
    revealActionId: null, wakeupOpen: false, emailAccounts: null,
  };
}

function scheduleSession() {
  return current?.session.id ?? null;
}

function resetScheduleProjection() {
  scheduleBoard = emptyScheduleView();
  schedulePending.clear();
  scheduleMutation = null;
  scheduleBulkOutstanding = 0;
  scheduleRefreshQueued = false;
}

function paintSchedules() {
  if (entryPage === 'automation') renderEntryPage();
}

function scheduleSendFailure(queryId, message) {
  schedulePending.delete(queryId);
  const mutation = scheduleMutation?.queryId === queryId ? scheduleMutation : null;
  if (mutation) {
    scheduleMutation = null;
    scheduleBoard.busy = false;
    mutation.reject(new Error(message));
  }
  if (scheduleBulkOutstanding > 0) scheduleBulkOutstanding -= 1;
  scheduleBoard.loading = false;
  scheduleBoard.error = message;
  paintSchedules();
}

async function sendScheduleRequest(request, { kind, id = null, queryId = crypto.randomUUID(), callback = null } = {}) {
  const sessionId = scheduleSession();
  if (!sessionId) {
    scheduleBoard.error = '先打开一个会话：定时任务通过该会话所属的运行时管理。';
    paintSchedules();
    return;
  }
  schedulePending.set(queryId, { kind, id, queryId, callback });
  if (kind === 'list' || kind === 'status') scheduleBulkOutstanding += 1;
  const command = {
    type: 'manage_schedule',
    requester_session_id: sessionId,
    query_id: queryId,
    request,
  };
  try {
    const result = await api.deliver(commandEnvelope(sessionId, command, current.session.last_sequence ?? 0));
    if (!result?.ok) scheduleSendFailure(queryId, result?.error?.message ?? '运行时拒绝了这次请求');
  } catch (error) {
    scheduleSendFailure(queryId, error.message);
  }
}

function readSchedules({ silent = false } = {}) {
  if (!scheduleSession()) return;
  if (!silent) {
    scheduleBoard.loading = true;
    scheduleBoard.error = null;
    paintSchedules();
  }
  // The page filters locally so the census stays the full runtime list.
  sendScheduleRequest({ action: 'list' }, { kind: 'list' });
  sendScheduleRequest({ action: 'status' }, { kind: 'status' });
}

function refreshSchedules() {
  if (!scheduleSession()) return;
  if (scheduleBoard.busy || scheduleBulkOutstanding > 0) {
    scheduleRefreshQueued = true;
    return;
  }
  readSchedules({ silent: scheduleBoard.loaded });
}

let ruleRead = 0;
async function readBotRules() {
  const token = ++ruleRead;
  const target = scheduleBoard;
  if (entryPage !== 'automation') return;
  const owners = botNav.bots().filter(b => b.lifecycle !== 'archived');
  try {
    const rows = await Promise.all(owners.map(async bot => {
      const answer = await botNav.request({ type: 'automation_list', bot_ref: bot.id });
      return answer.automations.map(rule => ({ ...rule, bot_id: bot.id }));
    }));
    if (token !== ruleRead || target !== scheduleBoard || entryPage !== 'automation') return;
    target.rules = rows.flat();
    target.rulesError = null;
  } catch (error) {
    if (token !== ruleRead || target !== scheduleBoard || entryPage !== 'automation') return;
    target.rules = [];
    target.rulesError = error.message;
  }
  paintSchedules();
}

function openSchedulesPage() {
  void readBotRules();
  if (!scheduleSession()) return;
  if (!schedulePollTimer) {
    schedulePollTimer = setInterval(() => {
      if (entryPage !== 'automation' || document.hidden || scheduleBoard.busy) return;
      if (scheduleBulkOutstanding > 0) return;
      readSchedules({ silent: true });
      // Run state changes asynchronously. The list poll alone would leave an
      // open detail showing "正在派发" forever after the run has finished.
      if (scheduleBoard.selected) loadScheduleDetail(scheduleBoard.selected);
    }, 5000);
  }
  if (!scheduleBoard.loaded && scheduleBulkOutstanding === 0) readSchedules({ silent: true });
  else refreshSchedules();
}

function stopSchedulePolling() {
  if (!schedulePollTimer) return;
  clearInterval(schedulePollTimer);
  schedulePollTimer = null;
}

function setScheduleFilter(filter) {
  if (!SCHEDULE_FILTERS.includes(filter) || scheduleBoard.filter === filter) return;
  scheduleBoard.filter = filter;
  const selected = scheduleBoard.items.find(item => item.id === scheduleBoard.selected);
  if (scheduleBoard.selected && (!selected || !matchesScheduleFilter(filter, selected))) {
    closeScheduleDetail();
    return;
  }
  paintSchedules();
}

function closeScheduleDetail() {
  scheduleBoard.selected = null;
  scheduleBoard.detail = null;
  scheduleBoard.runs = [];
  scheduleBoard.runsLoaded = false;
  scheduleBoard.revealActionId = null;
  scheduleBoard.emailAccounts = null;
  paintSchedules();
}

function selectSchedule(id) {
  if (scheduleBoard.selected === id) {
    closeScheduleDetail();
    return;
  }
  scheduleBoard.selected = id;
  scheduleBoard.detail = scheduleBoard.items.find(item => item.id === id) ?? null;
  scheduleBoard.runs = [];
  scheduleBoard.runsLoaded = false;
  scheduleBoard.revealActionId = null;
  scheduleBoard.emailAccounts = null;
  paintSchedules();
  loadScheduleDetail(id);
}

function loadScheduleDetail(id) {
  if (!id) return;
  sendScheduleRequest({ action: 'show', id }, { kind: 'show', id });
  sendScheduleRequest({ action: 'runs', definition: id, limit: 50 }, { kind: 'runs', id });
}

/** Ask the host whether this exact message can be sent now. The answer never
 *  creates a task; it names the provider, the sender accounts and every
 *  refusal. */
function preflightEmail(input) {
  return new Promise(resolve => {
    let settled = false;
    const finish = response => {
      if (settled) return;
      settled = true;
      resolve(response);
    };
    sendScheduleRequest(
      { action: 'email_preflight', ask_permission: true, ...input },
      { kind: 'preflight', callback: finish },
    );
    setTimeout(() => finish({ kind: 'error', message: '邮件预检超时，运行时没有回答。' }), 20_000);
  });
}

function manageSchedule(request, intent) {
  if (scheduleBoard.busy) return Promise.reject(new Error('上一个定时任务操作还在处理中。'));
  if (!scheduleSession()) return Promise.reject(new Error('先打开一个会话：定时任务通过该会话所属的运行时管理。'));
  scheduleBoard.busy = true;
  scheduleBoard.error = null;
  scheduleBoard.notice = null;
  paintSchedules();
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    scheduleMutation = { queryId, intent, resolve, reject };
    sendScheduleRequest(request, { kind: 'mutation', intent, queryId });
  });
}

function runScheduleAction(callback) {
  callback().catch(error => {
    scheduleBoard.busy = false;
    scheduleBoard.error = error.message;
    paintSchedules();
  });
}

function checkScheduleWakeup() {
  if (scheduleBoard.doctorPending) return;
  scheduleBoard.doctorPending = true;
  scheduleBoard.error = null;
  paintSchedules();
  sendScheduleRequest({ action: 'wakeup_doctor' }, { kind: 'doctor' });
}

function consumeScheduleEvent(frame) {
  if (frame.event !== 'runtime' || frame.data?.type !== 'schedule_managed') return false;
  const data = frame.data;
  if (data.requester_session_id !== scheduleSession()) return false;
  const pending = schedulePending.get(data.query_id);
  if (!pending) return false;
  schedulePending.delete(data.query_id);
  if (pending.kind === 'list' || pending.kind === 'status') {
    scheduleBulkOutstanding = Math.max(0, scheduleBulkOutstanding - 1);
  }
  const response = data.response;
  const mutation = scheduleMutation?.queryId === data.query_id ? scheduleMutation : null;
  if (mutation) {
    scheduleMutation = null;
    scheduleBoard.busy = false;
    if (response?.kind === 'error') {
      const message = response.message || '运行时拒绝了这次操作';
      scheduleBoard.error = message;
      mutation.reject(new Error(message));
    } else {
      scheduleBoard.error = null;
      // The wakeup line is the registration fact. A second "已启用系统唤醒"
      // banner would repeat it and could be read as a task grant.
      scheduleBoard.notice = mutation.intent === 'wakeup_enable' || mutation.intent === 'wakeup_disable'
        ? null
        : response?.kind === 'notification'
          ? notificationResultText(response)
          : intentLabel(mutation.intent);
      if (response?.kind === 'changed' && response.schedule) {
        if (mutation.intent === 'create') {
          scheduleBoard.selected = response.schedule.id;
          scheduleBoard.detail = response.schedule;
          scheduleBoard.runs = [];
          scheduleBoard.runsLoaded = false;
        } else if (scheduleBoard.selected === response.schedule.id) {
          scheduleBoard.detail = response.schedule;
        }
      }
      if (response?.kind === 'removed' && scheduleBoard.selected === response.id) {
        scheduleBoard.selected = null;
        scheduleBoard.detail = null;
        scheduleBoard.runs = [];
        scheduleBoard.runsLoaded = false;
        scheduleBoard.emailAccounts = null;
      }
      mutation.resolve(response);
    }
    refreshSchedules();
    if (scheduleBoard.selected) loadScheduleDetail(scheduleBoard.selected);
    paintSchedules();
    return true;
  }
  applyScheduleRead(pending, response);
  return true;
}

function applyScheduleRead(pending, response) {
  if (!response) return;
  if (pending.kind === 'doctor') scheduleBoard.doctorPending = false;
  if (response.kind === 'error') {
    scheduleBoard.error = response.message;
  } else if (pending.kind === 'list' && response.kind === 'list') {
    scheduleBoard.items = response.schedules ?? [];
    scheduleBoard.loaded = true;
    if (scheduleBoard.selected) {
      const row = scheduleBoard.items.find(item => item.id === scheduleBoard.selected);
      if (row && matchesScheduleFilter(scheduleBoard.filter, row)) scheduleBoard.detail = row;
      else {
        scheduleBoard.selected = null;
        scheduleBoard.detail = null;
        scheduleBoard.runs = [];
        scheduleBoard.runsLoaded = false;
        scheduleBoard.revealActionId = null;
        scheduleBoard.emailAccounts = null;
      }
    }
  } else if (pending.kind === 'status' && response.kind === 'status') {
    scheduleBoard.status = response.status;
  } else if (pending.kind === 'show' && response.kind === 'show') {
    if (scheduleBoard.selected === pending.id) scheduleBoard.detail = response.schedule;
  } else if (pending.kind === 'runs' && response.kind === 'runs') {
    if (scheduleBoard.selected === pending.id) {
      scheduleBoard.runs = response.runs ?? [];
      scheduleBoard.runsLoaded = true;
    }
  } else if (pending.kind === 'preflight') {
    if (pending.callback) pending.callback(response);
  } else if (pending.kind === 'doctor') {
    if (response.kind === 'doctor') {
      scheduleBoard.doctor = { healthy: response.healthy, checks: response.checks ?? [] };
      scheduleBoard.wakeupOpen = true;
    } else {
      scheduleBoard.error = response.message ?? '后台调度检查失败';
    }
  }
  if (pending.kind === 'list' || pending.kind === 'status') {
    if (scheduleBulkOutstanding === 0) {
      scheduleBoard.loading = false;
      if (scheduleRefreshQueued) {
        scheduleRefreshQueued = false;
        refreshSchedules();
      }
    }
  }
  paintSchedules();
}

/* ------------------------------------------------------- automation view */

function scheduleChip(label, tone) {
  return el('span', `schedule-chip tone-${tone}`, label);
}

function visibleSchedules() {
  const { items, rules, owner, filter } = scheduleBoard;
  return automationRows(items, rules, owner, filter);
}

function scheduleIconName(item) {
  switch (item.action?.kind) {
    case 'shell': return 'terminal';
    case 'agent': return 'bot';
    case 'native': return 'monitor';
    default: return 'clock';
  }
}

function scheduleBusyTitle() {
  return scheduleBoard.busy ? '上一个定时任务操作还在处理中。' : '';
}

function toggleScheduleEnabled(item) {
  runScheduleAction(() => manageSchedule(
    { action: item.enabled ? 'pause' : 'resume', id: item.id },
    item.enabled ? 'pause' : 'resume',
  ));
}

function requestScheduleRun(item) {
  runScheduleAction(() => manageSchedule({ action: 'run_now', id: item.id }, 'run_now'));
}

function requestTestNotification(item) {
  const request = item?.id
    ? { action: 'test_notification', id: item.id }
    : { action: 'test_notification' };
  runScheduleAction(() => manageSchedule(request, 'test_notification'));
}

function requestNotificationPermission() {
  runScheduleAction(() => manageSchedule({ action: 'request_notification_permission' }, 'request_permission'));
}

async function confirmConvertSchedule(item) {
  const parsed = item.convertible_notification;
  if (!parsed) return;
  const ok = await confirmDialog({
    title: '转为系统提醒',
    body: `把「${item.name}」从这条显示通知命令改成系统提醒。标题「${parsed.title}」，内容「${parsed.body}」。其它命令不会被转换。`,
    confirm: '转换',
  });
  if (ok) {
    runScheduleAction(() => manageSchedule({
      action: 'convert_to_notification',
      id: item.id,
      expected_revision: item.revision,
    }, 'convert'));
  }
}

function scheduleNeedsGrant(item) {
  return item.grant?.required !== false && (item.grant?.requires_regrant || !item.grant?.granted);
}

async function authorizeSchedule(item, { allowExternal = null } = {}) {
  if (item.grant?.required === false) return;
  const external = allowExternal ?? (
    item.action?.kind === 'shell'
    || item.action?.kind === 'agent'
    || item.action_kind === 'shell'
    || item.action_kind === 'agent'
  );
  const ok = await confirmDialog({
    title: '授权无人值守执行',
    body: external
      ? `授权后，「${item.name}」会在后台按计划运行，不再逐次询问。这次授权包含外部副作用，例如命令、网络或工作目录之外的动作。修改动作、模型、工作目录或触发规则后需要重新授权。`
      : `授权后，「${item.name}」会在后台按计划运行，不再逐次询问。外部副作用仍会在运行时被拒绝。修改动作、模型、工作目录或触发规则后需要重新授权。`,
    confirm: '授权',
  });
  if (ok) {
    runScheduleAction(() => manageSchedule({
      action: 'grant',
      id: item.id,
      allow_external_side_effects: external,
    }, 'grant'));
  }
}

async function confirmRemoveSchedule(item) {
  const ok = await confirmDialog({
    title: '删除定时任务',
    body: `删除「${item.name}」？已产生的运行记录会保留。`,
    confirm: '删除',
    danger: true,
  });
  if (ok) runScheduleAction(() => manageSchedule({ action: 'remove', id: item.id }, 'remove'));
}

function confirmWakeupChange(enabled) {
  if (enabled) {
    return confirmDialog({
      title: '关闭后台唤醒',
      body: '关闭后，全部定时任务仍会保留；但系统不会单独唤醒运行时，只有应用打开时才会检查待执行任务。',
      confirm: '关闭唤醒',
    });
  }
  return confirmDialog({
    title: '启用后台唤醒',
    body: '会在本机注册系统级计划任务，由系统按唤醒间隔检查待执行任务。这不会授权任何无人值守执行；每条任务仍需单独授权。',
    confirm: '启用',
  });
}

function openScheduleMenu(item, anchor, { primary = true } = {}) {
  const items = [];
  if (primary) {
    items.push(
      { label: '编辑', icon: 'edit', disabled: scheduleBoard.busy, title: scheduleBusyTitle(), onSelect: () => openScheduleEditor(item) },
      {
        label: '立即运行',
        disabled: scheduleBoard.busy,
        title: scheduleBoard.busy ? scheduleBusyTitle() : '立即运行不会授予永久无人值守权限',
        onSelect: () => requestScheduleRun(item),
      },
      { label: item.enabled ? '暂停' : '恢复', disabled: scheduleBoard.busy, title: scheduleBusyTitle(), onSelect: () => toggleScheduleEnabled(item) },
    );
  }
  if (item.running) {
    items.push({
      label: '取消执行',
      disabled: scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => runScheduleAction(() => manageSchedule({ action: 'cancel', id: item.id }, 'cancel')),
    });
  }
  if (scheduleNeedsGrant(item)) {
    items.push({
      label: '授权无人值守',
      disabled: scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => authorizeSchedule(item),
    });
  }
  if (isNotify(item)) {
    items.push({
      label: '发送测试通知',
      disabled: scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => requestTestNotification(item),
    });
  }
  if (item.convertible_notification) {
    items.push({
      label: '转为系统提醒',
      disabled: scheduleBoard.busy,
      title: scheduleBusyTitle(),
      onSelect: () => confirmConvertSchedule(item),
    });
  }
  if (items.length) items.push({ divider: true });
  items.push({
    label: '删除',
    danger: true,
    disabled: scheduleBoard.busy,
    title: scheduleBusyTitle(),
    onSelect: () => confirmRemoveSchedule(item),
  });
  openMenu({ anchor, items, align: 'end', width: 220 });
}

function renderAutomationPage(page) {
  const knownEmpty = scheduleBoard.loaded && !scheduleBoard.items.length && !scheduleBoard.rules.length;
  const owners = botNav.bots().filter(b => b.lifecycle !== 'archived');
  page.classList.add('automation-page');
  if (knownEmpty && scheduleSession()) page.classList.add('is-empty');
  const head = el('div', 'entry-head');
  const copy = el('div');
  copy.append(
    el('h1', undefined, '自动化任务'),
    el('p', undefined, '系统提醒和按计划执行的任务，由同一个运行时保存'),
  );
  const summary = scheduleSummary(scheduleBoard.status, scheduleBoard.items);
  if (summary && scheduleBoard.items.length > 0) copy.append(el('p', 'schedule-summary', (owners.length ? botText('定时任务 · ', 'Schedules · ') : '') + summary));
  const actions = el('div', 'settings-actions');
  const refresh = iconButton('refresh', '刷新', {
    tooltip: '刷新',
    onClick: () => { readSchedules(); void readBotRules(); },
  });
  refresh.disabled = !scheduleSession() || scheduleBoard.loading;
  if (refresh.disabled) refresh.title = scheduleSession() ? '正在读取定时任务' : '先打开一个会话';
  const create = el('button', knownEmpty ? 'button secondary' : 'button primary', '新建任务');
  create.type = 'button';
  create.disabled = !scheduleSession() || scheduleBoard.busy;
  if (create.disabled) create.title = scheduleSession() ? scheduleBusyTitle() : '先打开一个会话';
  const startBotRule = bot => openPage('bots', { selectedBot: bot.id, view: 'automations',
    modal: { type: 'new-rule', botId: bot.id, kind: 'daily', createTask: true } });
  if (owners.length) {
    const select = scheduleSelect([['all', botText('全部执行对象', 'All owners')], ['ordinary', botText('普通自动化', 'Ordinary')],
      ['bots', botText('Bot 自动化', 'All Bots')], ...owners.map(b => [b.id, botNav.entryName(b)])], scheduleBoard.owner);
    select.classList.add('automation-owner');
    select.setAttribute('aria-label', botText('执行对象', 'Owner'));
    select.onchange = () => { scheduleBoard.owner = select.value; closeScheduleDetail(); };
    actions.append(select);
  }
  create.addEventListener('click', () => {
    if (!owners.length || scheduleBoard.owner === 'ordinary') return openScheduleEditor();
    const selected = owners.find(b => b.id === scheduleBoard.owner);
    if (selected) return startBotRule(selected);
    const items = owners.map(bot => ({ label: botNav.entryName(bot), icon: 'bot', onSelect: () => startBotRule(bot) }));
    if (scheduleBoard.owner === 'all') items.unshift({ label: botText('普通自动化', 'Ordinary automation'), icon: 'clock', onSelect: () => openScheduleEditor() });
    openMenu({ anchor: create, align: 'end', items });
  });
  actions.append(refresh, create);
  head.append(copy, actions);
  page.append(head);

  if (!scheduleSession()) {
    const card = el('div', 'entry-card');
    card.append(
      el('h2', undefined, '先打开一个会话'),
      el('p', undefined, '定时任务通过该会话所属的运行时管理，不会另起一套后台进程或数据库。'),
    );
    page.append(card);
    return;
  }

  const stage = el('div', 'schedule-stage');
  const top = el('div', 'schedule-stage-top');
  top.append(renderScheduleWakeup());
  if (scheduleBoard.error || scheduleBoard.rulesError) {
    const banner = el('div', 'schedule-banner error', scheduleBoard.error || scheduleBoard.rulesError);
    banner.setAttribute('role', 'alert');
    top.append(banner);
  }
  if (scheduleBoard.notice) {
    const banner = el('div', 'schedule-banner notice', scheduleBoard.notice);
    banner.setAttribute('role', 'status');
    top.append(banner);
  }
  stage.append(top);
  page.append(stage);

  if (!scheduleBoard.loaded) {
    if (!scheduleBoard.error) stage.append(el('div', 'schedule-empty', '正在读取定时任务…'));
    return;
  }
  if (knownEmpty) {
    stage.append(renderScheduleZero(create));
    return;
  }

  const attention = scheduleBoard.items.some(item => item.needs_attention === true);
  const tabs = el('div', 'entry-tabs');
  tabs.setAttribute('role', 'tablist');
  tabs.setAttribute('aria-label', '任务筛选');
  for (const filter of SCHEDULE_FILTERS) {
    const tab = el('button', 'entry-tab', filterLabel(filter));
    tab.type = 'button';
    tab.setAttribute('role', 'tab');
    tab.setAttribute('aria-selected', String(scheduleBoard.filter === filter));
    if (filter === 'needs_attention' && attention) tab.classList.add('has-attention');
    tab.addEventListener('click', () => setScheduleFilter(filter));
    tabs.append(tab);
  }
  top.append(tabs);

  const split = el('div', 'schedule-split');
  split.dataset.detail = scheduleBoard.detail ? 'open' : 'closed';
  const listPane = el('div', 'schedule-list-pane');
  const visible = visibleSchedules();
  if (!visible.length) {
    const empty = el('div', 'schedule-filter-empty');
    empty.append(el('p', undefined, `没有符合「${filterLabel(scheduleBoard.filter)}」的任务`));
    const back = el('button', 'button ghost small', '查看全部');
    back.type = 'button';
    back.addEventListener('click', () => {
      scheduleBoard.owner = 'all';
      scheduleBoard.filter = 'all';
      closeScheduleDetail();
    });
    empty.append(back);
    listPane.append(empty);
  } else {
    const list = el('div', 'schedule-list');
    for (const item of visible) list.append(renderScheduleRow(item));
    listPane.append(list);
  }
  split.append(listPane);
  if (scheduleBoard.detail) split.append(renderScheduleDetail(scheduleBoard.detail));
  stage.append(split);
}

function renderScheduleZero(trigger) {
  const box = el('div', 'schedule-zero');
  const mark = el('span', 'schedule-zero-icon');
  mark.append(iconNode('clock', { size: 22 }));
  const create = el('button', 'button primary', '新建任务');
  create.type = 'button';
  create.disabled = scheduleBoard.busy;
  if (create.disabled) create.title = scheduleBusyTitle();
  create.addEventListener('click', () => trigger.click());
  box.append(
    mark,
    el('h2', undefined, '还没有自动化任务'),
    el('p', undefined, '可以在对话里直接说「两分钟后提醒我喝水」，也可以在这里新建提醒或定时任务。'),
    create,
    el('p', 'schedule-zero-hint', '系统提醒使用通知中心。需要跑命令或 Agent 的任务，会在创建后单独要求无人值守授权。'),
  );
  return box;
}

function renderScheduleWakeup() {
  const status = scheduleBoard.status;
  const block = el('div', 'schedule-wakeup-block');
  const line = el('div', 'schedule-wakeup-line schedule-status');
  if (!status) {
    line.classList.add('tone-muted');
    line.append(el('span', 'schedule-wakeup-text', '正在读取后台调度状态…'));
    block.append(line);
    return block;
  }
  const wakeup = wakeupLine(status, scheduleBoard.items);
  let text = wakeup.text;
  if (status.next_occurrence) text += ` · 下次执行 ${formatDateTime(status.next_occurrence)}`;
  const doctorProblem = scheduleBoard.doctor?.healthy === false;
  if (doctorProblem) text += ' · 检查发现问题';
  line.classList.add(`tone-${doctorProblem ? 'warn' : wakeup.tone}`);
  line.append(el('span', 'schedule-wakeup-text', text));
  const check = el('button', 'button ghost small', '检查');
  check.type = 'button';
  check.disabled = scheduleBoard.doctorPending;
  if (check.disabled) check.title = '正在检查后台调度';
  check.addEventListener('click', checkScheduleWakeup);
  line.append(check);
  if (wakeup.actionable && !wakeup.enabled) {
    const enable = el('button', 'button secondary small', '启用');
    enable.type = 'button';
    enable.disabled = scheduleBoard.busy;
    if (enable.disabled) enable.title = scheduleBusyTitle();
    enable.addEventListener('click', async () => {
      const ok = await confirmWakeupChange(false);
      if (ok) runScheduleAction(() => manageSchedule({ action: 'wakeup_enable' }, 'wakeup_enable'));
    });
    line.append(enable);
  }
  const canExpand = wakeup.enabled || Boolean(status.last_os_wake) || Boolean(scheduleBoard.doctor) || Boolean(status.wakeup?.detail);
  if (canExpand) {
    const toggle = el('button', 'button ghost small', scheduleBoard.wakeupOpen ? '收起' : '详情');
    toggle.type = 'button';
    toggle.setAttribute('aria-expanded', String(scheduleBoard.wakeupOpen));
    toggle.addEventListener('click', () => {
      scheduleBoard.wakeupOpen = !scheduleBoard.wakeupOpen;
      paintSchedules();
    });
    line.append(toggle);
  }
  block.append(line);
  if (canExpand && scheduleBoard.wakeupOpen) block.append(renderWakeupExtra(status, wakeup));
  return block;
}

function renderWakeupExtra(status, wakeup) {
  const extra = el('div', 'schedule-wakeup-extra');
  if (wakeup.enabled) {
    const disable = el('button', 'button ghost small', '关闭后台唤醒');
    disable.type = 'button';
    disable.disabled = scheduleBoard.busy;
    if (disable.disabled) disable.title = scheduleBusyTitle();
    disable.addEventListener('click', async () => {
      const ok = await confirmWakeupChange(true);
      if (ok) runScheduleAction(() => manageSchedule({ action: 'wakeup_disable' }, 'wakeup_disable'));
    });
    extra.append(disable);
  }
  if (status.wakeup?.detail) extra.append(el('div', 'schedule-muted', String(status.wakeup.detail)));
  if (status.last_os_wake) {
    const wake = status.last_os_wake;
    extra.append(el('div', 'schedule-line', `最近系统唤醒：${formatDateTime(wake.started_at)} · 触发 ${wake.claimed} / 成功 ${wake.succeeded} / 失败 ${wake.failed} / 未知 ${wake.unknown} / 跳过 ${wake.skipped} / 错过 ${wake.missed}`));
    if (wake.error) extra.append(el('div', 'schedule-error-text', `上次唤醒错误：${wake.error}`));
  }
  if (scheduleBoard.doctor) {
    const doctor = el('div', 'schedule-doctor');
    doctor.append(el('div', 'schedule-doctor-head', scheduleBoard.doctor.healthy ? '后台调度检查：正常' : '后台调度检查：发现问题'));
    for (const check of scheduleBoard.doctor.checks) {
      const row = el('div', 'schedule-doctor-row');
      row.append(
        el('span', `schedule-chip tone-${check.severity === 'fail' ? 'danger' : check.severity === 'warn' ? 'warn' : 'ok'}`, severityLabel(check.severity)),
        el('span', 'schedule-doctor-name', doctorCheckLabel(check.name)),
        el('span', 'schedule-muted', check.detail),
      );
      doctor.append(row);
    }
    extra.append(doctor);
  }
  return extra;
}

function renderScheduleRow(item) {
  const wrap = el('div', 'schedule-row-wrap');
  if (scheduleBoard.selected === item.id) wrap.dataset.selected = 'true';
  const row = el('button', 'schedule-row');
  row.type = 'button';
  row.setAttribute('aria-selected', String(scheduleBoard.selected === item.id));
  const mark = el('span', 'entry-row-icon');
  mark.append(iconNode(scheduleIconName(item), { size: 16 }));
  const main = el('span', 'schedule-row-main');
  const owner = item.action?.kind === 'bot' && botNav.bots().find(b => b.id === item.action.bot_id);
  const meta = item.rule ? (item.rule.trigger.kind === 'event' ? botText('事件触发', 'Event') : botText('定时执行', 'Scheduled')) : scheduleListMeta(item);
  main.append(el('span', 'entry-row-title', item.name), el('span', 'entry-row-desc', owner ? botNav.entryName(owner) + ' · ' + meta : meta));
  // Status chips are a trailing column centered on the row's cross axis, not
  // part of the title line. The row action is centered by the wrapper, so the
  // chips, the enabled state and the action share one horizontal centerline.
  const badges = el('span', 'schedule-row-badges');
  if (item.rule) {
    const label = item.needs_attention ? botText('需要处理', 'Needs you') : item.running ? botText('运行中', 'Running')
      : item.enabled && item.rule.state !== 'paused' ? botText('已启用', 'Enabled') : botText('已暂停', 'Paused');
    badges.append(scheduleChip(label, item.needs_attention ? 'warn' : 'muted'));
  } else for (const badge of scheduleBadges(item)) badges.append(scheduleChip(badge.label, badge.tone));
  row.append(mark, main, badges);
  row.addEventListener('click', () => item.rule
    ? openPage('bots', { selectedBot: item.action.bot_id, view: 'automations', ruleId: item.rule.id })
    : selectSchedule(item.id));
  if (item.action?.kind === 'bot') {
    badges.append(scheduleChip('Bot', 'muted'));
    wrap.append(row);
    return wrap;
  }
  const more = iconButton('more', '更多操作', { tooltip: '更多操作' });
  more.classList.add('schedule-row-more');
  more.addEventListener('click', event => {
    event.stopPropagation();
    openScheduleMenu(item, more);
  });
  wrap.append(row, more);
  return wrap;
}

function scheduleField(label, value) {
  const row = el('div', 'schedule-field');
  row.append(el('span', 'schedule-field-label', label), el('span', 'schedule-field-value', value ?? '—'));
  return row;
}

function renderScheduleDetail(item) {
  const card = el('aside', 'schedule-detail-pane schedule-detail');
  card.setAttribute('aria-label', item.name);
  const head = el('div', 'schedule-detail-head');
  const back = el('button', 'button ghost small schedule-detail-back', '返回');
  back.type = 'button';
  back.addEventListener('click', closeScheduleDetail);
  const title = el('div', 'schedule-detail-title');
  title.append(el('h2', undefined, item.name));
  const badges = el('div', 'schedule-detail-badges');
  for (const badge of scheduleBadges(item)) badges.append(scheduleChip(badge.label, badge.tone));
  title.append(badges);
  const close = iconButton('close', '关闭详情', { tooltip: '关闭详情', onClick: closeScheduleDetail });
  head.append(back, title, close);
  card.append(head);

  const actions = el('div', 'schedule-actions');
  const actionButton = (label, onClick) => {
    const button = el('button', 'button secondary small', label);
    button.type = 'button';
    button.disabled = scheduleBoard.busy;
    if (button.disabled) button.title = scheduleBusyTitle();
    button.addEventListener('click', onClick);
    actions.append(button);
    return button;
  };
  if (item.action?.kind === 'bot') {
    actionButton('在 Bots 中管理', () => openPage('bots', {
      selectedBot: item.action.bot_id, view: 'automations', ruleId: item.action.automation_id,
    }));
    card.append(actions, scheduleField('管理方式', 'Bot 自动化（只读）'),
      scheduleField('执行周期', triggerLabel(item.trigger)),
      scheduleField('下次执行', formatDateTime(item.next_run_at)));
    return card;
  }
  actionButton('编辑', () => openScheduleEditor(item));
  const run = actionButton(isNotify(item) ? '立即提醒' : '立即运行', () => requestScheduleRun(item));
  if (!run.disabled) {
    run.title = isNotify(item)
      ? '再发送一次这条提醒，不改变下次计划时间'
      : '立即运行不会授予永久无人值守权限';
  }
  actionButton(item.enabled ? '暂停' : '恢复', () => toggleScheduleEnabled(item));
  if (isNotify(item)) actionButton('发送测试通知', () => requestTestNotification(item));
  const more = iconButton('more', '更多操作', { tooltip: '更多操作' });
  more.disabled = false;
  more.addEventListener('click', () => openScheduleMenu(item, more, { primary: false }));
  actions.append(more);
  card.append(actions);

  const facts = el('section', 'schedule-section');
  facts.append(el('h3', undefined, '计划'));
  const factGrid = el('div', 'schedule-fields');
  const lastAt = item.last_run?.finished_at || item.last_run?.started_at || null;
  factGrid.append(
    scheduleField('执行类型', actionKindLabel(item.action)),
    scheduleField('执行周期', triggerLabel(item.trigger)),
    scheduleField('下次执行', formatDateTime(item.next_run_at)),
    scheduleField('上次执行', formatDateTime(lastAt)),
  );
  facts.append(factGrid);
  card.append(facts);

  const attention = attentionLabel(item);
  if (attention && item.grant?.required === false) card.append(el('div', 'schedule-attention', attention));
  else if (attention && !item.grant?.requires_regrant) card.append(el('div', 'schedule-attention', attention));
  if (isNotify(item)) card.append(renderReminderSection(item));
  else if (isEmail(item)) card.append(renderEmailSection(item));
  if (isNotify(item)) {
    card.append(renderScheduleRuns());
    return card;
  }
  if (isEmail(item) && item.email?.needs_account) {
    card.append(renderScheduleRuns());
    return card;
  }
  card.append(renderScheduleGrant(item));

  const work = el('section', 'schedule-section');
  work.append(el('h3', undefined, '执行动作'));
  const workGrid = el('div', 'schedule-fields');
  workGrid.append(
    scheduleField('工作目录', item.workspace),
    scheduleField('模型', item.model || '会话默认'),
    scheduleField('权限模式', modeLabel(item.mode)),
  );
  work.append(workGrid, renderScheduleActionBody(item));
  if (item.session_id) {
    const jump = el('button', 'button ghost small', '打开关联会话');
    jump.type = 'button';
    jump.addEventListener('click', () => openScheduleSession(item.session_id));
    work.append(jump);
  }
  card.append(work);

  const advanced = el('details', 'schedule-advanced schedule-section');
  advanced.append(el('summary', undefined, '更多设置'));
  const advancedGrid = el('div', 'schedule-fields');
  advancedGrid.append(
    scheduleField('时区', item.timezone ?? '本机时区'),
    scheduleField('会话策略', policyLabel(item.session_policy)),
    scheduleField('重叠策略', overlapLabel(item.overlap)),
    scheduleField('错过策略', misfireLabel(item.misfire)),
    scheduleField('错过宽限', `${item.misfire_grace_secs ?? 0} 秒`),
    scheduleField('超时', `${item.timeout_secs} 秒`),
  );
  advanced.append(advancedGrid);
  card.append(advanced);
  card.append(renderScheduleRuns());
  return card;
}

function renderScheduleActionBody(item) {
  const body = actionBody(item.action);
  const preview = boundedPreview(body);
  const open = scheduleBoard.revealActionId === item.id;
  const wrap = el('div', 'schedule-action');
  const label = item.action?.kind === 'agent' ? '任务内容'
    : item.action?.kind === 'native' ? '操作内容'
      : item.action?.kind === 'email' ? '邮件正文'
        : '命令';
  wrap.append(el('div', 'schedule-field-label', label));
  const text = el('pre', 'schedule-action-body');
  text.textContent = body ? (open || !preview.truncated ? body : preview.text) : '—';
  wrap.append(text);
  if (preview.truncated) {
    const toggle = el('button', 'button ghost small', open ? '收起' : '查看完整内容');
    toggle.type = 'button';
    toggle.addEventListener('click', () => {
      scheduleBoard.revealActionId = open ? null : item.id;
      paintSchedules();
    });
    wrap.append(toggle);
  }
  return wrap;
}

function renderReminderSection(item) {
  const box = el('section', 'schedule-reminder schedule-section');
  box.append(el('h3', undefined, '系统提醒'));
  const grid = el('div', 'schedule-fields');
  const note = item.notification ?? {};
  grid.append(
    scheduleField('提醒内容', actionBody(item.action) || '—'),
    scheduleField('通知渠道', notificationChannelLabel(note.channel)),
    scheduleField('系统通知权限', notificationPermissionLabel(note.permission)),
    scheduleField('投递方式', notificationDeliveryLabel(note.delivery)),
  );
  box.append(grid);
  if (note.detail) box.append(el('div', 'schedule-muted', note.detail));
  if (note.permission === 'denied') {
    box.append(el('div', 'schedule-attention', '系统通知已关闭。请在系统设置中允许 CodeLeveler 的通知，然后点「请求通知权限」或「发送测试通知」。'));
  } else if (note.permission === 'not_determined') {
    box.append(el('div', 'schedule-muted', '系统尚未决定是否允许通知。点「请求通知权限」后，按系统提示允许。'));
  }
  const ask = el('button', 'button secondary small', '请求通知权限');
  ask.type = 'button';
  ask.disabled = scheduleBoard.busy;
  ask.addEventListener('click', requestNotificationPermission);
  box.append(ask);
  box.append(el('div', 'schedule-muted', '系统提醒不执行命令，也不需要无人值守授权。是否显示给用户由系统决定，这里只记录系统是否接受。'));
  return box;
}

function renderEmailSection(item) {
  const email = item.email;
  const box = el('section', 'schedule-email schedule-section');
  box.append(el('h3', undefined, '定时邮件'));
  const grid = el('div', 'schedule-fields');
  grid.append(
    scheduleField('发件账号', email.from || '未选择'),
    scheduleField('收件人', email.to),
    scheduleField('主题', String(email.subject ?? '').trim() || '（无主题）'),
    scheduleField('邮件服务', email.provider || '—'),
    scheduleField('已发送记录', emailSentLabel(email.sent_state)),
    scheduleField('送达状态', emailDeliveryLabel(email.delivery_state)),
  );
  box.append(grid);
  const body = el('div', 'schedule-email-body');
  body.append(el('div', 'schedule-field-label', '正文'));
  const text = el('pre', 'schedule-action-body');
  text.textContent = email.body || '—';
  body.append(text);
  box.append(body);

  if (email.needs_account) {
    box.append(el('div', 'schedule-attention', '这封邮件还没有发件账号。选择本机邮件应用里的账号后，才能授权并安排发送。'));
    const chooser = el('div', 'schedule-email-account');
    // The page repaints on its own poll and when the list refreshes. Keep the
    // preflight result and the chosen account in the board so a repaint does
    // not discard the accounts between "read" and "save".
    let accounts = scheduleBoard.emailAccounts?.id === item.id ? scheduleBoard.emailAccounts : null;
    if (!accounts) {
      accounts = {
        id: item.id, provider: email.provider, accounts: [], selected: '',
        pending: false, error: null,
      };
      scheduleBoard.emailAccounts = accounts;
    }
    const placeholder = accounts.pending
      ? '（正在读取…）'
      : accounts.accounts.length ? '（选择发件账号）' : '（先读取发件账号）';
    const select = scheduleSelect([['', placeholder], ...accounts.accounts.map(account => [account, account])], accounts.selected);
    select.disabled = accounts.pending || accounts.accounts.length === 0;
    select.addEventListener('change', () => {
      accounts.selected = select.value;
      scheduleBoard.emailAccounts = accounts;
      // The page polls every few seconds; do not make the user wait for the
      // next repaint to enable the button for the account they just chose.
      save.disabled = scheduleBoard.busy || accounts.pending || !accounts.selected;
    });
    const load = el('button', 'button secondary small', accounts.pending ? '正在读取…' : '读取发件账号');
    load.type = 'button';
    load.disabled = scheduleBoard.busy || accounts.pending;
    const save = el('button', 'button primary small', '保存并授权');
    save.type = 'button';
    save.disabled = scheduleBoard.busy || accounts.pending || !accounts.selected;
    load.addEventListener('click', () => {
      accounts.pending = true;
      accounts.error = null;
      scheduleBoard.emailAccounts = accounts;
      paintSchedules();
      runScheduleAction(async () => {
        try {
          const response = await preflightEmail({
            from: '',
            to: email.to,
            subject: email.subject,
            body: email.body,
          });
          if (response?.kind !== 'email_preflight') {
            throw new Error(response?.message || '邮件预检没有返回结果');
          }
          accounts.provider = response.provider || accounts.provider;
          accounts.accounts = response.accounts ?? [];
          accounts.error = accounts.accounts.length
            ? null
            : response.problems?.join('；') || response.detail || '没有可用发件账号。';
          scheduleBoard.error = accounts.error;
        } finally {
          accounts.pending = false;
          scheduleBoard.emailAccounts = accounts;
          paintSchedules();
        }
      });
    });
    save.addEventListener('click', () => {
      const from = accounts.selected;
      if (!from) return;
      const provider = accounts.provider;
      runScheduleAction(async () => {
        await manageSchedule(
          { action: 'email_authorize', id: item.id, from, provider },
          'grant',
        );
        scheduleBoard.emailAccounts = null;
      });
    });
    chooser.append(select, load, save);
    box.append(chooser);
  }
  box.append(el('div', 'schedule-muted', '邮件应用接受请求不等于收件人已收到。这里只记录应用返回的已发送记录；没有证据时不会显示为已送达。'));
  return box;
}

function emailSentLabel(state) {
  return {
    confirmed_in_sent_mailbox: '已在“已发送”中找到匹配记录',
    not_found_in_scan: '已发送记录里没有找到（不代表未发出）',
    submitted: '邮件应用已接受，未核对已发送记录',
    not_applicable: '—',
    unknown: '未知',
  }[state] ?? '—';
}

function emailDeliveryLabel(state) {
  return {
    not_verifiable: '无法验证最终送达',
    not_applicable: '—',
  }[state] ?? '—';
}

function renderScheduleGrant(item) {
  const box = el('section', 'schedule-grant schedule-section');
  if (item.grant?.required === false) {
    box.append(el('h3', undefined, '无人值守授权'));
    box.append(el('div', 'schedule-muted', '系统提醒不需要无人值守授权。'));
    return box;
  }
  if (item.grant.granted && !item.grant.requires_regrant) {
    box.append(el('h3', undefined, '无人值守授权'));
    const line = `已授权无人值守（${item.grant.external_side_effects ? '含外部副作用' : '不含外部副作用'}）${item.grant.granted_at ? ` · ${formatDateTime(item.grant.granted_at)}` : ''}`;
    box.append(el('div', 'schedule-muted', line));
    const revoke = el('button', 'button ghost small', '撤销授权');
    revoke.type = 'button';
    revoke.disabled = scheduleBoard.busy;
    if (revoke.disabled) revoke.title = scheduleBusyTitle();
    revoke.addEventListener('click', () => runScheduleAction(() => manageSchedule({ action: 'revoke_grant', id: item.id }, 'revoke_grant')));
    box.append(revoke);
    return box;
  }
  box.append(el('h3', undefined, '无人值守执行需要授权'));
  if (item.grant.granted && item.grant.requires_regrant) {
    box.append(el('div', 'schedule-muted', '无人值守授权已失效，需要重新授权。修改任务目标、动作、模型、工作目录、时区或执行频率后，原授权不再适用。'));
  } else {
    box.append(el('div', 'schedule-muted', '尚未授权无人值守执行。到点运行前需要在这里授权。立即运行不会授予永久无人值守权限。'));
  }
  const requiresExternal = item.action_kind === 'shell' || item.action_kind === 'agent'
    || item.action_kind === 'email'
    || item.action?.kind === 'shell' || item.action?.kind === 'agent' || item.action?.kind === 'email';
  const grant = el('button', 'button secondary small', '授权无人值守');
  grant.type = 'button';
  grant.disabled = scheduleBoard.busy;
  if (grant.disabled) grant.title = scheduleBusyTitle();
  if (requiresExternal) {
    box.append(el('div', 'schedule-muted', '这条任务会执行命令或 Agent，授权时包含外部副作用。按钮可以直接授权，不必先勾选其它选项。'));
    grant.addEventListener('click', () => authorizeSchedule(item, { allowExternal: true }));
    box.append(grant);
  } else {
    const label = el('label', 'schedule-check');
    const external = el('input');
    external.type = 'checkbox';
    label.append(external, document.createTextNode('允许外部副作用（例如发送消息、访问网络）'));
    grant.addEventListener('click', () => authorizeSchedule(item, { allowExternal: external.checked }));
    box.append(label, grant);
  }
  return box;
}

function scheduleDuration(run) {
  if (!run.started_at || !run.finished_at) return null;
  const ms = new Date(run.finished_at).getTime() - new Date(run.started_at).getTime();
  if (!Number.isFinite(ms) || ms < 0) return null;
  if (ms < 1000) return `${ms} 毫秒`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} 秒`;
  return `${Math.round(ms / 60_000)} 分钟`;
}

function renderScheduleRuns() {
  const box = el('div', 'schedule-runs');
  box.append(el('h3', undefined, '运行记录'));
  if (!scheduleBoard.runsLoaded) {
    box.append(el('div', 'schedule-muted', '正在读取运行记录…'));
    return box;
  }
  if (!scheduleBoard.runs.length) {
    box.append(el('div', 'schedule-muted', '暂无运行记录。'));
    return box;
  }
  for (const run of scheduleBoard.runs) {
    const row = el('div', 'schedule-run');
    const state = runState(run.state);
    const head = el('div', 'schedule-run-head');
    head.append(scheduleChip(state.label, state.tone), el('span', 'schedule-run-time', formatDateTime(run.scheduled_for)));
    const duration = scheduleDuration(run);
    if (duration) head.append(el('span', 'schedule-muted', duration));
    row.append(head, el('div', 'schedule-run-usage', runUsage(run)));
    if (run.exit_code !== undefined && run.exit_code !== null) row.append(el('div', 'schedule-muted', `退出码 ${run.exit_code}`));
    if (run.error) row.append(el('div', 'schedule-error-text', run.error));
    if (run.session_id) {
      const jump = el('button', 'button ghost small', '打开会话');
      jump.type = 'button';
      jump.addEventListener('click', () => openScheduleSession(run.session_id));
      row.append(jump);
    }
    box.append(row);
  }
  return box;
}

async function openScheduleSession(sessionId) {
  let task = tasks.find(candidate => candidate.id === sessionId);
  if (!task) {
    await refreshTasks();
    task = tasks.find(candidate => candidate.id === sessionId);
  }
  if (!task) {
    toast('这个会话不在当前任务列表中', { tone: 'warning' });
    return;
  }
  await action(() => openTask(task));
}

/* ------------------------------------------------------- schedule editor */

function scheduleInput(type, value) {
  const input = el('input', 'schedule-input');
  input.type = type;
  if (value !== undefined && value !== null) input.value = String(value);
  return input;
}

function scheduleTextarea(value, placeholder) {
  const area = el('textarea', 'schedule-input schedule-textarea');
  area.rows = 3;
  area.value = value ?? '';
  if (placeholder) area.placeholder = placeholder;
  return area;
}

function scheduleSelect(options, value) {
  const select = el('select', 'schedule-input');
  for (const [key, label] of options) {
    const option = el('option', undefined, label);
    option.value = key;
    select.append(option);
  }
  select.value = value;
  return select;
}

function scheduleEditorRow(label, control, hint) {
  const row = el('label', 'schedule-editor-row');
  row.append(el('span', 'schedule-editor-label', label));
  const body = el('span', 'schedule-editor-control');
  body.append(control);
  if (hint) body.append(el('small', 'schedule-muted', hint));
  row.append(body);
  return row;
}

function parseWeekdays(raw) {
  const selected = new Set();
  for (const part of String(raw ?? '').split(',')) {
    const [start, end] = part.trim().toLowerCase().split('-');
    const from = SCHEDULE_WEEKDAYS.findIndex(([code]) => code === start);
    const to = end ? SCHEDULE_WEEKDAYS.findIndex(([code]) => code === end) : from;
    if (from < 0 || to < 0) continue;
    for (let at = from; at <= to; at += 1) selected.add(SCHEDULE_WEEKDAYS[at][0]);
  }
  return selected;
}

function openScheduleEditor(source = null) {
  const editing = Boolean(source);
  const trigger = source?.trigger ?? null;
  const declared = source?.action ?? { kind: 'agent', goal: '' };
  const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone || '';

  const dialog = el('dialog', 'modal schedule-editor');
  const form = el('form', 'modal-card schedule-editor-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, editing ? '编辑定时任务' : '新建定时任务'));
  const body = el('div', 'schedule-editor-body');

  const name = scheduleInput('text', source?.name ?? '');
  name.maxLength = 200;
  name.placeholder = '例如：每日提交摘要';
  body.append(scheduleEditorRow('名称', name));

  const workspace = scheduleInput('text', source?.workspace ?? current?.session.repository ?? '');
  workspace.placeholder = '/path/to/project';
  body.append(scheduleEditorRow('工作目录', workspace, '由该目录所属的运行时执行任务。'));

  const actionKind = scheduleSelect(
    [['notify', '系统提醒'], ['email', '定时邮件'], ['agent', 'Agent 任务'], ['shell', 'Shell 命令'], ['native', '原生操作']],
    declared.kind ?? 'agent',
  );
  body.append(scheduleEditorRow('动作类型', actionKind));

  const notifyBody = scheduleTextarea(declared.kind === 'notify' ? (declared.body ?? '') : '', '通知正文，可以留空');
  const agentGoal = scheduleTextarea(declared.kind === 'agent' ? declared.goal : '', '描述这次运行要完成的目标');
  const shellCommand = scheduleTextarea(declared.kind === 'shell' ? declared.command : '', '例如：npm test');
  const nativeAction = scheduleInput('text', declared.kind === 'native' ? declared.action : '');
  nativeAction.placeholder = '例如：open-url';
  const nativeInput = scheduleTextarea(declared.kind === 'native' ? declared.input : '{}', 'JSON 对象，留空表示 {}');
  const declaredEmail = declared.kind === 'email' ? declared : null;
  const emailFrom = scheduleSelect(
    declaredEmail?.from ? [[declaredEmail.from, declaredEmail.from]] : [['', '（选择发件账号）']],
    declaredEmail?.from ?? '',
  );
  const emailTo = scheduleInput('text', declaredEmail?.to ?? '');
  emailTo.placeholder = 'recipient@example.com';
  const emailSubject = scheduleInput('text', declaredEmail?.subject ?? '');
  emailSubject.placeholder = '可以留空；留空表示无主题';
  const emailBody = scheduleTextarea(declaredEmail?.body ?? '', '邮件正文');
  const emailStatus = el('div', 'schedule-muted', '定时邮件使用本机邮件应用发送。创建前会读取可用发件账号。');
  let emailProvider = declaredEmail?.provider ?? '';
  let emailAccountsLoaded = false;
  const refreshEmailAccounts = async () => {
    const response = await preflightEmail({
      from: emailFrom.value,
      to: emailTo.value.trim(),
      subject: emailSubject.value,
      body: emailBody.value,
    });
    if (response?.kind !== 'email_preflight') {
      emailStatus.textContent = response?.message ?? '邮件预检没有返回结果。';
      return;
    }
    emailProvider = response.provider || emailProvider;
    const selected = emailFrom.value;
    emailFrom.textContent = '';
    const placeholder = el('option', undefined, response.accounts.length ? '（选择发件账号）' : '（没有可用账号）');
    placeholder.value = '';
    emailFrom.append(placeholder);
    for (const account of response.accounts) {
      const option = el('option', undefined, account);
      option.value = account;
      emailFrom.append(option);
    }
    emailFrom.value = response.accounts.includes(selected) ? selected : (response.accounts.length === 1 ? response.accounts[0] : '');
    if (!response.accounts.length) {
      emailFrom.value = '';
    }
    emailAccountsLoaded = response.accounts.length > 0;
    const state = response.ready ? '可以安排' : '还不能安排';
    const problems = response.problems?.length ? ` · ${response.problems.join(' · ')}` : '';
    emailStatus.textContent = `${state} · ${response.provider_name || response.provider} · ${response.state}${problems}`;
  };
  const emailGroup = (() => {
    const group = el('div', 'schedule-editor-group');
    group.append(
      scheduleEditorRow('发件账号', emailFrom, '用本机邮件应用里已配置的账号发送；不会读取密码。'),
      scheduleEditorRow('收件人', emailTo, '一个纯邮箱地址。'),
      scheduleEditorRow('主题', emailSubject, '留空表示无主题，不会替你编造主题。'),
      scheduleEditorRow('正文', emailBody),
      emailStatus,
      el('div', 'schedule-muted', '创建即授权这一次定时发送。授权只覆盖这封邮件的发件账号、收件人、主题和正文；到期不会再弹出在线审批。'),
    );
    return group;
  })();
  const actionGroups = {
    notify: scheduleEditorRow('提醒内容', notifyBody, '标题使用上面的名称。系统提醒不执行命令，也不需要无人值守授权。'),
    email: emailGroup,
    agent: scheduleEditorRow('任务目标', agentGoal),
    shell: scheduleEditorRow('命令', shellCommand),
    native: (() => {
      const group = el('div', 'schedule-editor-group');
      group.append(scheduleEditorRow('操作名', nativeAction), scheduleEditorRow('参数 JSON', nativeInput));
      return group;
    })(),
  };
  const actionDetail = el('div', 'schedule-editor-groups');
  actionDetail.append(actionGroups.notify, actionGroups.email, actionGroups.agent, actionGroups.shell, actionGroups.native);
  body.append(actionDetail);
  let grantBox = null;
  const showAction = kind => {
    for (const [key, node] of Object.entries(actionGroups)) node.hidden = key !== kind;
    if (grantBox) grantBox.hidden = kind === 'notify';
    if (kind === 'email' && !emailAccountsLoaded) refreshEmailAccounts();
  };
  actionKind.addEventListener('change', () => showAction(actionKind.value));
  showAction(declared.kind ?? 'agent');

  const triggerKind = scheduleSelect(
    [['once', '一次'], ['daily', '每天'], ['weekly', '每周'], ['every', '固定间隔'], ['cron', 'Cron 表达式']],
    trigger?.kind ?? 'daily',
  );
  body.append(scheduleEditorRow('规则类型', triggerKind));

  const onceAt = scheduleInput('datetime-local', localInputValue(trigger?.kind === 'once' ? trigger.at : null));
  onceAt.step = '1';
  const dailyTime = scheduleInput('time', trigger?.kind === 'daily' ? trigger.time : '09:00');
  const weeklyTime = scheduleInput('time', trigger?.kind === 'weekly' ? trigger.time : '09:00');
  const weekdayState = parseWeekdays(trigger?.kind === 'weekly' ? trigger.weekdays : 'mon');
  const weekdayBox = el('div', 'schedule-weekdays');
  const weekdayInputs = SCHEDULE_WEEKDAYS.map(([code, label]) => {
    const wrap = el('label', 'schedule-weekday');
    const input = el('input');
    input.type = 'checkbox';
    input.value = code;
    input.checked = weekdayState.has(code);
    wrap.append(input, document.createTextNode(label));
    weekdayBox.append(wrap);
    return input;
  });
  const everyValue = scheduleInput('number', trigger?.kind === 'every'
    ? String(trigger.every_secs % 3600 === 0 ? trigger.every_secs / 3600 : trigger.every_secs % 60 === 0 ? trigger.every_secs / 60 : trigger.every_secs)
    : '1');
  everyValue.min = '1';
  everyValue.step = '1';
  const everyUnit = scheduleSelect(
    [['1', '秒'], ['60', '分钟'], ['3600', '小时']],
    trigger?.kind === 'every' ? (trigger.every_secs % 3600 === 0 ? '3600' : trigger.every_secs % 60 === 0 ? '60' : '1') : '3600',
  );
  const everyRow = el('div', 'schedule-every');
  everyRow.append(everyValue, everyUnit);
  const cronExpression = scheduleInput('text', trigger?.kind === 'cron' ? trigger.expression : '');
  cronExpression.placeholder = '0 9 * * mon-fri';
  const timezone = scheduleInput('text', source?.timezone ?? trigger?.timezone ?? localZone);
  timezone.placeholder = 'Asia/Shanghai';

  const triggerGroups = {
    once: scheduleEditorRow('运行时间', onceAt),
    daily: scheduleEditorRow('每天时间', dailyTime),
    weekly: (() => {
      const group = el('div', 'schedule-editor-group');
      const weekdaysRow = el('div', 'schedule-editor-row');
      weekdaysRow.append(el('span', 'schedule-editor-label', '星期'), weekdayBox);
      group.append(weekdaysRow, scheduleEditorRow('时间', weeklyTime));
      return group;
    })(),
    every: scheduleEditorRow('间隔', everyRow),
    cron: scheduleEditorRow('表达式', cronExpression, '五段 cron：分 时 日 月 周。'),
  };
  const timezoneRow = scheduleEditorRow('IANA 时区', timezone, '例如 Asia/Shanghai；留空使用本机时区。');
  const triggerDetail = el('div', 'schedule-editor-groups');
  triggerDetail.append(triggerGroups.once, triggerGroups.daily, triggerGroups.weekly, triggerGroups.every, triggerGroups.cron, timezoneRow);
  body.append(triggerDetail);
  const showTrigger = kind => {
    for (const [key, node] of Object.entries(triggerGroups)) node.hidden = key !== kind;
    timezoneRow.hidden = !['daily', 'weekly', 'cron'].includes(kind);
  };
  triggerKind.addEventListener('change', () => showTrigger(triggerKind.value));
  showTrigger(trigger?.kind ?? 'daily');

  const advanced = el('details', 'schedule-advanced');
  advanced.append(el('summary', undefined, '高级设置'));
  const advancedBody = el('div', 'schedule-editor-grid');
  const mode = scheduleSelect(
    [['assisted', '替我审批'], ['request_approval', '请求批准'], ['full_access', '完全访问']],
    source?.mode ?? 'assisted',
  );
  const model = scheduleInput('text', source?.model ?? '');
  model.placeholder = 'provider/model';
  const sessionPolicy = scheduleSelect([['continue', '继续同一会话'], ['fresh', '每次新会话']], source?.session_policy ?? 'continue');
  const overlap = scheduleSelect(
    [['skip-if-running', '跳过重叠运行'], ['queue-one', '排队一次'], ['allow-concurrent', '允许并发']],
    source?.overlap ?? 'skip-if-running',
  );
  const misfire = scheduleSelect([['skip', '跳过'], ['run-once', '补跑一次']], source?.misfire ?? 'skip');
  const timeout = scheduleInput('number', String(source?.timeout_secs ?? 600));
  timeout.min = '1';
  timeout.step = '1';
  advancedBody.append(
    scheduleEditorRow('权限模式', mode),
    scheduleEditorRow('模型', model, '留空使用会话默认模型。'),
    scheduleEditorRow('会话策略', sessionPolicy),
    scheduleEditorRow('重叠策略', overlap),
    scheduleEditorRow('错过策略', misfire),
    scheduleEditorRow('超时（秒）', timeout),
  );
  advanced.append(advancedBody);
  body.append(advanced);

  let grantCheckbox = null;
  let externalCheckbox = null;
  if (!editing) {
    grantBox = el('div', 'schedule-editor-grant');
    const grantLabel = el('label', 'schedule-check');
    grantCheckbox = el('input');
    grantCheckbox.type = 'checkbox';
    grantLabel.append(grantCheckbox, document.createTextNode('允许无人值守执行（后续计划运行不再逐次询问）'));
    const externalLabel = el('label', 'schedule-check');
    externalCheckbox = el('input');
    externalCheckbox.type = 'checkbox';
    externalCheckbox.disabled = true;
    externalLabel.append(externalCheckbox, document.createTextNode('同时允许外部副作用（发送消息、访问网络等）'));
    grantCheckbox.addEventListener('change', () => {
      externalCheckbox.disabled = !grantCheckbox.checked;
      if (!grantCheckbox.checked) externalCheckbox.checked = false;
    });
    grantBox.append(
      grantLabel,
      externalLabel,
      el('small', 'schedule-muted', '授权只覆盖这一条定义的动作、工作目录、时区和执行频率；扩大范围后，运行时会要求重新授权。'),
    );
    body.append(grantBox);
    showAction(actionKind.value);
  }

  const errorNode = el('div', 'schedule-error-text');
  errorNode.setAttribute('role', 'alert');
  const footer = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  cancel.addEventListener('click', () => dialog.close());
  const submit = el('button', 'button primary', editing ? '保存' : '创建');
  submit.type = 'submit';
  footer.append(cancel, submit);

  const buildAction = () => {
    if (actionKind.value === 'notify') {
      return { kind: 'notify', title: name.value.trim(), body: notifyBody.value.trim() };
    }
    if (actionKind.value === 'email') {
      if (!emailTo.value.trim()) throw new Error('请填写收件人');
      if (!emailFrom.value) throw new Error('请选择发件账号');
      if (!emailProvider) throw new Error('邮件预检没有返回可用邮件服务');
      return {
        kind: 'email',
        from: emailFrom.value,
        provider: emailProvider,
        to: emailTo.value.trim(),
        subject: emailSubject.value,
        body: emailBody.value,
      };
    }
    if (actionKind.value === 'agent') {
      if (!agentGoal.value.trim()) throw new Error('请填写任务目标');
      return { kind: 'agent', goal: agentGoal.value.trim() };
    }
    if (actionKind.value === 'shell') {
      if (!shellCommand.value.trim()) throw new Error('请填写命令');
      return { kind: 'shell', command: shellCommand.value };
    }
    if (!nativeAction.value.trim()) throw new Error('请填写原生操作名');
    return { kind: 'native', action: nativeAction.value.trim(), input: nativeInput.value.trim() || '{}' };
  };

  const buildTrigger = () => {
    const zone = timezone.value.trim() ? { timezone: timezone.value.trim() } : {};
    if (triggerKind.value === 'once') {
      const date = new Date(onceAt.value);
      if (Number.isNaN(date.getTime())) throw new Error('请选择一次运行的时间');
      return { kind: 'once', at: date.toISOString() };
    }
    if (triggerKind.value === 'daily') {
      if (!dailyTime.value) throw new Error('请选择每天运行的时间');
      return { kind: 'daily', time: dailyTime.value, ...zone };
    }
    if (triggerKind.value === 'weekly') {
      const weekdays = weekdayInputs.filter(input => input.checked).map(input => input.value);
      if (!weekdays.length) throw new Error('请至少选择一个星期');
      if (!weeklyTime.value) throw new Error('请选择每周运行的时间');
      return { kind: 'weekly', weekdays: weekdays.join(','), time: weeklyTime.value, ...zone };
    }
    if (triggerKind.value === 'every') {
      const value = Number(everyValue.value);
      const secs = value * Number(everyUnit.value);
      if (!Number.isSafeInteger(value) || value <= 0 || !Number.isSafeInteger(secs) || secs <= 0) {
        throw new Error('间隔必须是正整数');
      }
      const anchor = trigger?.kind === 'every' ? trigger.anchor : null;
      return anchor ? { kind: 'every', every_secs: secs, anchor } : { kind: 'every', every_secs: secs };
    }
    if (!cronExpression.value.trim()) throw new Error('请填写 cron 表达式');
    return { kind: 'cron', expression: cronExpression.value.trim(), ...zone };
  };

  form.addEventListener('submit', async event => {
    event.preventDefault();
    errorNode.textContent = '';
    submit.disabled = true;
    try {
      const action = buildAction();
      if (action.kind === 'email') {
        const check = await preflightEmail({
          from: action.from,
          to: action.to,
          subject: action.subject,
          body: action.body,
        });
        if (check?.kind !== 'email_preflight' || check.ready !== true) {
          const problems = check?.problems?.join('；') || check?.message || '邮件预检未通过';
          throw new Error(problems);
        }
        action.provider = check.provider;
      }
      const rule = buildTrigger();
      if (!name.value.trim()) throw new Error('请填写名称');
      if (!workspace.value.trim()) throw new Error('请填写工作目录');
      let timeoutSecs = null;
      if (timeout.value.trim()) {
        timeoutSecs = Number(timeout.value);
        if (!Number.isSafeInteger(timeoutSecs) || timeoutSecs <= 0) throw new Error('超时必须是正整数秒');
      }
      const common = {
        name: name.value.trim(),
        workspace: workspace.value.trim(),
        action,
        trigger: rule,
        session_policy: sessionPolicy.value,
        overlap: overlap.value,
        mode: mode.value,
        misfire: misfire.value,
      };
      if (timeoutSecs !== null) common.timeout_secs = timeoutSecs;
      if (editing) {
        const patch = { ...common, model: model.value.trim() };
        await manageSchedule({ action: 'update', id: source.id, expected_revision: source.revision, patch }, 'update');
      } else {
        const notify = action.kind === 'notify';
        const email = action.kind === 'email';
        const grantUnattended = !notify && (email || Boolean(grantCheckbox?.checked));
        const allowExternal = !notify && (email || Boolean(externalCheckbox?.checked));
        if (grantUnattended && (action.kind === 'shell' || action.kind === 'agent') && !allowExternal) {
          throw new Error('Shell 和 Agent 任务可能访问工作目录之外，授权时必须勾选外部副作用');
        }
        const draft = {
          ...common,
          grant_unattended: grantUnattended,
          allow_external_side_effects: allowExternal,
        };
        if (model.value.trim()) draft.model = model.value.trim();
        await manageSchedule({ action: 'create', draft }, 'create');
      }
      dialog.close();
    } catch (error) {
      errorNode.textContent = error.message;
      submit.disabled = false;
    }
  });

  form.append(head, body, errorNode, footer);
  dialog.append(form);
  dialog.addEventListener('keydown', event => trapTab(dialog, event));
  dialog.addEventListener('close', () => dialog.remove(), { once: true });
  document.body.append(dialog);
  dialog.showModal();
  name.focus();
}

/* --------------------------------------------------------------- MCP page */

// Every row, state, tool and failure here comes from one ManageMcp answer on
// the selected session. Configuration is one input; a configured server is
// never painted as connected and a stale answer never overwrites a newer one.

const MCP_QUERY_TIMEOUT_MS = 45000;

function mcpSession() {
  return current?.session.id ?? null;
}

function resetMcpProjection() {
  const mutation = mcpMutation;
  for (const pending of mcpPending.values()) clearTimeout(pending.timer);
  mcpPending.clear();
  mcpMutation = null;
  // A session switch must not leave a caller awaiting a promise nobody owns.
  if (mutation) mutation.reject(new Error('会话已切换，MCP 操作结果未确认'));
  mcpBoard = emptyMcpView();
  mcpRowsSignature = null;
}

/** Rebind the projection when the selected session changed. The rows belong to
 *  the session's runtime, so they must not survive a switch. */
function syncMcpSession() {
  const sessionId = mcpSession();
  if (mcpBoard.sessionId === sessionId) return false;
  resetMcpProjection();
  mcpBoard.sessionId = sessionId;
  return true;
}

function resetMcpForSessionChange() {
  resetMcpProjection();
  mcpBoard.sessionId = mcpSession();
  if ($('settings-dialog').open && settingsSection === 'mcp') {
    paintMcp();
    if (mcpBoard.sessionId) readMcp({ silent: true });
  }
}

function paintMcp() {
  if ($('settings-dialog').open && settingsSection === 'mcp') renderSettings();
}

function stopMcpPolling() {
  if (!mcpPollTimer) return;
  clearInterval(mcpPollTimer);
  mcpPollTimer = null;
}

function openMcpPage() {
  syncMcpSession();
  if (!mcpSession()) {
    paintMcp();
    return;
  }
  if (!mcpPollTimer) {
    mcpPollTimer = setInterval(() => {
      if (settingsSection !== 'mcp' || !$('settings-dialog').open || document.hidden) return;
      if (mcpBoard.busy || mcpBoard.listOutstanding > 0) return;
      readMcp({ silent: mcpBoard.loaded });
    }, 5000);
  }
  if (!mcpBoard.loaded && mcpBoard.listOutstanding === 0) readMcp({ silent: true });
}

function readMcp({ silent = false } = {}) {
  syncMcpSession();
  if (!mcpSession()) return;
  if (!silent) {
    mcpBoard.loading = true;
    mcpBoard.error = null;
    paintMcp();
  }
  void sendMcpRequest({ action: 'list' }, { kind: 'list' });
}

function refreshMcp() {
  if (syncMcpSession()) {
    if ($('settings-dialog').open && settingsSection === 'mcp' && mcpSession()) readMcp({ silent: true });
    return;
  }
  if (!mcpSession()) return;
  if (mcpBoard.busy || mcpBoard.listOutstanding > 0) {
    mcpBoard.refreshQueued = true;
    return;
  }
  readMcp({ silent: mcpBoard.loaded });
}

function mcpSendFailure(queryId, message) {
  const pending = mcpPending.get(queryId);
  if (pending) {
    clearTimeout(pending.timer);
    mcpPending.delete(queryId);
  }
  const mutation = mcpMutation?.queryId === queryId ? mcpMutation : null;
  if (mutation) {
    mcpMutation = null;
    mcpBoard.busy = null;
    mcpBoard.actionError = message;
    mutation.reject(new Error(message));
  }
  if (pending?.kind === 'list') {
    mcpBoard.listOutstanding = Math.max(0, mcpBoard.listOutstanding - 1);
    mcpBoard.loading = false;
    mcpBoard.error = message;
  }
  paintMcp();
}

async function sendMcpRequest(request, { kind = 'list', intent = null, queryId = crypto.randomUUID() } = {}) {
  const sessionId = mcpSession();
  if (!sessionId) {
    mcpBoard.error = '先打开一个会话：MCP 管理通过该会话所属的 Runtime 执行。';
    paintMcp();
    return null;
  }
  if (kind === 'list') {
    mcpBoard.lastListQuery = queryId;
    mcpBoard.listOutstanding += 1;
  }
  const pending = { kind, intent, queryId, timer: null };
  pending.timer = setTimeout(() => {
    mcpSendFailure(queryId, 'Runtime 未回答这次 MCP 请求，结果未知；请刷新后再试。');
  }, MCP_QUERY_TIMEOUT_MS);
  mcpPending.set(queryId, pending);
  const command = {
    type: 'manage_mcp',
    requester_session_id: sessionId,
    query_id: queryId,
    request,
  };
  try {
    const result = await api.deliver(commandEnvelope(sessionId, command, current.session.last_sequence ?? 0));
    if (!result?.ok) mcpSendFailure(queryId, result?.error?.message ?? 'Runtime 拒绝了这次 MCP 请求');
    return queryId;
  } catch (error) {
    mcpSendFailure(queryId, error?.message ?? 'MCP 请求发送失败');
    return null;
  }
}

function manageMcp(request, intent, { target = null } = {}) {
  if (mcpBoard.busy) return Promise.reject(new Error('上一个 MCP 操作还在处理中。'));
  const sessionId = mcpSession();
  if (!sessionId) return Promise.reject(new Error('先打开一个会话：MCP 管理通过该会话所属的 Runtime 执行。'));
  mcpBoard.busy = { intent };
  mcpBoard.error = null;
  mcpBoard.actionError = null;
  mcpBoard.notice = null;
  paintMcp();
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    mcpMutation = { queryId, intent, target, resolve, reject };
    void sendMcpRequest(request, { kind: 'mutation', intent, queryId });
  });
}

function consumeMcpEvent(frame) {
  const answer = mcpAnswer(frame, mcpSession());
  if (!answer) return false;
  const pending = mcpPending.get(answer.queryId);
  if (!pending) return false;
  clearTimeout(pending.timer);
  mcpPending.delete(answer.queryId);
  const response = answer.response;
  const rows = mcpRows(response);
  const responseError = mcpResponseError(response);
  if (pending.kind === 'list') {
    mcpBoard.listOutstanding = Math.max(0, mcpBoard.listOutstanding - 1);
    if (mcpListAnswerIsCurrent(mcpBoard, answer.queryId)) {
      const firstPaint = !mcpBoard.loaded;
      const wasLoading = mcpBoard.loading;
      const signature = JSON.stringify(rows.map(server => [
        server.name, server.state, server.enabled, server.generation,
        server.tool_count, server.last_error ?? null, server.protocol ?? null,
        (server.tools ?? []).map(tool => tool.exposed_name),
      ]));
      const rowsChanged = signature !== mcpRowsSignature;
      const errorChanged = mcpBoard.error !== responseError;
      mcpRowsSignature = signature;
      mcpBoard.servers = rows;
      mcpBoard.loaded = true;
      mcpBoard.loading = false;
      mcpBoard.error = responseError;
      if (mcpBoard.selected && !mcpServerByName(rows, mcpBoard.selected)) mcpBoard.selected = null;
      if (mcpBoard.refreshQueued) {
        mcpBoard.refreshQueued = false;
        refreshMcp();
      }
      if (firstPaint || rowsChanged || errorChanged || wasLoading) paintMcp();
      return true;
    }
    paintMcp();
    return true;
  }
  const mutation = mcpMutation?.queryId === answer.queryId ? mcpMutation : null;
  if (mutation) {
    mcpMutation = null;
    mcpBoard.busy = null;
    if (responseError) {
      mcpBoard.actionError = responseError;
      mutation.reject(new Error(responseError));
    } else {
      const target = mutation.intent === 'reconnect' && mutation.target
        ? mcpServerByName(rows, mutation.target)
        : null;
      mcpBoard.servers = rows;
      mcpBoard.loaded = true;
      if (target && target.state !== 'connected') {
        // The management action completed, but the connection it asked for did
        // not. The runtime's row is the fact; never toast a failure as success.
        mcpBoard.actionError = target.last_error
          ? `连接测试失败：${target.last_error}`
          : '连接测试失败：Runtime 没有建立连接';
        mutation.reject(new Error(mcpBoard.actionError));
      } else {
        mcpBoard.actionError = null;
        mcpBoard.notice = mcpIntentLabel(mutation.intent);
        mutation.resolve(response);
      }
    }
  } else {
    // A mutation answer whose page state was replaced is still the runtime's
    // latest authority; applying it is not an optimistic update.
    mcpBoard.servers = rows;
    mcpBoard.loaded = true;
    mcpBoard.actionError = responseError;
  }
  if (mcpBoard.selected && !mcpServerByName(mcpBoard.servers, mcpBoard.selected)) mcpBoard.selected = null;
  if (mcpBoard.refreshQueued) {
    mcpBoard.refreshQueued = false;
    refreshMcp();
  }
  paintMcp();
  return true;
}

/** A transport loss makes every in-flight MCP request outcome-unknown. Never
 *  leave a mutation latched as busy or a list as loading forever. */
function mcpTransportLost() {
  const hadWork = mcpPending.size > 0 || mcpMutation;
  for (const pending of mcpPending.values()) clearTimeout(pending.timer);
  mcpPending.clear();
  const mutation = mcpMutation;
  mcpMutation = null;
  mcpBoard.busy = null;
  mcpBoard.loading = false;
  mcpBoard.listOutstanding = 0;
  if (mutation) {
    mcpBoard.actionError = 'Runtime 连接中断；MCP 操作结果未确认。';
    mutation.reject(new Error('Runtime 连接中断，MCP 操作结果未知'));
  }
  if (hadWork) {
    mcpBoard.error = 'Runtime 连接中断；MCP 状态与操作结果未确认。重新连接后会重新读取。';
    paintMcp();
  }
}

function mcpMetaLine() {
  const counts = mcpCounts(mcpBoard.servers);
  const source = mcpBoard.servers.find(server => server.source)?.source;
  const meta = el('div', 'provider-config-meta');
  meta.append(el('span', 'provider-config-path', `配置：${source || '全局 config.toml（与 CLI/TUI 共享）'}`));
  meta.append(el('span', 'provider-runtime', `${counts.configured} 个服务 · ${counts.connected} 个已连接 · ${counts.tools} 个工具`));
  if (!connectionUsable(connectionState)) {
    meta.append(el('span', 'mcp-runtime-state warn', 'Runtime 未连接：连接状态暂不可确认'));
  }
  return meta;
}

function renderMcpSettings(content) {
  const changed = syncMcpSession();
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, 'MCP 服务'));
  const tools = el('div', 'settings-toolbar');
  const add = el('button', 'button primary small', '添加服务');
  add.type = 'button';
  add.disabled = !mcpSession();
  add.addEventListener('click', () => openMcpEditor(null));
  const refresh = el('button', 'button ghost small', '刷新');
  refresh.type = 'button';
  refresh.disabled = !mcpSession() || Boolean(mcpBoard.busy);
  refresh.addEventListener('click', () => readMcp());
  const reload = el('button', 'button ghost small', '重新加载配置');
  reload.type = 'button';
  reload.disabled = !mcpSession() || Boolean(mcpBoard.busy);
  reload.addEventListener('click', () => {
    manageMcp({ action: 'reload' }, 'reload')
      .then(() => toast('已请求 Runtime 重新加载 MCP 配置', { tone: 'success', holdMs: 2400 }))
      .catch(error => toast(`重新加载失败：${error.message}`, { tone: 'error', holdMs: 5200 }));
  });
  tools.append(add, refresh, reload);
  head.append(tools);
  content.append(head, el('p', 'settings-lead', '服务由当前会话的 Runtime 连接。这里只改全局配置，不会另建会话，也不会安装程序。'));

  if (!mcpSession()) {
    const empty = el('div', 'settings-card');
    empty.append(
      el('h3', undefined, '先打开一个会话'),
      el('p', undefined, '连接状态和工具目录只来自这个会话的 Runtime。'),
    );
    const actions = el('div', 'settings-actions');
    const back = el('button', 'button primary small', '返回主页');
    back.type = 'button';
    back.addEventListener('click', () => closeSettings());
    actions.append(back);
    empty.append(actions);
    content.append(empty);
    return;
  }

  if (!current?.session.repository) {
    content.append(el('div', 'settings-note', '当前会话没有工作区：可以查看和编辑全局 MCP 配置，但 Runtime 无法在这个会话启动 stdio Server，连接测试会如实失败。'));
  }

  if (changed && !mcpBoard.loading && mcpBoard.listOutstanding === 0) {
    // A tab switch onto this page after the selection changed: read once the
    // render completes instead of mutating while settings are being painted.
    setTimeout(() => {
      if ($('settings-dialog').open && settingsSection === 'mcp' && mcpSession()) readMcp({ silent: true });
    }, 0);
  }

  content.append(mcpMetaLine());
  if (mcpBoard.error) {
    const error = el('div', 'schedule-banner error');
    error.setAttribute('role', 'alert');
    error.textContent = mcpBoard.error;
    content.append(error);
  }
  if (mcpBoard.actionError) {
    const error = el('div', 'schedule-banner error');
    error.setAttribute('role', 'alert');
    error.textContent = mcpBoard.actionError;
    content.append(error);
  }
  if (mcpBoard.notice) content.append(el('div', 'schedule-banner notice', mcpBoard.notice));
  if (!mcpBoard.loaded && mcpBoard.loading) {
    content.append(el('div', 'settings-note', '正在从 Runtime 读取 MCP 服务…'));
    return;
  }
  if (mcpBoard.loaded && mcpBoard.servers.length === 0) {
    const empty = el('div', 'settings-card');
    empty.append(
      el('h3', undefined, '还没有 MCP 服务'),
      el('p', undefined, '添加后由 Runtime 连接和发现工具。配置只写入全局 config.toml；不会自动安装任何程序。'),
    );
    content.append(empty);
    return;
  }
  for (const server of mcpBoard.servers) content.append(mcpServerCard(server));
  content.append(el('p', 'settings-lead', '启用和连接由 Runtime 决定。工具是否进入会话还取决于该会话的 external_tools。'));
}

function mcpFact(label, value, code = false) {
  const field = el('div', 'schedule-field');
  field.append(el('div', 'schedule-field-label', label));
  field.append(el('div', `schedule-field-value${code ? ' provider-fact' : ''}`, value || '—'));
  return field;
}

function mcpServerCard(server) {
  const card = el('div', 'settings-card mcp-card');
  card.dataset.server = server.name;
  const view = mcpStateView(server);
  const head = el('div', 'mcp-card-head');
  const stateDot = el('span', `mcp-state ${view.tone}`);
  stateDot.setAttribute('aria-hidden', 'true');
  head.append(stateDot, el('span', 'mcp-name', server.name), el('span', 'provider-tag', mcpTransportLabel(server.transport)));
  head.append(el('span', 'provider-tag', server.enabled ? '已启用' : '已停用'));
  if (Number.isInteger(server.tool_count) && server.state === 'connected') {
    head.append(el('span', 'provider-tag', `${server.tool_count} 个工具`));
  }
  head.append(el('span', `mcp-state-label ${view.tone}`, view.label));
  const toggle = switchControl(server.enabled, value => void toggleMcpServer(server, value), { disabled: Boolean(mcpBoard.busy) });
  toggle.querySelector('input')?.setAttribute('aria-label', `${server.name} 启用`);
  head.append(toggle);
  card.append(head);
  const detail = el('div', 'mcp-state-detail', mcpStateDetail(server));
  card.append(detail);
  const endpoint = el('div', 'provider-fact mcp-endpoint', server.endpoint || '未设置端点');
  endpoint.title = server.endpoint || '';
  card.append(endpoint);
  if (server.last_error) {
    const category = mcpFailureCategory(server.last_error);
    const error = el('div', 'schedule-banner error mcp-error');
    error.append(el('strong', undefined, category ?? '连接失败'), document.createTextNode(` ${server.last_error}`));
    card.append(error);
  }

  const actions = el('div', 'settings-actions provider-actions');
  const connectLabel = server.state === 'connected' ? '重新连接' : '连接测试';
  const connect = el('button', 'button secondary small', mcpBoard.busy ? '处理中…' : connectLabel);
  connect.type = 'button';
  connect.disabled = !server.enabled || Boolean(mcpBoard.busy) || server.state === 'connecting';
  connect.addEventListener('click', () => void reconnectMcp(server));
  const selected = mcpBoard.selected === server.name;
  const tools = el('button', 'button ghost small', selected ? '收起工具' : `工具${Number.isInteger(server.tool_count) ? `（${server.tool_count}）` : ''}`);
  tools.type = 'button';
  tools.addEventListener('click', () => {
    mcpBoard.selected = selected ? null : server.name;
    paintMcp();
  });
  const edit = el('button', 'button ghost small', '编辑');
  edit.type = 'button';
  edit.disabled = Boolean(mcpBoard.busy);
  edit.addEventListener('click', () => openMcpEditor(server));
  const remove = el('button', 'button ghost small provider-danger', '删除');
  remove.type = 'button';
  remove.disabled = Boolean(mcpBoard.busy);
  remove.addEventListener('click', () => void removeMcpServer(server));
  actions.append(connect, tools, edit, remove);
  card.append(actions);
  if (selected) card.append(mcpServerDetail(server));
  return card;
}

function mcpNameRefs(label, refs, emptyText) {
  const wrap = el('div', 'mcp-name-refs');
  wrap.append(el('div', 'schedule-field-label', label));
  if (!refs?.length) {
    wrap.append(el('div', 'schedule-field-value', emptyText));
    return wrap;
  }
  for (const reference of refs) {
    // Only names. The runtime resolves the value at launch; it never travels
    // to a client.
    wrap.append(el('code', 'mcp-ref', reference.key === reference.source ? reference.key : `${reference.key} ← ${reference.source}`));
  }
  return wrap;
}

function mcpServerDetail(server) {
  const wrap = el('div', 'mcp-detail');
  const fields = el('div', 'schedule-fields mcp-fields');
  fields.append(
    mcpFact('传输', mcpTransportLabel(server.transport)),
    mcpFact('端点', server.endpoint, true),
    mcpFact('配置来源', server.source || '全局配置', true),
    mcpFact('连接代次', String(server.generation ?? 0)),
    mcpFact('最近尝试', server.last_attempt_at ? formatDateTime(server.last_attempt_at) : '—'),
    mcpFact('连接时间', server.connected_at ? formatDateTime(server.connected_at) : '—'),
  );
  wrap.append(fields);
  if (server.transport === 'stdio') {
    if (server.spec?.args?.length) {
      wrap.append(el('div', 'schedule-field-label', '启动参数'));
      const args = el('pre', 'mcp-schema mcp-args');
      args.textContent = server.spec.args.join('\n');
      wrap.append(args);
    }
    wrap.append(mcpNameRefs('环境变量（名称引用）', server.spec?.env ?? [], '未配置环境变量'));
  } else {
    wrap.append(mcpNameRefs('请求 Header（名称引用）', server.spec?.headers ?? [], '未配置请求 Header'));
    wrap.append(mcpNameRefs('Bearer Token', server.spec?.bearer_token_env ? [{ key: 'bearer_token_env', source: server.spec.bearer_token_env }] : [], '未配置 Bearer Token'));
  }

  const toolHead = el('div', 'mcp-tools-head');
  const known = Number.isInteger(server.tool_count) ? server.tool_count : 0;
  toolHead.append(el('h3', undefined, `工具（${server.state === 'connected' ? known : '未连接'}）`));
  if (server.tools_truncated) toolHead.append(el('span', 'provider-tag', '目录已截断'));
  wrap.append(toolHead);
  if (server.state !== 'connected') {
    wrap.append(el('div', 'settings-note', '连接成功后显示 Runtime 通过 tools/list 实际发现的工具；配置里的名称不代表工具存在。'));
  } else if (!server.tools?.length) {
    wrap.append(el('div', 'settings-note', '已连接，但 Server 没有声明任何工具。'));
  } else {
    for (const tool of server.tools) wrap.append(mcpToolRow(server, tool));
    if (server.tools_truncated) {
      wrap.append(el('div', 'settings-note', `Runtime 对单个服务的工具目录做了截断；总数以 ${known} 为准。`));
    }
  }
  return wrap;
}

function mcpToolRow(server, tool) {
  const details = el('details', 'mcp-tool');
  const summary = el('summary', 'mcp-tool-summary');
  summary.append(el('code', 'mcp-tool-name', tool.exposed_name));
  summary.append(el('span', 'provider-tag', `远程名 ${tool.remote_name}`));
  const admission = mcpAdmissionView(tool.admission);
  summary.append(el('span', `schedule-chip tone-${admission.tone}`, admission.label));
  if (tool.risk) summary.append(el('span', 'provider-tag', `风险 ${tool.risk}`));
  const required = mcpToolRequired(tool);
  if (required.length) summary.append(el('span', 'provider-tag', `必填 ${required.join(', ')}`));
  details.append(summary);
  const body = el('div', 'mcp-tool-body');
  body.append(el('div', 'schedule-field-label', `所属服务：${server.name}`));
  if (tool.description) body.append(el('p', 'mcp-tool-desc', tool.description));
  body.append(el('div', 'schedule-field-label', '输入 Schema'));
  const schema = el('pre', 'mcp-schema');
  schema.textContent = mcpToolSchemaText(tool);
  body.append(schema);
  if (tool.truncated) body.append(el('div', 'settings-note', 'Runtime 截断了这个工具的元数据；完整定义不可用。'));
  details.append(body);
  return details;
}

function mcpActionToast(prefix, error) {
  toast(`${prefix}：${error.message}`, { tone: 'error', holdMs: 5200 });
}

function reconnectMcp(server) {
  manageMcp({ action: 'reconnect', server: server.name }, 'reconnect', { target: server.name })
    .then(() => toast(`${server.name}：${mcpIntentLabel('reconnect')}`, { tone: 'success', holdMs: 2600 }))
    .catch(error => mcpActionToast(`连接 ${server.name} 失败`, error));
}

function toggleMcpServer(server, enabled) {
  manageMcp({ action: 'set_enabled', server: server.name, enabled }, 'set_enabled')
    .then(() => toast(`${server.name} 已${enabled ? '启用' : '停用'}`, { tone: 'success', holdMs: 2400 }))
    .catch(error => mcpActionToast(`${enabled ? '启用' : '停用'} ${server.name} 失败`, error));
}

async function removeMcpServer(server) {
  const ok = await confirmDialog({
    title: `删除 MCP 服务 ${server.name}？`,
    body: '只删除全局配置中的这条声明：不会卸载任何程序，也不会删除 Server 自己的数据。正在使用的连接会被关闭。',
    confirm: '删除',
    danger: true,
  });
  if (!ok) return;
  try {
    await manageMcp({ action: 'remove', server: server.name }, 'remove');
    if (mcpBoard.selected === server.name) mcpBoard.selected = null;
    toast(`${server.name}：${mcpIntentLabel('remove')}`, { tone: 'success', holdMs: 2600 });
    paintMcp();
  } catch (error) {
    mcpActionToast(`删除 ${server.name} 失败`, error);
  }
}

function mcpEditorInput(value, { placeholder = '', maxLength = 4096 } = {}) {
  const input = el('input', 'provider-editor-input');
  input.value = value ?? '';
  input.placeholder = placeholder;
  input.maxLength = maxLength;
  input.autocomplete = 'off';
  input.spellcheck = false;
  return input;
}

function mcpEditorTextarea(value, { placeholder = '', rows = 3, maxLength = 65536 } = {}) {
  const area = el('textarea', 'provider-editor-input mcp-editor-textarea');
  area.value = value ?? '';
  area.placeholder = placeholder;
  area.rows = rows;
  area.maxLength = maxLength;
  area.spellcheck = false;
  return area;
}

function openMcpEditor(server) {
  const editing = Boolean(server);
  const form = server ? formFromSpec(server.spec ?? {}) : {
    name: '', transport: 'stdio', command: '', argsText: '', envText: '',
    url: '', headersText: '', bearerTokenEnv: '', enabled: true,
  };
  const body = el('div', 'provider-editor-body');
  const name = mcpEditorInput(form.name, { placeholder: '例如 filesystem', maxLength: 64 });
  name.disabled = false;
  const transport = editorSelect([['stdio', 'stdio（本地进程）'], ['streamable_http', 'Streamable HTTP（远程）']], form.transport);
  const enabled = switchControl(form.enabled, () => {});
  const command = mcpEditorInput(form.command, { placeholder: '例如 npx 或 /usr/local/bin/my-mcp-server' });
  const args = mcpEditorTextarea(form.argsText, { placeholder: '每行一个参数', rows: 3 });
  const env = mcpEditorTextarea(form.envText, { placeholder: '每行一个 KEY=ENV_VAR；只写名称，不写密钥', rows: 3 });
  const url = mcpEditorInput(form.url, { placeholder: 'https://example.com/mcp', maxLength: 2048 });
  const headers = mcpEditorTextarea(form.headersText, { placeholder: '每行一个 Header=ENV_VAR；只写名称', rows: 3 });
  const bearer = mcpEditorInput(form.bearerTokenEnv, { placeholder: '例如 SERVICE_TOKEN', maxLength: 256 });
  const stdioGroup = el('div', 'mcp-editor-group');
  stdioGroup.append(
    editorField('启动命令', command, '按原样执行，不经过 shell；用户参数不会被拼接成命令。'),
    editorField('参数', args, '每行一个参数。'),
    editorField('环境变量', env, '格式 KEY=环境变量名。CodeLeveler 只保存名称引用，启动时从进程环境解析；不保存密钥值。'),
  );
  const httpGroup = el('div', 'mcp-editor-group');
  httpGroup.append(
    editorField('URL', url, '只支持 http(s)；不要带用户信息或查询参数。'),
    editorField('Headers', headers, '格式 Header=环境变量名；Authorization 请使用下面的 Bearer Token。'),
    editorField('Bearer Token 环境变量', bearer, '只填写环境变量名，不填写 Token 本身。'),
  );
  const showTransport = () => {
    stdioGroup.hidden = transport.value !== 'stdio';
    httpGroup.hidden = transport.value !== 'streamable_http';
  };
  transport.addEventListener('change', showTransport);
  showTransport();
  body.append(
    editorField('服务名', name, editing ? '改名会替换旧声明，并关闭旧连接。' : '用于模型侧的 mcp__<服务名>__<工具名> 前缀。'),
    editorField('传输', transport, '只列出 Runtime 实际支持的传输方式。'),
    editorField('启用', enabled),
    stdioGroup,
    httpGroup,
  );
  providerEditorDialog({
    title: editing ? `编辑 MCP 服务 ${server.name}` : '添加 MCP 服务',
    body,
    saveLabel: editing ? '保存' : '添加',
    onSave: async ({ error, save, close }) => {
      error.hidden = true;
      const built = specFromForm({
        name: name.value,
        transport: transport.value,
        command: command.value,
        argsText: args.value,
        envText: env.value,
        url: url.value,
        headersText: headers.value,
        bearerTokenEnv: bearer.value,
        enabled: enabled.querySelector('input')?.checked !== false,
      });
      if (built.error) {
        error.textContent = built.error;
        error.hidden = false;
        return;
      }
      save.disabled = true;
      const previousSelection = mcpBoard.selected;
      try {
        await manageMcp(
          editing
            ? { action: 'update', original_name: server.name, spec: built.spec }
            : { action: 'add', spec: built.spec },
          editing ? 'update' : 'add',
        );
        mcpBoard.selected = previousSelection === server?.name || !editing ? built.spec.name : previousSelection;
        close();
        toast(`${built.spec.name}：${mcpIntentLabel(editing ? 'update' : 'add')}`, { tone: 'success', holdMs: 2600 });
        paintMcp();
      } catch (failure) {
        error.textContent = failure.message;
        error.hidden = false;
        save.disabled = false;
      }
    },
  });
}

/* ------------------------------------------------------------ event stream */

api.onEvent(frame => {
  if (!sideMode) {
    if (frame.event === 'bots_changed' || frame.event === 'connection') botNav.invalidate(frame);
    if (frame.event === 'bots_changed') return;
    if (knowledge.consumeEvent(frame)) return;
    if (frame.event === 'runtime' && frame.session_id === current?.session?.id
      && terminalEvents.has(frame.data?.type)) {
      knowledge.onTurnSettled();
    }
    knowledge.onRuntimeEvent(frame);
  }
  if (frame.event === 'session_syncing') {
    if (!current?.session?.id || frame.session_id === current.session.id) {
      setStateSyncing(true);
    }
    return;
  }
  if (consumeBrowserTestEvent(frame)) return;
  if (consumeMcpEvent(frame)) return;
  if (consumeScheduleEvent(frame)) return;
  if (consumeSkillEvent(frame)) return;
  if (consumeMemoryEvent(frame)) return;
  if (consumeReviewEvent(frame)) return;
  if (frame.event === 'connection') { applyConnection(frame); if (!sideMode) knowledge.onConnection(frame); return; }
  if (frame.event === 'restored') {
    // The Main process reopened the confirmed session after a bridge loss.
    // Apply the fresh snapshot; history stays authoritative and is reloaded.
    setStateSyncing(false);
    const result = frame.data ?? {};
    const session = result.session;
    if (!session?.id) return;
    currentSource = result.source_id ?? currentSource;
    const embedded = embeddedHistory(session);
    history = embedded ?? [];
    historyLoaded = embedded !== null;
    startupRecovery = session.startup_recovery ?? null;
    current = attachExtras(projectSnapshot(session, history, { awaitingHistory: !historyLoaded }), session);
    resetScheduleProjection();
    resetMcpForSessionChange();
    resetMemoryForSessionChange();
    resetSkillsForSessionChange();
    lastEventSeq = session.last_sequence ?? 0;
    activeView = 'chat';
    liveTrajectory = [];
    liveTurnStartAt = null;
    liveTurnClosed = false;
    trajectorySelectedId = null;
    trajectoryNodeLimit = 50;
    trajectoryRange = null;
    trajectoryViewport = null;
    const restoredKey = draftKeyFor(currentSource, session.id);
    $('message').value = sessionDraft(restoredKey, session.id) ?? $('message').value;
    queueDraftScan(restoredKey, $('message').value);
    reconcileUserShellTabs();
    render();
    applyConnection({ event: 'connection', state: 'connected', resumed: true });
    if (!historyLoaded) reloadHistory();
    refreshRunTelemetry();
    setTimeout(refreshContextUsage, 0);
    // A reconnect is where a settlement this client missed becomes visible.
    requestReviews();
    refreshTasks();
    if (!sideMode) knowledge.onSessionChanged();
    return;
  }
  if (attachmentEarly && frame.session_id === attachmentEarly.sessionId && frame.event === 'runtime'
    && ['attachment_added', 'attachment_processing_failed'].includes(frame.data?.type)
    && frame.data.command_id && !attachmentEarly.events.some(event => event.command_id === frame.data.command_id)) {
    if (attachmentEarly.events.length < 16) attachmentEarly.events.push(frame.data);
  }
  if (frame.event === 'error') {
    if (current?.diffQuery?.status === 'pending') {
      current = expireDiffQuery(current, current.diffQuery.id, 'Runtime 连接中断，变更结果未确认');
      renderRightbar();
    }
    showError(frame.error.message);
    return;
  }
  if (frame.event === 'handoff') return;
  if (frame.event === 'runtime' && ['secret_captured', 'secret_capture_failed'].includes(frame.data?.type)) {
    applySecretCaptureEvent(frame.data);
    return;
  }
  if (frame.session_id === current?.session.id && frame.event === 'runtime'
    && ['attachment_added', 'attachment_processing_failed'].includes(frame.data?.type)) {
    const previous = attachments();
    const next = applyUploadEvent(previous, frame.data);
    if (next !== previous) {
      attachmentDrafts.set(draftKey(), next);
      uploadingKey = null;
      renderAttachments();
    }
  }
  if (frame.event === 'runtime' && frame.session_id !== current?.session.id) {
    // A suspended running session keeps only its already-received live
    // projection for display continuity. A terminal event discards it; the
    // durable history query owns the settled transcript.
    const cached = suspendedSessions.get(frame.session_id);
    if (cached && frame.data?.type) {
      if (terminalEvents.has(frame.data.type)) suspendedSessions.delete(frame.session_id);
      else suspendedSessions.set(frame.session_id, applyEvent(cached, frame.data));
    }
    return;
  }
  if (frame.session_id !== current?.session.id) return;
  if (frame.event === 'snapshot') {
    if (staleSequence(frame.data.last_sequence)) { setStateSyncing(false); return; }
    setStateSyncing(false);
    startupRecovery = frame.data.startup_recovery ?? null;
    lastEventSeq = Math.max(lastEventSeq, frame.data.last_sequence ?? 0);
    const prior = current;
    const diffQuery = current?.diffQuery;
    const diffError = current?.diffError;
    const previousModels = prior ? sessionModelState(prior.session) : null;
    const settledBackgroundTasks = current?.settledBackgroundTasks ?? [];
    const priorBackgroundTasks = current?.backgroundTasks ?? [];
    const receivedHistory = embeddedHistory(frame.data);
    if (receivedHistory !== null) {
      history = receivedHistory;
      historyLoaded = true;
    }
    const replayed = projectSnapshot(frame.data, history, { awaitingHistory: !historyLoaded });
    const nextModels = sessionModelState(replayed.session);
    const modelChanged = Boolean(prior)
      && (!sameModel(previousModels?.configured, nextModels.configured)
        || !sameModel(previousModels?.executing, nextModels.executing));
    const priorContext = modelChanged ? null : (current?.contextUsage ?? null);
    current = attachExtras(mergeRestoredConversation(replayed, prior), frame.data);
    current.session = replayed.session;
    current.status = replayed.status;
    current.plan = replayed.plan ?? current.plan;
    current.approvals = replayed.approvals;
    current.clarifications = replayed.clarifications;
    current.definitionTrust = replayed.definitionTrust;
    current.settledBackgroundTasks = settledBackgroundTasks;
    const reconciled = reconcileBackgroundJobs({
      active: (frame.data.active_background_tasks ?? []).map(job => activeJobRecord(job, priorBackgroundTasks)),
      prior: priorBackgroundTasks,
      records: frame.data.background_tasks ?? [],
      settled: settledBackgroundTasks,
    });
    current.backgroundTasks = reconciled.backgroundTasks;
    current.settledBackgroundTasks = reconciled.settledBackgroundTasks;
    current.contextUsage = priorContext;
    current.diffQuery = diffQuery;
    if (!frame.data.diff) current.diffError = diffError;
    reconcileUserShellTabs();
    render();
    if (!sideMode) knowledge.onSessionChanged();
    if (modelChanged) setTimeout(refreshContextUsage, 0);
    return;
  }
  if (frame.event !== 'runtime') return;
  const event = frame.data;
  if (event.type === 'startup_recovery') {
    startupRecovery = event.recovery ?? null;
    renderStartupRecovery();
    return;
  }
  if (event.type === 'diagnostics_loaded') {
    // A query answer, not conversation state: resolve the waiter that asked
    // for this exact report and never let it enter the transcript.
    const pending = diagnosticRequests.get(event.query_id);
    if (pending) {
      clearTimeout(pending.timer);
      diagnosticRequests.delete(event.query_id);
      pending.resolve(event.report);
    }
    return;
  }
  if (event.type === 'tool_output_loaded') {
    // A read answer, not conversation state: it resolves the query that asked
    // for it and never enters the transcript, trajectory or seq watermark.
    const pending = toolOutputRequests.get(event.query_id);
    if (pending) {
      clearTimeout(pending.timer);
      toolOutputRequests.delete(event.query_id);
      pending.resolve(event.output);
    }
    return;
  }
  if (event.type === 'usage_loaded') {
    if (sessionUsageQuery?.sessionId === current.session.id && event.query_id === sessionUsageQuery.queryId
      && event.report?.scope === 'session') {
      current = { ...current, sessionUsage: event.report };
      renderContextMeter();
    }
    return;
  }
  // Some bridges attach durable sequence numbers to live events. Once a
  // newer snapshot or event is applied, an earlier declaration cannot reopen
  // an older plan. Untagged Desktop streams retain their transport order.
  if (event.type === 'plan_updated' && typeof event.seq === 'number' && event.seq <= lastEventSeq) return;
  if (event.type === 'plan_updated' && current?.session?.id) {
    for (const key of [...dismissedPlanApprovals]) {
      if (key.startsWith(`${current.session.id}:`)) dismissedPlanApprovals.delete(key);
    }
  }
  recordLiveTrajectory(event);
  if (typeof event.seq === 'number') lastEventSeq = Math.max(lastEventSeq, event.seq);
  if (event.type === 'session_history_loaded') {
    history = event.entries ?? [];
    historyLoaded = true;
    liveTrajectory = [];
    const replayed = projectSnapshot(current.session, history, { awaitingHistory: false });
    current = retainInterruptedThoughts(mergeRestoredConversation(replayed, current), current);
    // History answers can arrive after a live PlanUpdated. Keep the plan the
    // current snapshot or event stream already projected.
    current.plan ??= replayed.plan;
    // Durable history can turn a seemingly empty session into a conversation.
    renderHeader();
    renderComposerMeta();
    renderContextMeter();
    renderConversation();
    if (rightbarOpen) renderRightbar();
    if (activeView === 'trajectory') renderTrajectory();
    return;
  }
  if (event.type === 'session_opened') {
    setStateSyncing(false);
    if (staleSequence(event.session.last_sequence)) return;
    lastEventSeq = Math.max(lastEventSeq, event.session.last_sequence ?? 0);
    awaitingSwitch = null;
    const previousModels = current ? sessionModelState(current.session) : null;
    const nextModels = sessionModelState(event.session);
    const modelChanged = Boolean(current)
      && (!sameModel(previousModels?.configured, nextModels.configured)
        || !sameModel(previousModels?.executing, nextModels.executing));
    const priorContext = modelChanged ? null : (current?.contextUsage ?? null);
    // The stale replay buffer predates whatever forced the reconnect; the
    // snapshot is the newer truth. Reload the durable log right after.
    const embedded = embeddedHistory(event.session);
    history = embedded ?? [];
    historyLoaded = embedded !== null;
    current = attachExtras(projectSnapshot(event.session, history, { awaitingHistory: !historyLoaded }), event.session);
    current.contextUsage = priorContext;
    resetMcpForSessionChange();
    resetMemoryForSessionChange();
    resetSkillsForSessionChange();
    liveTrajectory = [];
    liveTurnStartAt = null;
    liveTurnClosed = false;
    reconcileUserShellTabs();
    render();
    if (!historyLoaded) reloadHistory();
    refreshRunTelemetry();
    setTimeout(refreshContextUsage, 0);
    // A session's durable review index is read when the session is opened:
    // the replay carries the reviews its notices name, and this list also
    // reaches a row written before that mechanism. Terminal-time history
    // reloads do not repeat it.
    requestReviews();
    refreshTasks();
    return;
  }
  if (event.type === 'session_updated') {
    if (staleSequence(event.session.last_sequence)) { setStateSyncing(false); return; }
    setStateSyncing(false);
    lastEventSeq = Math.max(lastEventSeq, event.session.last_sequence ?? 0);
    const planBefore = current.plan;
    const modelBefore = current ? sessionModelState(current.session) : null;
    current = attachExtras(applySessionMetadata(current, event.session), event.session);
    const modelAfter = sessionModelState(current.session);
    // Any movement of the committed choice or the executing model changes
    // whose context accounting the meter may show.
    const modelChanged = !sameModel(modelBefore?.configured, modelAfter.configured)
      || !sameModel(modelBefore?.executing, modelAfter.executing);
    // The committed switch has been adopted by the live turn: the executing
    // model reached the choice WHILE the turn is running. A finished turn's
    // snapshot names the committed row as its model; that is not an adoption.
    const stillRunning = ['running', 'waiting_user'].includes(current.session.status);
    if (stillRunning && awaitingSwitch && awaitingSwitch.sessionId === current.session.id) {
      if (modelAfter.rejected && sameModel(modelAfter.rejected.model, awaitingSwitch.model)) {
        // The running turn could not apply the choice: this is not adoption.
        awaitingSwitch = null;
      } else if (modelAfter.executing && sameModel(modelAfter.executing, awaitingSwitch.model)
        && sameModel(modelAfter.executing, modelAfter.configured)) {
        const adopted = awaitingSwitch.model;
        awaitingSwitch = null;
        toast(`已切换模型：${adopted.model}`, { tone: 'info', holdMs: 1800 });
      }
    }
    reconcileUserShellTabs();
    renderHeader();
    renderComposerMeta();
    renderComposerDocks();
    renderContextMeter();
    renderSidebar();
    // The runtime's status changed on this event: a turn can be Running before
    // its first streaming frame arrives. controls() owns the Stop/Send
    // visibility, so it must refresh from the same event that changed the
    // status instead of waiting for the next full render.
    controls();
    // The status the runtime settles after a turn arrives here, not on the
    // terminal event. Refresh the running row and plan with the new status.
    if (current.plan !== planBefore && visiblePlanDetail()) renderRightbar();
    if (modelChanged) refreshContextUsage();
    scheduleConversation();
    return;
  }
  if (event.type === 'token_usage') {
    // A snapshot of the request that just reported. A missing reasoning
    // breakdown is unreported, not the previous request's count.
    current = {
      ...current,
      outputRate: streamedOutputRate(current.streamTiming, event.output_tokens, performance.now()) ?? current.outputRate,
      usage: {
        input_tokens: event.input_tokens ?? null,
        output_tokens: event.output_tokens ?? null,
        cached_input_tokens: event.cached_input_tokens ?? null,
        reasoning_tokens: event.reasoning_tokens ?? null,
      },
    };
    renderContextMeter();
    scheduleRunTelemetry();
    scheduleConversation();
    return;
  }
  if (event.type === 'context_usage') {
    current = { ...current, contextUsage: event.accounting, streamTiming: { first: null, last: null } };
    renderContextMeter();
    return;
  }
  if (event.type === 'context_loaded') { current = { ...current, contextUsage: event.accounting ?? current.contextUsage }; renderContextMeter(); return; }
  if (event.type === 'budget_loaded') {
    // A query answer, not conversation state. A stale correlation is dropped:
    // the status belongs to the session/epoch the client is showing now.
    if (!budgetQueryId || event.query_id !== budgetQueryId) return;
    current = { ...current, budget: event.status ?? null };
    renderContextMeter();
    renderGoalStatus();
    return;
  }
  if (event.type === 'child_history_loaded') {
    const sessionId = event.session_id ?? current?.session?.id;
    if (current?.session.id === sessionId
      && agentDrilldown
      && agentDrilldown.parentSessionId === sessionId
      && agentDrilldown.childId === event.child_id
      && (!agentDrilldown.historyQueryId || !event.query_id || agentDrilldown.historyQueryId === event.query_id)) {
      const key = drilldownDraftKey(sessionId, event.child_id);
      const buffered = childHistoryBuffers.get(key) ?? [];
      childHistoryBuffers.delete(key);
      agentDrilldown.history = mergeChildHistoryEntries(event.entries ?? [], buffered);
      agentDrilldown.historyLoaded = true;
      agentDrilldown.historyReadOnly = !!event.read_only;
      agentDrilldown.historyReason = event.reason ?? '';
      agentDrilldown.historyError = null;
      scheduleConversation();
      controls();
    }
    return;
  }
  if (event.type === 'child_history_appended') {
    const sessionId = event.session_id;
    if (!current?.session || current.session.id !== sessionId || !event.child_id) return;
    const entries = Array.isArray(event.entries) ? event.entries : [];
    if (!entries.length) return;
    if (agentDrilldown
      && agentDrilldown.parentSessionId === sessionId
      && agentDrilldown.childId === event.child_id) {
      if (agentDrilldown.historyLoaded) {
        agentDrilldown.history = mergeChildHistoryEntries(agentDrilldown.history, entries);
        scheduleConversation();
        controls();
      } else {
        bufferChildHistory(drilldownDraftKey(sessionId, event.child_id), entries);
      }
    }
    return;
  }
  if (event.type === 'child_input_accepted') {
    const sessionId = event.session_id;
    if (!current?.session || current.session.id !== sessionId || !event.child_id) return;
    const text = String(event.text ?? '').trim();
    const key = drilldownDraftKey(sessionId, event.child_id);
    const pending = text ? (childPendingSubmissions.get(key)?.get(text) ?? 0) : 0;
    if (pending > 0) {
      dropChildPendingSubmission(sessionId, event.child_id, text);
      clearAcceptedChildDraft(sessionId, event.child_id, text);
    }
    if (agentDrilldown
      && agentDrilldown.parentSessionId === sessionId
      && agentDrilldown.childId === event.child_id) {
      scheduleConversation();
      controls();
    }
    return;
  }
  if (event.type === 'child_followup_started') {
    const sessionId = event.session_id;
    if (!current?.session || current.session.id !== sessionId || !event.child_id) return;
    markChildFollowupRunning(sessionId, event.child_id, true);
    const child = (current.children ?? []).find(item => item.id === event.child_id);
    if (child) {
      child.state = 'running';
      child.done = false;
      child.ok = false;
    }
    renderHeader();
    if (summaryMode !== 'none') renderSummary();
    if (agentDrilldown
      && agentDrilldown.parentSessionId === sessionId
      && agentDrilldown.childId === event.child_id) {
      scheduleConversation();
      controls();
    }
    return;
  }
  if (event.type === 'child_followup_finished') {
    const sessionId = event.session_id;
    if (!current?.session || current.session.id !== sessionId || !event.child_id) return;
    markChildFollowupRunning(sessionId, event.child_id, false);
    childPendingSubmissions.delete(drilldownDraftKey(sessionId, event.child_id));
    const child = (current.children ?? []).find(item => item.id === event.child_id);
    if (child) {
      child.state = 'settled';
      child.done = true;
      child.ok = !!event.ok;
      child.summary = event.summary ?? child.summary;
    }
    renderHeader();
    if (summaryMode !== 'none') renderSummary();
    if (agentDrilldown
      && agentDrilldown.parentSessionId === sessionId
      && agentDrilldown.childId === event.child_id) {
      scheduleConversation();
      controls();
    }
    if (rightbarOpen) renderRightbar();
    return;
  }
  if (event.type.startsWith('sub_agent_')) {
    current = applySubagentEvent(current, event);
    renderHeader();
    if (summaryMode !== 'none') renderSummary();
    if (rightbarOpen) renderRightbar();
    return;
  }
  if (event.type.startsWith('background_task_') || event.type === 'background_tasks_reconciled') {
    current = applyBackgroundEvent(current, event);
    renderHeader();
    if (event.type === 'background_task_output') {
      updateBackgroundOutput(event.task_id);
    } else {
      refreshBackgroundTab();
      if (summaryMode !== 'none') renderSummary();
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
    providerTest = null;
    void refreshProviders({ quiet: true });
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
    terminals.executionOutput(event.execution_id, event.data_base64);
    return;
  }
  const pendingDiff = current.diffQuery?.status === 'pending' && event.query_id === current.diffQuery.id;
  const statusBefore = current.status;
  const activityBefore = current.activity;
  const retryBefore = modelRetry;
  current = applyEvent(current, event);
  observeLiveToolClock(event);
  if (event.type === 'context_compacted') {
    current = { ...current, contextUsage: null };
    renderContextMeter();
    refreshContextUsage();
  }
  if (typeof event.type === 'string' && event.type.startsWith('user_shell_')) {
    if (event.type === 'user_shell_exited') terminals.executionExited(event);
    reconcileUserShellTabs();
    persistRightbar();
  }
  if (event.type === 'assistant_message_started' || event.type === 'reasoning_started') {
    current.streamTiming ??= { first: null, last: null };
  }
  if (current.streamTiming && (event.type === 'assistant_text_delta' || event.type === 'reasoning_delta') && event.delta) {
    const now = performance.now();
    current.streamTiming = { first: current.streamTiming.first ?? now, last: now };
  } else if (['assistant_attempt_reset', 'tool_call_completed', 'turn_yielded'].includes(event.type)
    || terminalEvents.has(event.type)) {
    current.streamTiming = null;
  }
  if ((event.type === 'user_message_added' && event.message?.kind == null) || event.type === 'goal_recovery') {
    if (displayedGoalTerminal?.sessionId === current.session.id) displayedGoalTerminal = null;
  }
  const execution = current.session.execution_task;
  if (execution && (execution.running || event.type === 'task_cancelled')
    && current.session.collaboration === 'goal' && terminalEvents.has(event.type)) {
    const terminal = goalTerminalFromEvent(event);
    if (terminal) displayedGoalTerminal = {
      ...terminal, sessionId: current.session.id, goalId: execution.goal_id, turn: current.session.latest_turn_ordinal,
    };
  }
  if (event.type.startsWith('btw_') || event.type === 'goal_recap_created') renderBtw();
  // A review card and the report tab both read the conversation projection.
  // The terminal arrives here (not through a query), so the pane is repainted
  // from the durable fact instead of a local guess.
  if (typeof event.type === 'string' && event.type.startsWith('review_') && rightbarOpen) renderRightbar();
  // The header and composer read status/activity; when an event changes either
  // they must be refreshed here, not only on the next full render.
  if (current.status !== statusBefore || current.activity !== activityBefore) { renderHeader(); renderComposerMeta(); }
  modelRetry = event.type === 'model_retrying' ? { attempt: event.attempt ?? 0, max: event.max_attempts ?? 0 } : null;
  if (terminalEvents.has(event.type)) { pendingSubmit = false; renderContextMeter(); setTimeout(flushQueuedMessage, 0); }
  if (terminalEvents.has(event.type) && current?.session?.id) goalStatusProbes.delete(current.session.id);
  if (terminalEvents.has(event.type) && current?.session?.id) goalStops.delete(current.session.id);
  if (event.type === 'user_message_added' && current?.session?.id) goalStatusProbes.delete(current.session.id);
  if (event.type === 'user_message_added' && current?.session?.id) goalStops.delete(current.session.id);
  if (event.type === 'tool_call_started' && current?.session?.id
    && (current.session.collaboration ?? 'chat') === 'goal'
    && !current.session.execution_task
    && (goalStatusProbes.get(current.session.id) ?? 0) < GOAL_STATUS_PROBE_LIMIT) {
    // The goal record can be committed after the submit acknowledgement. A
    // probe can therefore miss it; retry on a later tool of the same turn (at
    // most three times) instead of leaving the bar absent or polling.
    goalStatusProbes.set(current.session.id, (goalStatusProbes.get(current.session.id) ?? 0) + 1);
    void refreshMetadata().catch(() => {});
  }
  if (event.type === 'goal_continuation_stopped' && current?.session?.id) {
    // The last window's yielded terminal already closed that window; the
    // runtime only refused to open another empty one. The goal still owes
    // work, so this is a warning — never a completion or failure receipt.
    const windows = event.consecutive_windows_without_work ?? 0;
    goalStops.set(current.session.id, { goalId: execution?.goal_id, turn: current.session.latest_turn_ordinal, windows });
    renderGoalStatus();
    return;
  }
  if (event.type === 'turn_yielded' && !openingTask) {
    // A goal window closed with work still owed; the runtime continues the
    // same logical turn in a fresh window. This is NOT a completion — no
    // receipt is painted — and the snapshot is re-read so the Goal bar shows
    // the runtime's own projection rather than a window-local guess.
    refreshSnapshot().catch(error => {
      if (isSnapshotRetryableError(error)) scheduleSnapshotRetry(current.session.id);
      else showError(error.message);
    });
  }
  if (terminalEvents.has(event.type) && sessionFileRoot()) {
    // The turn may have created, changed or removed files. Reload the file
    // tree's already-open directories and every open preview from disk; the
    // tab's own renderer choice and scroll target survive, only the bytes
    // change. A preview is read-only, so there is no edit to protect.
    refreshWorkspaceViews(current.session);
  }
  if (terminalEvents.has(event.type) && hasWorkspace()) {
    const attemptDiff = (attempt = 0) => {
      if (attempt > 6 || !current?.session?.repository) return;
      if (loading || uncertain) { setTimeout(() => attemptDiff(attempt + 1), 400); return; }
      requestDiff();
    };
    setTimeout(() => attemptDiff(), 800);
  }
  if ((event.type === 'tool_call_started' || event.type === 'tool_call_completed') && event.duration_ms !== undefined) {
    const tool = current.tools.find(item => item.id === event.id);
    if (tool) tool.durationMs = event.duration_ms;
  }
  if (event.type === 'tool_call_completed') {
    // These two tools change the Skill registry on disk. The next list answer
    // is the authority; this only asks for it while the change is fresh.
    const tool = current.tools.find(item => item.id === event.id);
    if (tool && ['save_skill', 'delete_skill'].includes(tool.name)) requestSkills({ force: true });
    if (event.ok && tool?.name === 'update_plan' && current.session.collaboration === 'goal'
      && current.plan?.state !== 'active') {
      // A fast tool can commit its plan just after the admission snapshot.
      const sessionId = current.session.id;
      void refreshMetadata().then(() => {
        if (current?.session.id !== sessionId) return;
        scheduleConversation();
        if (rightbarOpen) renderRightbar();
      }).catch(() => {});
    }
  }
  if (event.type === 'definition_trust_resolved') {
    // The resolved event arrives for every client; the decision may have
    // written a persistent approval. Re-read the registry instead of guessing
    // from the decision.
    if (current) requestSkills({ force: true });
  }
  if (['diff_updated', 'diff_failed'].includes(event.type) && current.diffQuery
    && event.query_id === current.diffQuery.id
    && ['confirmed', 'failed'].includes(current.diffQuery.status)) {
    if (pendingDiff && rightbarOpen) {
      const tab = Object.values(rightbarTabs).find(item => item.kind === 'changes');
      if (tab && !tab.selected) tab.selected = current.diff?.files?.[0]?.path ?? null;
    }
    renderRightbar();
    renderConversation();
  }
  controls();
  if (event.type === 'assistant_text_delta' && current.activity === activityBefore && modelRetry === retryBefore) scheduleStreamingPaint();
  else scheduleConversation();
  if ((event.type === 'plan_updated' && visiblePlanDetail()) || ['diff_updated', 'diff_failed'].includes(event.type)
    || (['tool_call_started', 'tool_call_completed'].includes(event.type)
      && current.tools.some(tool => tool.id === event.id && browserActivity(tool)))) {
    renderRightbar();
  }
  if (['approval_requested', 'approval_resolved', 'clarification_requested', 'clarification_resolved', 'definition_trust_requested', 'definition_trust_resolved'].includes(event.type)) renderInteractions();
  if (terminalEvents.has(event.type) || [
    'user_message_added', 'goal_recovery', 'plan_updated', 'approval_requested', 'approval_resolved',
    'clarification_requested', 'clarification_resolved', 'definition_trust_requested', 'definition_trust_resolved',
  ].includes(event.type)) renderGoalStatus();
  if (event.type === 'turn_progress') scheduleRunTelemetry();
  if (terminalEvents.has(event.type) && !openingTask) {
    // Read-only settlement refresh must not lock navigation or consume clicks.
    const sessionId = current.session.id;
    (async () => {
      const historyLoaded = await refreshSnapshot();
      if (openingTask || current?.session.id !== sessionId) return;
      refreshRunTelemetry();
      if (!historyLoaded) await loadHistory();
      await refreshTasks();
    })().catch(error => {
      if (isSnapshotRetryableError(error)) scheduleSnapshotRetry(sessionId);
      else showError(error.message);
    });
  }
  if (terminalEvents.has(event.type) && rightbarOpen) renderRightbar();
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
    pendingJobStops.delete(event.task_id);
    if (jobsArmed === event.task_id) disarmJob();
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
    pendingJobStops.delete(event.task_id);
    if (jobsArmed === event.task_id) disarmJob();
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
  if (paintPending) return;
  paintPending = true;
  requestAnimationFrame(() => {
    const full = fullPaintPending;
    paintPending = false;
    fullPaintPending = false;
    if (full) renderConversation();
    else renderStreamingMessage();
  });
}

function renderStreamingMessage() {
  const list = $('conversation');
  const scroller = $('conversation-scroll');
  if (!current || !current.streamingMessageId || openingTask || !list || !scroller) {
    renderConversation();
    return;
  }
  const items = conversationItems({ ...current, approvals: current.approvals ?? [] });
  const item = items.find(entry => entry.kind !== 'thought' && entry.kind !== 'live_thought' && entry.message?.id === current.streamingMessageId);
  const key = `message:${current.streamingMessageId}`;
  const row = list.querySelector(`[data-key="${key}"]`);
  if (!item || !row) {
    renderConversation();
    return;
  }
  const nearBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 120;
  assistantTextNode(new Map([[key, row]]), item);
  if (nearBottom) scroller.scrollTop = scroller.scrollHeight;
  if (!$('find-bar').hidden) updateFind();
  updateScrollBottom();
}

/* ------------------------------------------------------------------- boot */

// Overlay-style scrollbars: a scroller shows its thumb only while it is being
// scrolled (wheel, keys, drag) and fades out shortly after, like macOS.
function installTransientScrollbars() {
  const timers = new WeakMap();
  document.addEventListener('scroll', event => {
    const target = event.target;
    if (!(target instanceof window.Element)) return;
    target.classList.add('is-scrolling');
    clearTimeout(timers.get(target));
    timers.set(target, setTimeout(() => target.classList.remove('is-scrolling'), 900));
  }, { capture: true, passive: true });
}

function boot() {
  installTooltips();
  installTransientScrollbars();
  document.querySelector('.brand-mark').append(brandLogo(18));
  $('hero-mark').append(brandLogo(25));
  $('sidebar-toggle').append(iconNode('panel', { size: 16 }));
  $('leading-toggle').append(iconNode('panel', { size: 16 }));
  $('leading-new').append(iconNode('compose', { size: 16 }));
  $('new-session').querySelector('.new-session-content').append(iconNode('compose', { size: 16 }), el('span', undefined, '新会话'));
  $('nav-automation').append(iconNode('automation', { size: 16 }), el('span', undefined, '自动化任务'));
  if (!sideMode) botNav.init();
  const knowledgeCount = el('span', 'panel-count');
  knowledgeCount.id = 'nav-knowledge-count';
  knowledgeCount.hidden = true;
  $('nav-knowledge').append(iconNode('folderTree', { size: 16 }), el('span', undefined, '知识空间'), knowledgeCount);
  $('session-search').append(iconNode('search', { size: 14 }));
  $('view-options').append(iconNode('sliders', { size: 14 }));
  $('create-workspace').append(iconNode('plus', { size: 16 }));
  $('create-workspace').addEventListener('click', event => editWorkspace(event.currentTarget));
  $('add-workspace').append(iconNode('folderPlus', { size: 14 }));
  $('account-menu').querySelector('.account-icon').append(iconNode('settings', { size: 16 }));
  $('sidebar-update').addEventListener('click', () => openSettings('general'));
  if (!sideMode) checkForUpdate();
  $('floating-right-toggle').append(iconNode('panelRight', { size: 16 }));
  $('header-session-menu').append(iconNode('more', { size: 16 }));
  $('header-summary-toggle').append(iconNode('fileText', { size: 16 }));
  $('header-right-toggle').append(iconNode('panelRight', { size: 16 }));
  $('find-bar').querySelector('.find-icon').append(iconNode('search', { size: 14 }));
  $('find-prev').append(iconNode('chevronUp', { size: 14 }));
  $('find-next').append(iconNode('chevronDown', { size: 14 }));
  $('find-close').append(iconNode('close', { size: 14 }));
  $('attachment-add').append(iconNode('plus', { size: 16 }));
  // Refreshing model metadata between pointerdown and pointerup must not
  // replace the target and discard a click on either button.
  $('send').append(iconNode('arrowUp', { size: 16, stroke: 1.8 }));
  $('stop').append(el('span', 'stop-glyph'));
  installPasteImages();
  installDropImages();
  $('review-entry').append(iconNode('review', { size: 16 }));
  $('settings-close').append(iconNode('close', { size: 16 }));
  $('scroll-bottom').append(iconNode('arrowDown', { size: 16 }));
  $('conversation-scroll').addEventListener('scroll', updateConversationScrollChrome, { passive: true });
  $('scroll-bottom').addEventListener('click', () => {
    const scroller = $('conversation-scroll');
    scroller.scrollTo({ top: scroller.scrollHeight, behavior: 'smooth' });
  });
  scrollBottomObserver?.observe($('conversation-scroll'));
  scrollBottomObserver?.observe($('conversation'));
  ensureHeaderActions();
  applyTheme();
  applyContentFont();
  api.appInfo?.().then(info => {
    const label = productVersionLabel(info?.version);
    if (!label) return;
    $('brand-version').textContent = label;
    $('brand-version').title = '与终端界面相同的产品版本';
    paintSettingsRuntime();
  }).catch(() => {});
  api.connectionStatus?.().then(applyConnection).catch(() => {});
  if (!sideMode) {
    void refreshProviders();
    void migrateLegacyDrafts();
  }
  if (!sideMode) api.onBrowserState(data => {
    browserData = data;
    for (const tab of Object.values(rightbarTabs)) {
      if (tab.kind !== 'browser' || !tab.browserId) continue;
      const found = data.tabs.find(item => item.id === tab.browserId);
      if (!found) { tab.browserId = null; continue; }
      tab.title = found.url && found.url !== 'about:blank' ? browserChrome(found).title : '浏览器';
    }
    if (rightbarOpen) {
      // Native state can arrive while the address field is focused. Re-render
      // there would destroy the input and the keystrokes in it.
      if (document.activeElement?.closest?.('.browser-address-wrap')) {
        // Keep the field alive, but still publish the native title in the
        // pane strip so the tab does not look stale.
        for (const node of document.querySelectorAll('.pane-tab[data-tab-id]')) {
          const record = rightbarTabs[node.dataset.tabId];
          const title = node.querySelector('.tab-title');
          if (record?.kind === 'browser' && title) title.textContent = record.title;
        }
        scheduleBrowserSurface();
      } else renderRightbar();
    } else scheduleBrowserSurface();
  });
  if (!sideMode) api.onOpenSettings?.(() => openSettings('general'));
  if (!sideMode) api.onQuitInspect?.(() => {
    const active = status => ['running', 'waiting_user'].includes(status);
    // `loading` also covers passive refreshes that follow a completed turn;
    // it is not evidence that a task would be interrupted. Only a submit in
    // flight, an uncertain delivery, queued work, uploads or live tasks are.
    const busy = composerSubmitting || pendingSubmit || uncertain || uploadPending() || queuedMessages.length > 0
      || (current ? active(current.status) : false)
      || tasks.some(task => active(task.status));
    api.quitInspectResult?.(busy);
  });
  window.addEventListener('ui-overlay-change', () => scheduleBrowserSurface());

  $('new-session').addEventListener('click', newSession);
  $('leading-new').addEventListener('click', newSession);
  $('sidebar-toggle').addEventListener('click', toggleSidebar);
  $('leading-toggle').addEventListener('click', toggleSidebar);
  $('nav-automation').addEventListener('click', () => openPage('automation'));
  $('nav-knowledge').addEventListener('click', () => openPage('knowledge'));
  $('session-search').addEventListener('click', openSidebarSearch);
  $('view-options').addEventListener('click', event => openViewOptions(event.currentTarget));
  $('add-workspace').addEventListener('click', () => openDirectoryPicker(folder => {
    if (!workspacePreference(folder.path)?.workspaceId) assignProject(folder.path, settings.sidebarWorkspaces.find(item => item.id === 'default'));
    selectWorkspace(folder);
  }));
  $('account-menu').addEventListener('click', event => openAccountMenu(event.currentTarget));
  $('workspace-picker').addEventListener('click', event => {
    if (current && botNav.isBotSession(current.session.id)) openBotProjectMenu(event.currentTarget);
    else openWorkspaceMenu(event.currentTarget);
  });
  $('model-picker').addEventListener('click', event => openModelMenu(event.currentTarget));
  $('mode-picker').addEventListener('click', event => openCollaborationMenu(event.currentTarget));
  $('permission-picker').addEventListener('click', event => openPermissionMenu(event.currentTarget));
  // The one manual review entry. It only opens the confirmation dialog; the
  // review itself starts on an explicit "开始审查" and is confirmed by the
  // runtime's own event.
  $('review-entry').addEventListener('click', () => openReviewDialog());
  $('attachment-add').addEventListener('click', () => {
    if (document.querySelector('#command-popover')) closeComposerPopovers();
    else openCommandMenu();
  });
  $('send').addEventListener('click', () => submitComposer(false));
  $('stop').addEventListener('click', () => {
    if (agentDrilldown) {
      const sessionId = agentDrilldown.parentSessionId;
      const childId = agentDrilldown.childId;
      if (!childFollowupRunning(sessionId, childId)) return;
      action(() => deliver({ type: 'cancel_child', session_id: sessionId, child_id: childId }), { onError: composerError, clearGlobal: false });
      return;
    }
    action(() => deliver({ type: 'interrupt_current_turn', session_id: current.session.id, start_next: true }));
  });
  $('header-summary-toggle').addEventListener('click', () => toggleSummary());
  $('header-right-toggle').addEventListener('click', () => (rightbarOpen ? closeRightbar() : openRightbar()));
  $('floating-right-toggle').addEventListener('click', () => (rightbarOpen ? closeRightbar() : openRightbar()));
  $('find-input').addEventListener('input', () => { findSelected = 0; updateFind(true); });
  $('find-input').addEventListener('keydown', event => {
    if (event.key === 'Enter') { event.preventDefault(); moveFind(event.shiftKey ? -1 : 1); }
    if (event.key === 'Escape') { event.preventDefault(); closeFind(); }
  });
  $('find-prev').addEventListener('click', () => moveFind(-1));
  $('find-next').addEventListener('click', () => moveFind(1));
  $('find-close').addEventListener('click', closeFind);
  $('btw-close').addEventListener('click', () => { if (current) current = { ...current, btw: null }; renderBtw(); });
  $('btw-stop').addEventListener('click', () => action(async () => {
    if (!current?.session?.id) return;
    await deliver({ type: 'cancel_btw', session_id: current.session.id });
  }, { onError: composerError, clearGlobal: false }));
  $('settings-close').addEventListener('click', closeSettings);
  $('settings-dialog').addEventListener('cancel', event => { event.preventDefault(); closeSettings(); });
  $('settings-dialog').addEventListener('keydown', event => { trapTab($('settings-dialog'), event); if (event.key === 'Escape') event.stopPropagation(); });
  $('settings-open-config').addEventListener('click', () => action(async () => {
    await api.openConfig();
    toast('已打开配置文件', { tone: 'success', holdMs: 1800 });
  }));
  $('message').addEventListener('compositionstart', () => {
    composingCommand = true;
    closeComposerPopovers();
    paintComposerCommand();
  });
  $('message').addEventListener('scroll', () => {
    const layer = $('composer-highlight');
    const input = $('message');
    if (!layer) return;
    layer.scrollTop = input.scrollTop;
    layer.scrollLeft = input.scrollLeft;
  });
  $('message').addEventListener('compositionend', () => {
    composingCommand = false;
    syncComposerDraft();
    openSlashMenu();
  });
  $('message').addEventListener('input', event => {
    if (composingCommand || event.isComposing) return;
    if (botNav.active() && $('message').value === '@') {
      syncComposerDraft();
      botNav.pickRecipient(true);
      return;
    }
    syncComposerDraft();
    openSlashMenu();
  });
  $('message').addEventListener('keydown', event => {
    if (event.defaultPrevented || composingCommand || event.isComposing || event.keyCode === 229) return;
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      submitComposer(event.metaKey || event.ctrlKey);
    }
  });
  $('message').addEventListener('contextmenu', event => {
    event.preventDefault();
    const input = $('message');
    const selection = { start: input.selectionStart ?? 0, end: input.selectionEnd ?? 0 };
    const items = composerEditMenu(input).map(item => item.divider ? item : {
      ...item,
      onSelect: () => applyComposerEdit(item.command, selection),
    });
    openMenu({ anchor: input, items, width: 168, point: { x: event.clientX, y: event.clientY } });
  });
  $('composer-card').addEventListener('click', event => {
    if (!event.target.closest('button') && !event.target.closest('input')) $('message').focus();
  });
  document.addEventListener('pointerdown', event => {
    if (!event.target.closest('#command-popover,#message,#attachment-add')) closeComposerPopovers();
    if (!event.target.closest('.menu')) closeMenu();
    if (innerWidth < 1024 && document.body.classList.contains('sidebar-open')
      && !event.target.closest('#sidebar,#leading-seat,#sidebar-toggle,.menu,dialog[open]')) {
      document.body.classList.remove('sidebar-open');
      layout();
    }
  });
  document.addEventListener('keydown', event => {
    const approval = current?.approvals?.[0];
    const approvalKey = approval && document.body.classList.contains('composer-takeover')
      && !document.querySelector('dialog[open], .menu')
      && !event.target.closest('button,a,input,textarea,select,[contenteditable="true"]')
      && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing;
    // Dismissing a definition-trust prompt is a refusal, exactly as in the
    // terminal overlay. It is never an approval, and it must not be confused
    // with stopping a running turn: an explicit `/skill` submission has not
    // started a turn yet.
    const trustRequest = current?.definitionTrust?.[0];
    const trustDismissKey = trustRequest && document.body.classList.contains('composer-takeover')
      && !document.querySelector('dialog[open], .menu')
      // A focused Send button is not a text field: dismissing the prompt must
      // still work after the click that raised it.
      && !event.target.closest('input,textarea,select,[contenteditable="true"]')
      // A running turn keeps its established double-Escape stop. This path is
      // for the pre-turn waiter an explicit `/skill` submission creates: no
      // turn is running yet, so a single Escape must refuse the request
      // instead of silently doing nothing.
      && !['running', 'waiting_user'].includes(current?.status)
      && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing;
    if (trustDismissKey && event.key === 'Escape') {
      event.preventDefault();
      event.stopImmediatePropagation();
      action(async () => {
        await deliver({ type: 'definition_trust_decision', request_id: trustRequest.id, decision: 'deny', session_id: current.session.id });
        await refreshMetadata();
        requestSkills({ force: true });
      });
      return;
    }
    if (approvalKey && event.key === 'Enter') {
      event.preventDefault(); event.stopImmediatePropagation();
      action(async () => {
        await deliver({ type: 'approval_decision', request_id: approval.id, decision: 'approve_once', session_id: current.session.id });
        await refreshMetadata();
      });
      return;
    }
    if (approvalKey && event.key === 'Escape') {
      event.preventDefault(); event.stopImmediatePropagation();
      action(async () => {
        await deliver({ type: 'approval_decision', request_id: approval.id, decision: 'deny', session_id: current.session.id });
        await refreshMetadata();
      });
      return;
    }
    if (event.key === 'Escape') {
      if (event.target.closest('dialog[open]')) return;
      closeComposerPopovers();
      if (trajectorySelectedId) { trajectorySelectedId = null; renderTrajectory(); }
      if (!$('find-bar').hidden) closeFind();
      if (document.body.classList.contains('sidebar-open')) { document.body.classList.remove('sidebar-open'); layout(); }
    }
    if ((event.metaKey || event.ctrlKey) && event.altKey && event.key.toLowerCase() === 'o' && current?.session.repository) {
      event.preventDefault();
      const apps = openInAppState.apps ?? [];
      const preferred = apps.find(app => app.id === openInAppState.preferred) ?? apps[0];
      if (preferred) openInApp(current.session.repository, preferred.id, { remember: true });
      else toast('本地打开应用尚未就绪', { tone: 'info', holdMs: 2400 });
    }
    if (event.ctrlKey && event.code === 'Backquote') {
      event.preventDefault();
      ensureRightbarSession();
      const existing = Object.values(rightbarTabs).find(tab => tab.kind === 'terminal');
      if (existing) {
        const pane = rightbarPanes.find(item => item.tabs.includes(existing.id));
        if (pane) { pane.activeId = existing.id; rightbarActivePane = pane.id; }
        openRightbar();
      } else openRightbarTab('terminal');
      return;
    }
    if ((event.metaKey || event.ctrlKey) && !event.shiftKey && event.key.toLowerCase() === 'n') { event.preventDefault(); newSession(); }
    if ((event.metaKey || event.ctrlKey) && event.key === '/') { event.preventDefault(); showShortcuts(); }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'w') {
      event.preventDefault();
      if (rightbarOpen) {
        const pane = activePane();
        if (pane.activeId) closeTab(pane, pane.activeId); else closeRightbar();
      } else window.close();
    }
    if ((event.metaKey || event.ctrlKey) && event.key === ',') { event.preventDefault(); openSettings('general'); }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'f' && current) { event.preventDefault(); openFind(); }
    if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'p' && current) { event.preventDefault(); openRightbarTab('files'); }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 't' && !event.altKey) { event.preventDefault(); openRightbarTab('browser'); }
    if ((event.metaKey || event.ctrlKey) && event.altKey && event.key.toLowerCase() === 'b') { event.preventDefault(); rightbarOpen ? closeRightbar() : openRightbar(); }
    if ((event.metaKey || event.ctrlKey) && event.altKey && event.key.toLowerCase() === 's') { event.preventDefault(); toggleSummary(); }
    if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === 'b') { event.preventDefault(); toggleSidebar(); }
    if (event.key === 'Escape' && summaryMode === 'float' && !document.querySelector('dialog[open], .menu')) {
      event.preventDefault();
      closeTemporarySummary();
      $('header-summary-toggle')?.focus({ preventScroll: true });
      return;
    }
    if (event.key === 'Escape' && document.body.classList.contains('rightbar-expanded')) { event.preventDefault(); toggleRightbarFullscreen(); }
    if (event.key === 'Escape' && current && ['running', 'waiting_user'].includes(current.status)
      && !document.querySelector('dialog[open], .menu')) {
      const now = Date.now();
      if (now - lastEscapeAt < 450) { lastEscapeAt = 0; $('stop').click(); }
      else lastEscapeAt = now;
    }
    if (event.key === 'Tab' && document.body.classList.contains('rightbar-overlay') && rightbarOpen) trapTab($('rightbar'), event);
  });
  document.addEventListener('pointerdown', event => {
    if (summaryMode !== 'float') return;
    if (event.target.closest?.('#summary-panel, .conversation-header')) return;
    if (document.querySelector('dialog[open], .menu')) return;
    closeTemporarySummary();
  }, true);
  document.addEventListener('dragover', event => {
    if (event.dataTransfer?.types.includes('text/plain') && !event.target.closest?.('#rightbar,#float-layer')) event.preventDefault();
  });
  document.addEventListener('drop', event => {
    if (event.target.closest?.('#rightbar,#float-layer')) return;
    const tabId = event.dataTransfer?.getData('text/plain');
    if (!tabId || !rightbarTabs[tabId]) return;
    const pane = rightbarPanes.find(item => item.tabs.includes(tabId));
    if (!pane) return;
    event.preventDefault();
    floatTab(pane, tabId);
  });
  window.addEventListener('resize', () => {
    if ($('context-overview')) {
      closePopover();
      $('context-occupancy')?.focus({ preventScroll: true });
    }
    layout();
    renderRightbar();
  });
  setupRightResize();
  $('settings-dialog').addEventListener('click', event => { if (event.target === $('settings-dialog')) closeSettings(); });
}

function toggleSidebar() {
  if (sideMode) return;
  if (innerWidth < 1024) document.body.classList.toggle('sidebar-open');
  else {
    wideSidebarCollapsed = !wideSidebarCollapsed;
    try { localStorage.setItem('codeleveler.sidebar.collapsed', String(wideSidebarCollapsed)); } catch { /* optional */ }
  }
  if (document.body.classList.contains('sidebar-open')) rightbarOpen && closeRightbar();
  layout();
  if ($('sidebar').inert && $('sidebar').contains(document.activeElement)) $('leading-toggle').focus();
}

function applyComposerEdit(command, selection) {
  const input = $('message');
  input.focus();
  // Undo and redo restore their own caret. The other commands act on the
  // selection captured when the menu opened, before focus moved to the item.
  if (command !== 'undo' && command !== 'redo') {
    const length = input.value.length;
    const start = Math.max(0, Math.min(selection.start, length));
    const end = Math.max(start, Math.min(selection.end, length));
    input.setSelectionRange(start, end);
  }
  document.execCommand(command);
  syncComposerDraft();
}

function receiveMindspaceQuestion(request) {
  if (sideMode) return false;
  const input = $('message');
  if (openingTask || loading || composerSubmitting || pendingSubmit || composingCommand
      || uncertain || document.querySelector('dialog[open]')) {
    toast('主窗口正在处理操作，草稿未改变。请完成操作后再试。', { tone: 'warning' });
    return false;
  }
  let next;
  const previous = input.value || drafts.get(draftKey()) || '';
  try {
    next = composeQuestion(previous, request);
  } catch (error) {
    toast(error.message, { tone: 'warning' });
    return false;
  }
  if (entryPage) closePage();
  if (activeView !== 'chat') {
    activeView = 'chat';
    render();
  }
  closeComposerPopovers();
  closeNarrowSidebar();
  if (rightbarOpen && (rightbarExpanded || document.body.classList.contains('rightbar-overlay'))) closeRightbar();
  input.value = next;
  syncComposerDraft();
  input.focus();
  const caret = next.indexOf('\n', previous ? previous.length + 2 : 0);
  input.setSelectionRange(caret, caret);
  if (!previous) input.scrollTop = 0;
  toast((previous ? '已保留原草稿，追加' : '已填入') + (request.truncated ? '笔记节选' : '笔记引用') + '，尚未发送。', { tone: 'info' });
  return true;
}

function syncComposerDraft() {
  if (sideMode && !sideReady) return;
  composerError('');
  resizeComposer();
  controls();
  const value = $('message').value;
  if (agentDrilldown) {
    agentDrilldownDrafts.set(
      drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId),
      value,
    );
    return;
  }
  drafts.set(draftKey(), value);
  saveDrafts();
  queueDraftScan(draftKey(), value);
}

function resizeComposer() {
  const input = $('message');
  input.style.height = 'auto';
  const min = document.body.classList.contains('home') ? 52 : 36;
  input.style.height = `${Math.min(336, Math.max(min, input.scrollHeight))}px`;
  paintComposerCommand();
}

function paintComposerCommand() {
  const input = $('message');
  const layer = $('composer-highlight');
  if (!input || !layer) return;
  const span = composerCommandSpan(input.value, commandCatalog());
  const painted = !!span && !composingCommand;
  input.classList.toggle('command-painted', painted);
  layer.replaceChildren();
  if (!painted) return;
  if (span.before) layer.append(span.before);
  layer.append(el('span', 'slash-token', span.token));
  if (span.after) layer.append(span.after);
  layer.scrollTop = input.scrollTop;
  layer.scrollLeft = input.scrollLeft;
}

async function submitComposer(complement = false) {
  if (composerSubmitting) return;
  if (sideMode && !sideReady) return;
  if (current?.clarifications?.length) return;
  const content = $('message').value.trim();
  if (agentDrilldown) {
    const child = drilldownChild();
    if (!agentDrilldown.historyLoaded) { composerError('正在读取子 Agent 历史，请稍候'); return; }
    if (agentDrilldown.historyReadOnly) { composerError('此子 Agent 只读：没有独立会话历史'); return; }
    if (!child) { composerError('该子 Agent 已不可用'); return; }
    if (!content) return;
    if (content.startsWith('!')) { composerError('子 Agent 续聊不支持 ! 命令；命令不会发送给模型'); return; }
    const sessionId = agentDrilldown.parentSessionId;
    const childId = agentDrilldown.childId;
    if (current?.session.id !== sessionId) return;
    if (childFollowupRunning(sessionId, childId)) { composerError('子 Agent 续聊正在进行中，请等待结束或先停止'); return; }
    if (!connectionUsable(connectionState)) { composerError('Runtime 连接不可用，消息未发送；请重试连接'); return; }
    composerError('');
    composerSubmitting = true;
    controls();
    noteChildPendingSubmission(sessionId, childId, content);
    try {
      await deliver({
        type: 'submit_child_message',
        session_id: sessionId,
        child_id: childId,
        content,
      });
      // The command receipt is not acceptance: the draft stays until the
      // matching ChildInputAccepted event names this session and child.
    } catch (error) {
      dropChildPendingSubmission(sessionId, childId, content);
      composerError(error.message);
    } finally {
      composerSubmitting = false;
      controls();
    }
    return;
  }
  // `!command` is direct user execution, never a model message. It is routed
  // before slash intent, so a command that happens to look like `/x` stays a
  // shell command.
  if (content.startsWith('!')) {
    const command = parseUserShellInput(content);
    if (!command) { composerError('在 ! 后输入要执行的命令'); return; }
    await submitUserShellCommand(content, command);
    return;
  }
  const intent = slashIntent(content, commandCatalog());
  if (intent.kind === 'action') { executeCommand(intent.id, intent.argument ?? ''); return; }
  if (intent.kind === 'goal') { executeCommand('goal', intent.content); return; }
  if (intent.kind === 'blocked') { composerError(intent.reason); return; }
  if (botNav.needsRecipient()) { botNav.pickRecipient(); return; }
  const refs = attachments().filter(item => item.status === 'ready').map(item => item.attachment);
  if (!connectionUsable(connectionState)) { composerError('Runtime 连接不可用，消息未发送；请重试连接'); return; }
  if ((!content && !refs.length) || loading || uncertain || uploadPending()) return;
  const unsupported = attachmentSubmissionError(refs);
  if (unsupported) { composerError(unsupported); return; }
  composerError('');
  const sourceDraft = draftKey();
  const sourceWorkspace = selection?.id;
  const sameDraftOwner = () => draftKey() === sourceDraft && selection?.id === sourceWorkspace;
  // Reserve the send before credentials or provider settings cross IPC.
  composerSubmitting = true;
  controls();
  try {
    if (!current) await ensureProviderState();
    if (!current && providerConfigurationBlocksStart()) { composerError(providerSetupMessage()); return; }
    if (!sameDraftOwner() || botNav.needsRecipient()) return;
    // Review before anything leaves the client. A scan that has not finished
    // is awaited for the exact text taken from the composer.
    const secretScan = content ? await scanForSubmit(content) : null;
    if (!sameDraftOwner() || botNav.needsRecipient()) return;
    if (secretScan?.findings?.length) {
      const running = ['running', 'waiting_user'].includes(current?.status);
      const steer = running && !!content && (complement ? settings.busySend !== 'steer' : settings.busySend === 'steer');
      if (running && !steer) { composerError('回合仍在运行：排队发送不支持凭据接管；请选择插话发送或等待回合结束'); return; }
      openSecretReview({ original: content, refs, scan: secretScan, complement });
      return;
    }
    await action(async () => {
      if (!current) await createTask();
      const sessionId = current.session.id;
      const running = ['running', 'waiting_user'].includes(current.status);
      const steer = running && !!content && (complement ? settings.busySend !== 'steer' : settings.busySend === 'steer');
      if (running && !steer) {
        queuedMessages.push({ id: crypto.randomUUID(), sessionId, content, attachments: refs });
        const sent = new Set(refs.map(ref => ref.id));
        attachmentDrafts.set(draftKey(), attachments().filter(item => !sent.has(item.attachment?.id)));
        renderAttachments();
        if ($('message').value.trim() === content) { $('message').value = ''; clearDraft(); resizeComposer(); }
        renderComposerDocks();
        return;
      }
      if (steer) {
        await deliver({ type: 'steer_current_turn', session_id: sessionId, content, attachments: refs });
        // A steer is queued for the running turn's next model call; no message
        // event acknowledges it immediately.
        toast('已插话：将在当前回合的下一次模型调用中送达', { tone: 'info', holdMs: 2800 });
        // The pictures traveled with the steer, so they leave the draft with
        // the text that carried them.
        const sent = new Set(refs.map(ref => ref.id));
        attachmentDrafts.set(draftKey(), attachments().filter(item => !sent.has(item.attachment?.id)));
        renderAttachments();
        if (current?.session.id === sessionId && $('message').value.trim() === content) {
          $('message').value = '';
          clearDraft();
          resizeComposer();
        }
      } else {
        await deliver({ type: 'submit_message', session_id: sessionId, content, attachments: refs });
        if (current?.session.id === sessionId) pendingSubmit = true;
      }
      if (current?.session.id === sessionId) void refreshMetadata().catch(error => showError(error.message));
    }, { onError: composerError, clearGlobal: false });
  } catch (error) {
    composerError(error.message);
  } finally {
    composerSubmitting = false;
    controls();
  }
}

function setupRightResize() {
  const handle = $('right-resize');
  handle.addEventListener('pointerdown', event => {
    event.preventDefault();
    handle.setPointerCapture(event.pointerId);
    document.body.classList.add('resizing-right');
    const startX = event.clientX;
    const startWidth = $('rightbar').getBoundingClientRect().width;
    const move = moveEvent => {
      rightbarWidth = Math.max(300, Math.min(Math.round(innerWidth * 0.7), startWidth + (startX - moveEvent.clientX)));
      layout();
      renderRightbar();
    };
    const up = () => {
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', up);
      handle.removeEventListener('pointercancel', up);
      document.body.classList.remove('resizing-right');
      persistRightbar();
      renderRightbar();
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', up, { once: true });
    handle.addEventListener('pointercancel', up, { once: true });
  });
  handle.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
    event.preventDefault();
    const base = rightbarWidth ?? $('rightbar').getBoundingClientRect().width;
    rightbarWidth = Math.max(300, Math.min(Math.round(innerWidth * 0.7), base + (event.key === 'ArrowLeft' ? 20 : -20)));
    persistRightbar();
    layout();
    renderRightbar();
  });
}

try {
  wideSidebarCollapsed = localStorage.getItem('codeleveler.sidebar.collapsed') === 'true';
} catch { /* optional */ }
window.addEventListener('pagehide', () => sideChats?.dispose());

async function startSideChat() {
  try {
    controls();
    const boot = await api.sideBootstrap();
    const session = boot?.session;
    const source_id = boot?.source_id;
    if (!session?.id || !source_id) throw new Error('旁问会话不可用');
    draftsKey = sideDraftsKey(source_id, session.id);
    loadDrafts();
    if (legacyDrafts.size) void migrateLegacyDrafts();
    await openTask({ id: session.id, source_id, primary_workspace: session.repository }, { restoring: true });
    if (current?.session?.id !== session.id || currentSource !== source_id) throw new Error('旁问会话未绑定到当前会话');
    sideReady = true;
    controls();
    saveDrafts();
  } catch (error) {
    sideReady = false;
    controls();
    showError(error?.message ?? '旁问会话启动失败');
  }
}

boot();
if (sideMode) {
  startSideChat();
} else {
  loadRightbar('new-session');
  render();
  refreshTasks().then(async () => {
    render();
    if (current) return;
    try {
      const remembered = await api.lastSession?.();
      const matches = remembered ? tasks.filter(item => item.id === remembered) : [];
      if (matches.length === 1 && !current && !openingTask) await openTask(matches[0], { restoring: true });
    } catch { /* remembered session may no longer exist */ }
  }).catch(error => showError(error.message)).finally(() => {
    // Accept quotations after the restored conversation has populated its draft.
    api.onMindspaceQuestion?.(receiveMindspaceQuestion).catch(() => showError('知识空间提问入口暂不可用。'));
  });
}
