// @generated-by docs/dev/desktop-s1-s4/split.mjs
// This entry keeps imports, dependency assembly, and startup only; feature
// sections live in the renderer-*.mjs modules imported below.
import { createPreferencesModule } from './renderer-preferences.mjs';
import { createAppStateModule } from './renderer-app-state.mjs';
import { createSidebarModule } from './renderer-sidebar.mjs';
import { createHeaderModule } from './renderer-header.mjs';
import { createOpenInAppModule } from './renderer-open-in-app.mjs';
import { createComposerDocksModule } from './renderer-composer-docks.mjs';
import { createGoalsModule } from './renderer-goals.mjs';
import { createConversationModule } from './renderer-conversation.mjs';
import { createMemoryModule } from './renderer-memory.mjs';
import { createTrajectoryModule } from './renderer-trajectory.mjs';
import { createInteractionsModule } from './renderer-interactions.mjs';
import { createSecretCustodyModule } from './renderer-secret-custody.mjs';
import { createUserShellModule } from './renderer-user-shell.mjs';
import { createComposerModule } from './renderer-composer.mjs';
import { createLifecycleModule } from './renderer-lifecycle.mjs';
import { createAttachmentsModule } from './renderer-attachments.mjs';
import { createMessageLinksModule } from './renderer-message-links.mjs';
import { createFindModule } from './renderer-find.mjs';
import { createReviewModule } from './renderer-review.mjs';
import { createRightbarModule } from './renderer-rightbar.mjs';
import { createToolOutputModule } from './renderer-tool-output.mjs';
import { createLayoutModule } from './renderer-layout.mjs';
import { createSettingsModule } from './renderer-settings.mjs';
import { createProviderSettingsModule } from './renderer-provider-settings.mjs';
import { createSkillsModule } from './renderer-skills.mjs';
import { createEntryPagesModule } from './renderer-entry-pages.mjs';
import { createAutomationModule } from './renderer-automation.mjs';
import { createMcpModule } from './renderer-mcp.mjs';
import { createEventsModule } from './renderer-events.mjs';
import { connectionUsable } from './connection-state.mjs';
import { composeQuestion } from './mindspace/question.mjs';
import { createKnowledgeSpace } from './knowledge.mjs';
import { createBotTasks } from './bot-tasks.mjs';
import { botSidebar, restoreBotProjectResult, sessionInSource } from './bot-sidebar.mjs';
import { createBotsPage } from './bots.mjs';
import { pickModel } from './bot-editor.mjs';
import { createModelCatalog } from './bot-display.mjs';
import { parseUserShellInput } from './user-shell.mjs';
import {
  recentWorkspaces, browserChrome, slashIntent, commandCandidates, composerCommandSpan, composerEditMenu, productVersionLabel,
} from './presentation.mjs';
import { BoundedOwnerMap } from './transcript-window.mjs';
import { attachmentSubmissionError } from './state.mjs';
import { brandLogo } from './icons.mjs';
import { el, iconNode, installTooltips, toast, openMenu, closeMenu, closePopover, trapTab } from './ui.mjs';
import { persistableDrafts } from './secret-review.mjs';
import { createMemoryActionTracker } from './memory-action.mjs';
import { emptyMcpView } from './mcp-settings.mjs';
import { skillSlashState, skillDeliveryNotice } from './skills-settings.mjs';
import { reviewDimensionLabel, reviewCountsText } from './review.mjs';
import { matchShortcut, isStopEscape, shortcutDisplay } from './shortcuts.mjs';
import { planMainForward, createSideParentUi } from './side-parent.mjs';
// Cross-module live bindings. Feature code runs inside its factory closure;
// every shared read/write goes through these explicit accessors.
const coreApi = {
  get startupRecovery() { return startupRecovery; }, set startupRecovery(nextValue) { startupRecovery = nextValue; },
  get sideMode() { return sideMode; },
  get sideReady() { return sideReady; }, set sideReady(nextValue) { sideReady = nextValue; },
  get api() { return api; },
  get $() { return $; },
  get publishMindspaceSession() { return publishMindspaceSession; }, set publishMindspaceSession(nextValue) { publishMindspaceSession = nextValue; },
  get root() { return root; },
  get defaultFonts() { return defaultFonts; },
  get LABELS() { return LABELS; },
  get TAB_ICON() { return TAB_ICON; },
  get PERMISSION_MODES() { return PERMISSION_MODES; },
  get tasks() { return tasks; }, set tasks(nextValue) { tasks = nextValue; },
  get tasksLoading() { return tasksLoading; }, set tasksLoading(nextValue) { tasksLoading = nextValue; },
  get taskIndexRequest() { return taskIndexRequest; }, set taskIndexRequest(nextValue) { taskIndexRequest = nextValue; },
  get openingTask() { return openingTask; }, set openingTask(nextValue) { openingTask = nextValue; },
  get sourceErrors() { return sourceErrors; }, set sourceErrors(nextValue) { sourceErrors = nextValue; },
  get current() { return current; }, set current(nextValue) { current = nextValue; },
  get currentSource() { return currentSource; }, set currentSource(nextValue) { currentSource = nextValue; },
  get currentExecutionKind() { return currentExecutionKind; }, set currentExecutionKind(nextValue) { currentExecutionKind = nextValue; },
  get selection() { return selection; }, set selection(nextValue) { selection = nextValue; },
  get history() { return history; }, set history(nextValue) { history = nextValue; },
  get historyLoaded() { return historyLoaded; }, set historyLoaded(nextValue) { historyLoaded = nextValue; },
  get suspendedSessions() { return suspendedSessions; },
  get suspendRunningState() { return suspendRunningState; }, set suspendRunningState(nextValue) { suspendRunningState = nextValue; },
  get loading() { return loading; }, set loading(nextValue) { loading = nextValue; },
  get busy() { return busy; }, set busy(nextValue) { busy = nextValue; },
  get opening() { return opening; }, set opening(nextValue) { opening = nextValue; },
  get uncertain() { return uncertain; }, set uncertain(nextValue) { uncertain = nextValue; },
  get deliveryConfirming() { return deliveryConfirming; }, set deliveryConfirming(nextValue) { deliveryConfirming = nextValue; },
  get connectionState() { return connectionState; }, set connectionState(nextValue) { connectionState = nextValue; },
  get lastEventSeq() { return lastEventSeq; }, set lastEventSeq(nextValue) { lastEventSeq = nextValue; },
  get stateSyncing() { return stateSyncing; }, set stateSyncing(nextValue) { stateSyncing = nextValue; },
  get snapshotRetryTimer() { return snapshotRetryTimer; }, set snapshotRetryTimer(nextValue) { snapshotRetryTimer = nextValue; },
  get snapshotRetryDelay() { return snapshotRetryDelay; }, set snapshotRetryDelay(nextValue) { snapshotRetryDelay = nextValue; },
  get pendingCreation() { return pendingCreation; }, set pendingCreation(nextValue) { pendingCreation = nextValue; },
  get runStartedAt() { return runStartedAt; }, set runStartedAt(nextValue) { runStartedAt = nextValue; },
  get runClockTimer() { return runClockTimer; }, set runClockTimer(nextValue) { runClockTimer = nextValue; },
  get paintPending() { return paintPending; }, set paintPending(nextValue) { paintPending = nextValue; },
  get attachmentEarly() { return attachmentEarly; }, set attachmentEarly(nextValue) { attachmentEarly = nextValue; },
  get uploadingKey() { return uploadingKey; }, set uploadingKey(nextValue) { uploadingKey = nextValue; },
  get titleEditing() { return titleEditing; }, set titleEditing(nextValue) { titleEditing = nextValue; },
  get titleComposing() { return titleComposing; }, set titleComposing(nextValue) { titleComposing = nextValue; },
  get findMatches() { return findMatches; }, set findMatches(nextValue) { findMatches = nextValue; },
  get findSelected() { return findSelected; }, set findSelected(nextValue) { findSelected = nextValue; },
  get sidebarQuery() { return sidebarQuery; }, set sidebarQuery(nextValue) { sidebarQuery = nextValue; },
  get contentSearch() { return contentSearch; }, set contentSearch(nextValue) { contentSearch = nextValue; },
  get contentSearchSeq() { return contentSearchSeq; }, set contentSearchSeq(nextValue) { contentSearchSeq = nextValue; },
  get contentSearchTimer() { return contentSearchTimer; }, set contentSearchTimer(nextValue) { contentSearchTimer = nextValue; },
  get chosenWorkspaces() { return chosenWorkspaces; },
  get workspaceKey() { return workspaceKey; }, set workspaceKey(nextValue) { workspaceKey = nextValue; },
  get dismissedPlanApprovals() { return dismissedPlanApprovals; },
  get entryPage() { return entryPage; }, set entryPage(nextValue) { entryPage = nextValue; },
  get settingsSection() { return settingsSection; }, set settingsSection(nextValue) { settingsSection = nextValue; },
  get presetPane() { return presetPane; }, set presetPane(nextValue) { presetPane = nextValue; },
  get fontSettingsOpen() { return fontSettingsOpen; }, set fontSettingsOpen(nextValue) { fontSettingsOpen = nextValue; },
  get providerState() { return providerState; }, set providerState(nextValue) { providerState = nextValue; },
  get providerTest() { return providerTest; }, set providerTest(nextValue) { providerTest = nextValue; },
  get expandedProviders() { return expandedProviders; },
  get providerBusy() { return providerBusy; }, set providerBusy(nextValue) { providerBusy = nextValue; },
  get providerSetupSignature() { return providerSetupSignature; }, set providerSetupSignature(nextValue) { providerSetupSignature = nextValue; },
  get searchState() { return searchState; }, set searchState(nextValue) { searchState = nextValue; },
  get searchForm() { return searchForm; }, set searchForm(nextValue) { searchForm = nextValue; },
  get searchSaving() { return searchSaving; }, set searchSaving(nextValue) { searchSaving = nextValue; },
  get searchSaveNote() { return searchSaveNote; }, set searchSaveNote(nextValue) { searchSaveNote = nextValue; },
  get agentOptionsState() { return agentOptionsState; }, set agentOptionsState(nextValue) { agentOptionsState = nextValue; },
  get agentOptionsForm() { return agentOptionsForm; }, set agentOptionsForm(nextValue) { agentOptionsForm = nextValue; },
  get agentOptionsSaving() { return agentOptionsSaving; }, set agentOptionsSaving(nextValue) { agentOptionsSaving = nextValue; },
  get agentOptionsNote() { return agentOptionsNote; }, set agentOptionsNote(nextValue) { agentOptionsNote = nextValue; },
  get thinkingSettingsState() { return thinkingSettingsState; }, set thinkingSettingsState(nextValue) { thinkingSettingsState = nextValue; },
  get thinkingDraft() { return thinkingDraft; }, set thinkingDraft(nextValue) { thinkingDraft = nextValue; },
  get thinkingSaving() { return thinkingSaving; }, set thinkingSaving(nextValue) { thinkingSaving = nextValue; },
  get thinkingNote() { return thinkingNote; }, set thinkingNote(nextValue) { thinkingNote = nextValue; },
  get browserSettingsState() { return browserSettingsState; }, set browserSettingsState(nextValue) { browserSettingsState = nextValue; },
  get botReturn() { return botReturn; }, set botReturn(nextValue) { botReturn = nextValue; },
  get pendingReturnScroll() { return pendingReturnScroll; }, set pendingReturnScroll(nextValue) { pendingReturnScroll = nextValue; },
  get botLocale() { return botLocale; },
  get botText() { return botText; },
  get botTasks() { return botTasks; },
  get appendBotDraft() { return appendBotDraft; }, set appendBotDraft(nextValue) { appendBotDraft = nextValue; },
  get switchBotProject() { return switchBotProject; }, set switchBotProject(nextValue) { switchBotProject = nextValue; },
  get botNav() { return botNav; },
  get botsPage() { return botsPage; },
  get browserDraft() { return browserDraft; }, set browserDraft(nextValue) { browserDraft = nextValue; },
  get browserSaving() { return browserSaving; }, set browserSaving(nextValue) { browserSaving = nextValue; },
  get browserNote() { return browserNote; }, set browserNote(nextValue) { browserNote = nextValue; },
  get browserTestStates() { return browserTestStates; }, set browserTestStates(nextValue) { browserTestStates = nextValue; },
  get browserTestSeq() { return browserTestSeq; }, set browserTestSeq(nextValue) { browserTestSeq = nextValue; },
  get browserCustomBusy() { return browserCustomBusy; }, set browserCustomBusy(nextValue) { browserCustomBusy = nextValue; },
  get browserProfilesState() { return browserProfilesState; }, set browserProfilesState(nextValue) { browserProfilesState = nextValue; },
  get browserProfileBusy() { return browserProfileBusy; }, set browserProfileBusy(nextValue) { browserProfileBusy = nextValue; },
  get browserProfileNote() { return browserProfileNote; }, set browserProfileNote(nextValue) { browserProfileNote = nextValue; },
  get browserProfileEditor() { return browserProfileEditor; }, set browserProfileEditor(nextValue) { browserProfileEditor = nextValue; },
  get browserProfileConfirm() { return browserProfileConfirm; }, set browserProfileConfirm(nextValue) { browserProfileConfirm = nextValue; },
  get browserProfilesFingerprint() { return browserProfilesFingerprint; }, set browserProfilesFingerprint(nextValue) { browserProfilesFingerprint = nextValue; },
  get skillRead() { return skillRead; }, set skillRead(nextValue) { skillRead = nextValue; },
  get homeSkills() { return homeSkills; }, set homeSkills(nextValue) { homeSkills = nextValue; },
  get skillDetail() { return skillDetail; }, set skillDetail(nextValue) { skillDetail = nextValue; },
  get scheduleBoard() { return scheduleBoard; }, set scheduleBoard(nextValue) { scheduleBoard = nextValue; },
  get schedulePending() { return schedulePending; },
  get scheduleMutation() { return scheduleMutation; }, set scheduleMutation(nextValue) { scheduleMutation = nextValue; },
  get scheduleBulkOutstanding() { return scheduleBulkOutstanding; }, set scheduleBulkOutstanding(nextValue) { scheduleBulkOutstanding = nextValue; },
  get scheduleRefreshQueued() { return scheduleRefreshQueued; }, set scheduleRefreshQueued(nextValue) { scheduleRefreshQueued = nextValue; },
  get schedulePollTimer() { return schedulePollTimer; }, set schedulePollTimer(nextValue) { schedulePollTimer = nextValue; },
  get mcpBoard() { return mcpBoard; }, set mcpBoard(nextValue) { mcpBoard = nextValue; },
  get mcpPending() { return mcpPending; },
  get mcpMutation() { return mcpMutation; }, set mcpMutation(nextValue) { mcpMutation = nextValue; },
  get mcpPollTimer() { return mcpPollTimer; }, set mcpPollTimer(nextValue) { mcpPollTimer = nextValue; },
  get mcpRowsSignature() { return mcpRowsSignature; }, set mcpRowsSignature(nextValue) { mcpRowsSignature = nextValue; },
  get emptyMemoryView() { return emptyMemoryView; }, set emptyMemoryView(nextValue) { emptyMemoryView = nextValue; },
  get memoryView() { return memoryView; }, set memoryView(nextValue) { memoryView = nextValue; },
  get memoryActions() { return memoryActions; },
  get memoryActionTimer() { return memoryActionTimer; }, set memoryActionTimer(nextValue) { memoryActionTimer = nextValue; },
  get wideSidebarCollapsed() { return wideSidebarCollapsed; }, set wideSidebarCollapsed(nextValue) { wideSidebarCollapsed = nextValue; },
  get activeView() { return activeView; }, set activeView(nextValue) { activeView = nextValue; },
  get knowledge() { return knowledge; },
  get liveTrajectory() { return liveTrajectory; }, set liveTrajectory(nextValue) { liveTrajectory = nextValue; },
  get liveTurnStartAt() { return liveTurnStartAt; }, set liveTurnStartAt(nextValue) { liveTurnStartAt = nextValue; },
  get liveTurnClosed() { return liveTurnClosed; }, set liveTurnClosed(nextValue) { liveTurnClosed = nextValue; },
  get trajectoryQuery() { return trajectoryQuery; }, set trajectoryQuery(nextValue) { trajectoryQuery = nextValue; },
  get trajectoryActualDuration() { return trajectoryActualDuration; }, set trajectoryActualDuration(nextValue) { trajectoryActualDuration = nextValue; },
  get trajectoryCollapseTurns() { return trajectoryCollapseTurns; }, set trajectoryCollapseTurns(nextValue) { trajectoryCollapseTurns = nextValue; },
  get trajectoryCollapseCalls() { return trajectoryCollapseCalls; }, set trajectoryCollapseCalls(nextValue) { trajectoryCollapseCalls = nextValue; },
  get trajectorySelectedId() { return trajectorySelectedId; }, set trajectorySelectedId(nextValue) { trajectorySelectedId = nextValue; },
  get trajectoryDetailTab() { return trajectoryDetailTab; }, set trajectoryDetailTab(nextValue) { trajectoryDetailTab = nextValue; },
  get trajectoryDetailWidth() { return trajectoryDetailWidth; }, set trajectoryDetailWidth(nextValue) { trajectoryDetailWidth = nextValue; },
  get trajectoryPinned() { return trajectoryPinned; }, set trajectoryPinned(nextValue) { trajectoryPinned = nextValue; },
  get trajectoryNodeLimit() { return trajectoryNodeLimit; }, set trajectoryNodeLimit(nextValue) { trajectoryNodeLimit = nextValue; },
  get trajectoryRange() { return trajectoryRange; }, set trajectoryRange(nextValue) { trajectoryRange = nextValue; },
  get trajectoryRangeDrag() { return trajectoryRangeDrag; }, set trajectoryRangeDrag(nextValue) { trajectoryRangeDrag = nextValue; },
  get trajectoryPanDrag() { return trajectoryPanDrag; }, set trajectoryPanDrag(nextValue) { trajectoryPanDrag = nextValue; },
  get trajectoryPanMoved() { return trajectoryPanMoved; }, set trajectoryPanMoved(nextValue) { trajectoryPanMoved = nextValue; },
  get trajectoryViewport() { return trajectoryViewport; }, set trajectoryViewport(nextValue) { trajectoryViewport = nextValue; },
  get openInAppState() { return openInAppState; }, set openInAppState(nextValue) { openInAppState = nextValue; },
  get drafts() { return drafts; },
  get cleanDrafts() { return cleanDrafts; },
  get legacyDrafts() { return legacyDrafts; },
  get draftScan() { return draftScan; }, set draftScan(nextValue) { draftScan = nextValue; },
  get draftScanSeq() { return draftScanSeq; }, set draftScanSeq(nextValue) { draftScanSeq = nextValue; },
  get pendingSecretPaste() { return pendingSecretPaste; },
  get requestedRevokes() { return requestedRevokes; },
  get saveDrafts() { return saveDrafts; }, set saveDrafts(nextValue) { saveDrafts = nextValue; },
  get queueDraftScan() { return queueDraftScan; }, set queueDraftScan(nextValue) { queueDraftScan = nextValue; },
  get migrateLegacyDrafts() { return migrateLegacyDrafts; }, set migrateLegacyDrafts(nextValue) { migrateLegacyDrafts = nextValue; },
  get clearDraft() { return clearDraft; }, set clearDraft(nextValue) { clearDraft = nextValue; },
  get queuedMessages() { return queuedMessages; }, set queuedMessages(nextValue) { queuedMessages = nextValue; },
  get pendingModel() { return pendingModel; }, set pendingModel(nextValue) { pendingModel = nextValue; },
  get awaitingSwitch() { return awaitingSwitch; }, set awaitingSwitch(nextValue) { awaitingSwitch = nextValue; },
  get pendingCollaboration() { return pendingCollaboration; }, set pendingCollaboration(nextValue) { pendingCollaboration = nextValue; },
  get collaborationSwitch() { return collaborationSwitch; }, set collaborationSwitch(nextValue) { collaborationSwitch = nextValue; },
  get goalStatusProbes() { return goalStatusProbes; },
  get goalStops() { return goalStops; },
  get displayedGoalTerminal() { return displayedGoalTerminal; }, set displayedGoalTerminal(nextValue) { displayedGoalTerminal = nextValue; },
  get GOAL_STATUS_PROBE_LIMIT() { return GOAL_STATUS_PROBE_LIMIT; },
  get pendingSubmit() { return pendingSubmit; }, set pendingSubmit(nextValue) { pendingSubmit = nextValue; },
  get composerSubmitting() { return composerSubmitting; }, set composerSubmitting(nextValue) { composerSubmitting = nextValue; },
  get modelRetry() { return modelRetry; }, set modelRetry(nextValue) { modelRetry = nextValue; },
  get attachmentDrafts() { return attachmentDrafts; },
  get clarificationAttachments() { return clarificationAttachments; },
  get clarificationDrafts() { return clarificationDrafts; },
  get clarificationCollapsed() { return clarificationCollapsed; },
  get clarificationItems() { return clarificationItems; }, set clarificationItems(nextValue) { clarificationItems = nextValue; },
  get addClarificationImage() { return addClarificationImage; }, set addClarificationImage(nextValue) { addClarificationImage = nextValue; },
  get removeClarificationImage() { return removeClarificationImage; }, set removeClarificationImage(nextValue) { removeClarificationImage = nextValue; },
  get renderedSources() { return renderedSources; },
  get openExecution() { return openExecution; }, set openExecution(nextValue) { openExecution = nextValue; },
  get openTools() { return openTools; }, set openTools(nextValue) { openTools = nextValue; },
  get openRecaps() { return openRecaps; }, set openRecaps(nextValue) { openRecaps = nextValue; },
  get openDetails() { return openDetails; }, set openDetails(nextValue) { openDetails = nextValue; },
  get executionState() { return executionState; },
  get rememberDisclosure() { return rememberDisclosure; }, set rememberDisclosure(nextValue) { rememberDisclosure = nextValue; },
  get codeWrapOptions() { return codeWrapOptions; }, set codeWrapOptions(nextValue) { codeWrapOptions = nextValue; },
  get activateDisclosureOwner() { return activateDisclosureOwner; }, set activateDisclosureOwner(nextValue) { activateDisclosureOwner = nextValue; },
  get syncComposerDraft() { return syncComposerDraft; }, set syncComposerDraft(nextValue) { syncComposerDraft = nextValue; },
  get resizeComposer() { return resizeComposer; }, set resizeComposer(nextValue) { resizeComposer = nextValue; },
  get paintComposerCommand() { return paintComposerCommand; }, set paintComposerCommand(nextValue) { paintComposerCommand = nextValue; },
};
const moduleOwners = {};
const moduleDeps = names => {
  const deps = {};
  for (const name of names) {
    Object.defineProperty(deps, name, {
      enumerable: true,
      get: () => moduleOwners[name][name],
      set: nextValue => { moduleOwners[name][name] = nextValue; },
    });
  }
  return deps;
};
for (const name of [
  'startupRecovery', 'sideMode', 'sideReady', 'api', '$', 'publishMindspaceSession', 'root', 'defaultFonts', 'LABELS', 'TAB_ICON',
  'PERMISSION_MODES', 'tasks', 'tasksLoading', 'taskIndexRequest', 'openingTask', 'sourceErrors', 'current', 'currentSource', 'currentExecutionKind',
  'selection', 'history', 'historyLoaded', 'suspendedSessions', 'suspendRunningState', 'loading', 'busy', 'opening', 'uncertain',
  'deliveryConfirming', 'connectionState', 'lastEventSeq', 'stateSyncing', 'snapshotRetryTimer', 'snapshotRetryDelay', 'pendingCreation',
  'runStartedAt', 'runClockTimer', 'paintPending', 'attachmentEarly', 'uploadingKey', 'titleEditing', 'titleComposing', 'findMatches',
  'findSelected', 'sidebarQuery', 'contentSearch', 'contentSearchSeq', 'contentSearchTimer', 'chosenWorkspaces', 'workspaceKey',
  'dismissedPlanApprovals', 'entryPage', 'settingsSection', 'presetPane', 'fontSettingsOpen', 'providerState', 'providerTest', 'expandedProviders',
  'providerBusy', 'providerSetupSignature', 'searchState', 'searchForm', 'searchSaving', 'searchSaveNote', 'agentOptionsState', 'agentOptionsForm',
  'agentOptionsSaving', 'agentOptionsNote', 'thinkingSettingsState', 'thinkingDraft', 'thinkingSaving', 'thinkingNote', 'browserSettingsState',
  'botReturn', 'pendingReturnScroll', 'botLocale', 'botText', 'botTasks', 'appendBotDraft', 'switchBotProject', 'botNav', 'botsPage', 'browserDraft',
  'browserSaving', 'browserNote', 'browserTestStates', 'browserTestSeq', 'browserCustomBusy', 'browserProfilesState', 'browserProfileBusy',
  'browserProfileNote', 'browserProfileEditor', 'browserProfileConfirm', 'browserProfilesFingerprint', 'skillRead', 'homeSkills', 'skillDetail',
  'scheduleBoard', 'schedulePending', 'scheduleMutation', 'scheduleBulkOutstanding', 'scheduleRefreshQueued', 'schedulePollTimer', 'mcpBoard',
  'mcpPending', 'mcpMutation', 'mcpPollTimer', 'mcpRowsSignature', 'emptyMemoryView', 'memoryView', 'memoryActions', 'memoryActionTimer',
  'wideSidebarCollapsed', 'activeView', 'knowledge', 'liveTrajectory', 'liveTurnStartAt', 'liveTurnClosed', 'trajectoryQuery',
  'trajectoryActualDuration', 'trajectoryCollapseTurns', 'trajectoryCollapseCalls', 'trajectorySelectedId', 'trajectoryDetailTab',
  'trajectoryDetailWidth', 'trajectoryPinned', 'trajectoryNodeLimit', 'trajectoryRange', 'trajectoryRangeDrag', 'trajectoryPanDrag',
  'trajectoryPanMoved', 'trajectoryViewport', 'openInAppState', 'drafts', 'cleanDrafts', 'legacyDrafts', 'draftScan', 'draftScanSeq',
  'pendingSecretPaste', 'requestedRevokes', 'saveDrafts', 'queueDraftScan', 'migrateLegacyDrafts', 'clearDraft', 'queuedMessages', 'pendingModel',
  'awaitingSwitch', 'pendingCollaboration', 'collaborationSwitch', 'goalStatusProbes', 'goalStops', 'displayedGoalTerminal',
  'GOAL_STATUS_PROBE_LIMIT', 'pendingSubmit', 'composerSubmitting', 'modelRetry', 'attachmentDrafts', 'clarificationAttachments',
  'clarificationDrafts', 'clarificationCollapsed', 'clarificationItems', 'addClarificationImage', 'removeClarificationImage', 'renderedSources',
  'openExecution', 'openTools', 'openRecaps', 'openDetails', 'executionState', 'rememberDisclosure', 'codeWrapOptions', 'activateDisclosureOwner',
  'syncComposerDraft', 'resizeComposer', 'paintComposerCommand',
]) moduleOwners[name] = coreApi;
const runtimeApi = {};
let startupRecovery = null;

const sideMode = window.parent !== window && location.search === '?side-chat=1';
let sideReady = !sideMode;
const api = sideMode ? window.parent.bindSideChat(window) : window.desktop;
const $ = id => document.getElementById(id);
const sideParentUi = createSideParentUi({
  sideMode,
  $,
  el,
  draftKey: () => runtimeApi.draftKey(),
  sessionId: () => current?.session?.id ?? null,
  sourceId: () => currentSource ?? null,
  workspaceId: () => selection?.id ?? null,
  composerError: message => runtimeApi.composerError(message),
  controls: () => runtimeApi.controls(),
  setSubmitting: value => { composerSubmitting = value; },
  forwardToParent: body => api.forwardToParent(body),
  clearDraft: () => clearDraft(),
  resizeComposer: () => resizeComposer(),
});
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
const newSessionShortcut = document.querySelector('.new-session-shortcut');
if (newSessionShortcut) newSessionShortcut.replaceChildren(...shortcutDisplay(root.dataset.platform, 'new-session').split(' ').map(key => el('kbd', undefined, key)));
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
function suspendRunningState(state, source) {
  if (!state?.session?.id || state.historyPending) return;
  if (!['running', 'waiting_user'].includes(state.status)) return;
  suspendedSessions.set(runtimeApi.draftKeyFor(source, state.session.id), state);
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
const preferencesModule = createPreferencesModule(moduleDeps(['defaultFonts', 'root']));
for (const name of ['applyContentFont', 'applyTheme', 'foldedGroups', 'rememberOpenApp', 'saveSettings', 'savedOpenApp', 'settings']) moduleOwners[name] = preferencesModule;
const appStateModule = createAppStateModule(moduleDeps([
  '$', 'agentDrilldown', 'api', 'attachmentDrafts', 'botNav', 'botReturn', 'busy', 'childFollowupRunning', 'cleanDrafts', 'composerSubmitting',
  'connectionState', 'current', 'currentSource', 'drafts', 'drilldownChild', 'legacyDrafts', 'loadHistory', 'loading', 'mcpTransportLost',
  'memoryActionTimer', 'memoryActions', 'memoryView', 'migrateLegacyDrafts', 'openingTask', 'paintMemoryDialog', 'paintReviewEntry',
  'paintSettingsRuntime', 'paintSkills', 'queueDraftScan', 'refreshCommandMenu', 'refreshMcp', 'refreshRunTelemetry', 'refreshSnapshot',
  'refreshTasks', 'renderGoalStatus', 'renderHeader', 'renderTaskIndicator', 'requestHomeSkills', 'requestMemoryStatus', 'requestSkills',
  'saveDrafts', 'scheduleConversation', 'settingsRuntimeProbe', 'settingsSection', 'sideMode', 'sideReady', 'skillRead', 'snapshotRetryDelay',
  'snapshotRetryTimer', 'stateSyncing', 'uncertain',
]));
for (const name of [
  'action', 'applyConnection', 'attachments', 'composerError', 'controls', 'draftKey', 'draftKeyFor', 'hasWorkspace', 'isHome',
  'isSnapshotRetryableError', 'resetSyncState', 'scheduleSnapshotRetry', 'sessionDraft', 'sessionFileRoot', 'setStateSyncing', 'showError',
  'stashDraft', 'uploadPending',
]) moduleOwners[name] = appStateModule;
const sidebarModule = createSidebarModule(moduleDeps([
  '$', 'LABELS', 'action', 'activeView', 'api', 'attachmentDrafts', 'beginTitleEdit', 'botNav', 'botText', 'chosenWorkspaces', 'cleanDrafts',
  'closeNarrowSidebar', 'composerError', 'contentSearch', 'contentSearchSeq', 'contentSearchTimer', 'createTaskInWorkspace', 'current',
  'currentSource', 'deliver', 'dismissPage', 'draftKeyFor', 'draftScanSeq', 'drafts', 'foldedGroups', 'history', 'legacyDrafts', 'loading',
  'newSession', 'openDirectoryPicker', 'openFeedbackDialog', 'openSettings', 'openTask', 'queueDraftScan', 'refreshMetadata', 'refreshTasks',
  'render', 'renderComposerMeta', 'resetMcpForSessionChange', 'resetMemoryForSessionChange', 'resetScheduleProjection',
  'resetSkillsForSessionChange', 'resetTranscriptSurface', 'revealSidebarProject', 'revealTranscriptMessage', 'saveDrafts', 'saveSettings',
  'selectWorkspace', 'settings', 'sideMode', 'sidebarQuery', 'tasks', 'tasksLoading', 'uncertain', 'uploadPending', 'workspaceKey',
]));
for (const name of [
  'archiveTask', 'assignProject', 'childIsSettled', 'displayedTaskStatus', 'editWorkspace', 'forkTask', 'openAccountMenu', 'openConversationMenu',
  'openSidebarSearch', 'openViewOptions', 'removeStoredTask', 'renderSidebar', 'selectedTask', 'unarchiveTask', 'updateWorkspacePreference',
  'workspaceDisplayName', 'workspacePreference',
]) moduleOwners[name] = sidebarModule;
const headerModule = createHeaderModule(moduleDeps([
  '$', 'LABELS', 'action', 'activeView', 'agentDrilldown', 'api', 'botLocale', 'botNav', 'botReturn', 'botTasks', 'botText', 'childIsSettled',
  'closeAgentDrilldown', 'closeRightbar', 'connectionState', 'controls', 'current', 'currentExecutionKind', 'currentSource', 'deliver',
  'displayedGoalTerminal', 'displayedTaskStatus', 'drilldownChild', 'goalStops', 'hasWorkspace', 'installConversationPlan', 'isHome', 'loading',
  'openAgentDrilldown', 'openBotSession', 'openConversationMenu', 'openPage', 'openRightbar', 'openSideQuestionTab', 'openTask', 'openTerminalEntry', 'openingTask',
  'paintSettingsRuntime', 'pendingReturnScroll', 'persistRightbar', 'publishMindspaceSession', 'refreshMetadata', 'refreshTasks',
  'releaseSideChatOnOwnerChange', 'renderConversation', 'renderOpenInAppControls', 'renderSummary', 'renderTrajectory', 'rightbarOpen',
  'rightbarTabs', 'selectedTask', 'sideMode', 'stateSyncing', 'summaryMode', 'titleComposing', 'titleEditing', 'uncertain', 'updateSummaryButtons',
  'workspaceDisplayName',
]));
for (const name of [
  'backgroundTasksView', 'beginTitleEdit', 'clearedJobsFor', 'currentGoalStatus', 'disarmJob', 'ensureHeaderActions', 'jobsArmed',
  'modelRejectionLabel', 'openFeedbackDialog', 'pendingJobStops', 'refreshBackgroundTab', 'renderGoalStatus', 'renderHeader', 'renderTaskIndicator',
  'showHelpDialog', 'updateBackgroundClock', 'updateBackgroundOutput',
]) moduleOwners[name] = headerModule;
const openInAppModule = createOpenInAppModule(moduleDeps([
  '$', 'action', 'agentDrilldown', 'api', 'current', 'openInAppState', 'rememberOpenApp', 'renderConversation', 'renderRightbar', 'rightbarOpen',
  'savedOpenApp', 'sessionFileRoot',
]));
for (const name of ['openInApp', 'renderFileDirectoryControl', 'renderOpenInAppControls', 'renderOpenInAppInto']) moduleOwners[name] = openInAppModule;
const composerDocksModule = createComposerDocksModule(moduleDeps([
  '$', 'activityPill', 'api', 'botNav', 'collaborationIcon', 'collaborationSwitch', 'current', 'currentExecutionKind', 'deliver', 'isHome',
  'loading', 'modelRejectionLabel', 'openTokenStats', 'openingTask', 'paintTokenStats', 'pendingCollaboration', 'pendingModel', 'providerState',
  'queuedMessages', 'selection', 'settings', 'sideMode', 'tokenStatsRows', 'usagePill', 'workspaceDisplayName',
]));
for (const name of [
  'clearContextRead', 'contextEffectiveUsed', 'contextPercentLabel', 'contextUnavailableMessage', 'contextUtilizationPercent', 'flushQueuedMessage',
  'positionContextOverview', 'refreshContextUsage', 'refreshSessionUsage', 'renderComposerDocks', 'renderComposerMeta', 'renderContextMeter',
  'sessionUsageQuery',
]) moduleOwners[name] = composerDocksModule;
const goalsModule = createGoalsModule(moduleDeps([
  '$', 'api', 'botNav', 'controls', 'current', 'layout', 'openingTask', 'paintComposerCommand', 'refreshSessionUsage', 'renderBtw',
  'renderComposerDocks', 'renderComposerMeta', 'renderContextMeter', 'renderConversation', 'renderHeader', 'renderInteractions',
  'renderProviderSetup', 'renderRightbar', 'renderSidebar', 'renderTrajectory', 'sideMode', 'startupRecovery',
]));
for (const name of [
  'budgetCostText', 'budgetDurationText', 'budgetQueryId', 'budgetTokenText', 'refreshBudget', 'refreshRunTelemetry', 'render',
  'renderStartupRecovery', 'scheduleRunTelemetry',
]) moduleOwners[name] = goalsModule;
const conversationModule = createConversationModule(moduleDeps([
  '$', 'LABELS', 'action', 'activateDisclosureOwner', 'activeTranscriptState', 'activeView', 'agentDrilldown', 'api', 'botLocale', 'botNav',
  'botTasks', 'botText', 'budgetCostText', 'budgetDurationText', 'captureVisibleSelection', 'codeWrapOptions', 'commandCatalog', 'composerError',
  'contextEffectiveUsed', 'contextPercentLabel', 'contextUnavailableMessage', 'contextUtilizationPercent', 'conversationActivity', 'current',
  'currentGoalStatus', 'currentSource', 'deliver', 'executionState', 'hideTurnRail', 'isHome', 'modelRetry', 'openDetails', 'openExecution',
  'openMessageLink', 'openPage', 'openPreviewForPath', 'openRecaps', 'openRightbarTab', 'openToolOutput', 'openTools', 'openingTask',
  'pendingReturnScroll', 'persistRightbar', 'refreshContextUsage', 'refreshMetadata', 'reloadHistory', 'rememberDisclosure', 'renderContextMeter',
  'renderRightbar', 'renderTurnRail', 'renderedSources', 'requestedRevokes', 'restoreVisibleSelection', 'reviewCardNode', 'rightbarFloats',
  'rightbarOpen', 'rightbarPanes', 'rightbarSessionKey', 'rightbarTabs', 'runClockTimer', 'runStartedAt', 'selectedTask', 'sideMode', 'stateSyncing',
  'syncTurnRailPreview', 'updateConversationScrollChrome', 'updateFind', 'updateScrollBottom', 'updateTurnRailActive', 'userShellNode',
]));
for (const name of [
  'activityPill', 'assistantTextNode', 'currentTranscriptOwner', 'diagnosticRequests', 'displayedConversationPlan', 'estimateTranscriptBlock',
  'fillExecutionBody', 'installConversationPlan', 'installTranscriptResizeObserver', 'jumpToTranscriptBlockKey', 'measureTranscriptBlocks',
  'observeLiveToolClock', 'onConversationScroll', 'onTranscriptSelectionChange', 'openCheckpointDialog', 'openConfirmedChanges',
  'openDiagnosticsDialog', 'openImageLightbox', 'openRecoveryDialog', 'openSideParentPreview', 'openTokenStats', 'openTurnUsage', 'paintTokenStats',
  'renderConversation', 'renderConversationPlan', 'renderToolDetails', 'requestDiagnostics', 'resetTranscriptSurface',
  'refreshMountedToolTitles', 'restoreTranscriptScrollPosition', 'revealTranscriptMessage', 'scheduleTranscriptWindowPaint', 'scrollTranscriptRowIntoCenter', 'tokenStatsRows',
  'toolContextMenu', 'transcriptFindCache', 'transcriptFollowSmooth', 'transcriptPlan', 'transcriptPlanVersion', 'transcriptProgrammaticScrollTop',
  'transcriptWindow', 'turnDeliveryPanel', 'usagePill', 'visiblePlanDetail',
]) moduleOwners[name] = conversationModule;
const memoryModule = createMemoryModule(moduleDeps([
  '$', 'action', 'activeTranscriptState', 'activeView', 'agentDrilldown', 'api', 'composerError', 'current', 'deliver', 'emptyMemoryView',
  'executionState', 'fillExecutionBody', 'forkTask', 'isHome', 'jumpToTranscriptBlockKey', 'memoryActionTimer', 'memoryActions', 'memoryView',
  'openConfirmedChanges', 'openExecution', 'openFeedbackDialog', 'openImageLightbox', 'openRecaps', 'openRightbarTab', 'openSideParentPreview',
  'openSideQuestionTab', 'openTools', 'openTurnUsage', 'refreshMetadata', 'rememberDisclosure', 'renderToolDetails', 'rerunUserShellInTerminal',
  'selectedTask', 'tasks', 'toolContextMenu', 'transcriptPlan', 'transcriptWindow',
]));
for (const name of [
  'confirmPermissionContract', 'consumeMemoryEvent', 'hideTurnRail', 'installConversationDelegation', 'installTurnRailDelegation',
  'openMemoryDialog', 'paintMemoryDialog', 'renderBtw', 'renderTurnRail', 'requestMemoryStatus', 'resetMemoryForSessionChange',
  'scrollBottomObserver', 'sendMemoryAction', 'syncTurnRailPreview', 'updateConversationScrollChrome', 'updateScrollBottom', 'updateTurnRailActive', 'userShellNode',
]) moduleOwners[name] = memoryModule;
const trajectoryModule = createTrajectoryModule(moduleDeps([
  '$', 'activeView', 'agentDrilldown', 'current', 'history', 'isHome', 'lastEventSeq', 'liveTrajectory', 'liveTurnClosed', 'liveTurnStartAt',
  'openMessageLink', 'trajectoryActualDuration', 'trajectoryCollapseCalls', 'trajectoryCollapseTurns', 'trajectoryDetailTab',
  'trajectoryDetailWidth', 'trajectoryNodeLimit', 'trajectoryPanDrag', 'trajectoryPanMoved', 'trajectoryPinned', 'trajectoryQuery',
  'trajectoryRange', 'trajectoryRangeDrag', 'trajectorySelectedId', 'trajectoryViewport',
]));
for (const name of ['conversationActivity', 'recordLiveTrajectory', 'renderTrajectory', 'staleSequence']) moduleOwners[name] = trajectoryModule;
const interactionsModule = createInteractionsModule(moduleDeps([
  '$', 'action', 'addClarificationImage', 'api', 'clarificationAttachments', 'clarificationCollapsed', 'clarificationDrafts', 'clarificationItems',
  'composerError', 'controls', 'current', 'deliver', 'deliveryConfirming', 'dismissedPlanApprovals', 'fileBase64', 'loading', 'refreshMetadata',
  'refreshSnapshot', 'removeClarificationImage', 'requestSkills', 'uncertain',
]));
for (const name of ['renderInteractions']) moduleOwners[name] = interactionsModule;
const secretCustodyModule = createSecretCustodyModule(moduleDeps([
  '$', 'attachmentDrafts', 'attachments', 'cleanDrafts', 'composerError', 'controls', 'createTask', 'current', 'deliver', 'draftKey', 'draftScan',
  'drafts', 'pendingSecretPaste', 'pendingSubmit', 'refreshMetadata', 'renderAttachments', 'resizeComposer', 'saveDrafts', 'settings',
]));
for (const name of ['applySecretCaptureEvent', 'openSecretPaste', 'openSecretReview']) moduleOwners[name] = secretCustodyModule;
const userShellModule = createUserShellModule(moduleDeps([
  '$', 'action', 'agentDrilldown', 'api', 'clearDraft', 'composerError', 'composerSubmitting', 'connectionState', 'controls', 'current',
  'openRightbarTab', 'persistRightbar', 'renderInteractions', 'resizeComposer', 'rightbarTabs', 'terminals', 'uncertain',
]));
for (const name of ['reconcileUserShellTabs', 'rerunUserShellInTerminal', 'startUserShellTerminalExecution', 'submitUserShellCommand']) moduleOwners[name] = userShellModule;
const composerModule = createComposerModule(moduleDeps([
  '$', 'PERMISSION_MODES', 'action', 'api', 'attachmentDrafts', 'attachments', 'awaitingSwitch', 'beginTitleEdit', 'botNav', 'botText',
  'checkForUpdate', 'chosenWorkspaces', 'clearDraft', 'collaborationSwitch', 'composerError', 'confirmPermissionContract', 'controls', 'createTask',
  'current', 'currentExecutionKind', 'currentSource', 'deliver', 'draftKey', 'drafts', 'forkTask', 'hasWorkspace', 'history', 'homeSkills', 'isHome',
  'leaveActiveSession', 'loading', 'memoryView', 'newSession', 'openCheckpointDialog', 'openDiagnosticsDialog', 'openFeedbackDialog', 'openFind',
  'openMemoryDialog', 'openProviderEditor', 'openRecoveryDialog', 'openReviewDialog', 'openRightbarTab', 'openSchedulesPage', 'openSecretPaste',
  'openSettings', 'openSideChat', 'openSideParentPreview', 'openSidebarSearch', 'openTokenStats', 'openToolOutput', 'paintComposerCommand', 'pendingCollaboration',
  'pendingModel', 'pendingSubmit', 'presetPane', 'providerState', 'queueDraftScan', 'refreshMetadata', 'refreshProviders', 'render',
  'renderAttachments', 'renderComposerMeta', 'requestDiagnostics', 'requestDiff', 'requestHomeSkills', 'requestSkills', 'resetTranscriptSurface',
  'resizeComposer', 'reviewEntry', 'rightbarOpen', 'selectedTask', 'selection', 'sendMemoryAction', 'sessionFileRoot', 'settings', 'sideMode',
  'skillRead', 'stashDraft', 'syncComposerDraft', 'tasks', 'uncertain', 'updateWorkspacePreference', 'uploadAttachment', 'uploadPending',
  'workspaceDisplayName', 'workspaceKey', 'workspacePreference',
]));
for (const name of [
  'applyPermission', 'closeComposerPopovers', 'collaborationIcon', 'commandCatalog', 'composingCommand', 'executeCommand', 'modelChoices',
  'openBotProjectMenu', 'openCollaborationMenu', 'openCommandMenu', 'openDirectoryPicker', 'openModelMenu', 'openPermissionMenu', 'openSlashMenu',
  'openWorkspaceMenu', 'permissionChoices', 'refreshCommandMenu', 'selectWorkspace',
]) moduleOwners[name] = composerModule;
const lifecycleModule = createLifecycleModule(moduleDeps([
  '$', 'action', 'activeView', 'agentDrilldown', 'api', 'applyPermission', 'attachmentDrafts', 'attachments', 'botNav', 'botsPage',
  'chosenWorkspaces', 'cleanDrafts', 'clearAgentDrilldown', 'clearContextRead', 'clearDraft', 'closeFind', 'closeNarrowSidebar', 'composerError',
  'current', 'currentExecutionKind', 'currentSource', 'deliveryConfirming', 'draftKey', 'draftKeyFor', 'drafts', 'ensureProviderState', 'entryPage',
  'foldedGroups', 'history', 'historyLoaded', 'lastEventSeq', 'liveTrajectory', 'liveTurnClosed', 'liveTurnStartAt', 'loadRightbar', 'opening',
  'openingTask', 'pendingCollaboration', 'pendingCreation', 'pendingModel', 'pendingReturnScroll', 'pendingSubmit',
  'providerConfigurationBlocksStart', 'providerSetupMessage', 'providerState', 'queueDraftScan', 'reconcileUserShellTabs', 'refreshContextUsage',
  'refreshProviders', 'refreshRunTelemetry', 'render', 'renderAttachments', 'renderComposerMeta', 'renderContextMeter', 'renderConversation',
  'renderConversationPlan', 'renderHeader', 'renderInteractions', 'renderSidebar', 'renderTrajectory', 'resetMcpForSessionChange',
  'resetMemoryForSessionChange', 'resetScheduleProjection', 'resetSkillsForSessionChange', 'resetSyncState', 'resetTranscriptSurface',
  'resizeComposer', 'restoreTranscriptScrollPosition', 'saveDrafts', 'saveSettings', 'selectedTask', 'selection', 'sessionDraft', 'setStateSyncing',
  'settings', 'showError', 'sideMode', 'skillDetail', 'skillRead', 'sourceErrors', 'staleSequence', 'startupRecovery', 'stashDraft',
  'stopSchedulePolling', 'suspendRunningState', 'suspendedSessions', 'taskIndexRequest', 'tasks', 'tasksLoading', 'trajectoryNodeLimit',
  'trajectoryRange', 'trajectorySelectedId', 'trajectoryViewport', 'uncertain', 'uploadPending', 'workspaceKey', 'workspacePreference',
]));
for (const name of [
  'activeJobRecord', 'attachExtras', 'createTask', 'createTaskInWorkspace', 'deliver', 'dismissPage', 'leaveActiveSession', 'loadHistory',
  'newSession', 'openTask', 'refreshMetadata', 'refreshSnapshot', 'refreshTasks', 'reloadHistory', 'revealSidebarProject',
  'scheduleBackgroundStatusRefresh',
]) moduleOwners[name] = lifecycleModule;
const attachmentsModule = createAttachmentsModule(moduleDeps([
  '$', 'action', 'agentDrilldown', 'api', 'attachmentDrafts', 'attachmentEarly', 'attachments', 'composerError', 'controls', 'createTask', 'current',
  'draftKey', 'loading', 'uncertain', 'uploadPending', 'uploadingKey',
]));
for (const name of ['fileBase64', 'installDropImages', 'installPasteImages', 'renderAttachments', 'uploadAttachment']) moduleOwners[name] = attachmentsModule;
const messageLinksModule = createMessageLinksModule(moduleDeps(['api', 'browserCommand', 'ensureBrowserTab', 'openPreviewForPath', 'openRightbarTab', 'renderRightbar', 'sessionFileRoot', 'settings']));
for (const name of ['localFileReference', 'openMessageLink']) moduleOwners[name] = messageLinksModule;
const findModule = createFindModule(moduleDeps([
  '$', 'current', 'currentTranscriptOwner', 'findMatches', 'findSelected', 'jumpToTranscriptBlockKey', 'revealTranscriptMessage',
  'scrollTranscriptRowIntoCenter', 'transcriptFindCache', 'transcriptPlan', 'transcriptWindow',
]));
for (const name of ['captureVisibleSelection', 'closeFind', 'moveFind', 'openFind', 'restoreVisibleSelection', 'updateFind']) moduleOwners[name] = findModule;
const reviewModule = createReviewModule(moduleDeps([
  '$', 'action', 'composerError', 'connectionState', 'current', 'deliver', 'loading', 'openMessageLink', 'openPreviewForPath', 'openRightbarTab',
  'renderRightbar', 'rightbarOpen', 'uncertain',
]));
for (const name of [
  'openReviewDialog', 'paintReviewDialog', 'paintReviewEntry', 'requestReviews', 'reviewCardNode', 'reviewDetailView', 'reviewEntry', 'reviewFacts',
  'reviewHistoryQueryId', 'reviewReportQueries',
]) moduleOwners[name] = reviewModule;
const rightbarModule = createRightbarModule(moduleDeps([
  '$', 'TAB_ICON', 'action', 'activeView', 'api', 'backgroundTasksView', 'botNav', 'botTasks', 'childIsSettled', 'clearedJobsFor', 'connectionState',
  'controls', 'current', 'currentSource', 'deliver', 'displayedConversationPlan', 'draftKey', 'hasWorkspace', 'historyLoaded', 'isHome', 'layout',
  'loading', 'planView', 'previewView', 'render', 'renderAttachments', 'renderConversation', 'renderConversationPlan', 'renderFileDirectoryControl',
  'openMessageLink', 'renderOpenInAppInto', 'resizeComposer', 'reviewDetailView', 'sessionDraft', 'sessionFileRoot', 'sideMode', 'startUserShellTerminalExecution',
  'stashDraft', 'subagentView', 'toolOutputView', 'toolOutputViews', 'turnDeliveryPanel', 'uncertain', 'updateBackgroundClock',
  'wideSidebarCollapsed', 'workspaceDisplayName',
]));
for (const name of [
  'activePane', 'activeTranscriptState', 'agentDrilldown', 'agentDrilldownDrafts', 'browserCommand', 'browserData', 'bufferChildHistory',
  'childFollowupRunning', 'childHistoryBuffers', 'childPendingSubmissions', 'clearAcceptedChildDraft', 'clearAgentDrilldown', 'closeAgentDrilldown',
  'closeRightbar', 'closeTab', 'closeTemporarySummary', 'drilldownChild', 'drilldownDraftKey', 'dropChildPendingSubmission', 'ensureBrowserTab',
  'ensureRightbarSession', 'floatTab', 'loadPreview', 'loadRightbar', 'markChildFollowupRunning', 'mergeChildHistoryEntries', 'nextSummaryMode',
  'noteChildPendingSubmission', 'openAgentDrilldown', 'openPreviewForPath', 'openRightbar', 'openRightbarTab', 'openSideChat', 'openSideQuestionTab', 'openTerminalEntry',
  'persistRightbar', 'previewCodeBody', 'previewCsvBody', 'previewDiffFile', 'previewIsImage', 'previewIsText', 'previewRenderers',
  'previewUnavailable', 'refreshWorkspaceViews', 'releaseSideChatOnOwnerChange', 'renderRightbar', 'renderSummary', 'renderedRightWidth',
  'requestDiff', 'rightbarActivePane', 'rightbarExpanded', 'rightbarFloats', 'rightbarOpen', 'rightbarPanes', 'rightbarSessionKey', 'rightbarTabs',
  'rightbarWidth', 'scheduleBrowserSurface', 'sideChats', 'summaryMode', 'terminals', 'toggleRightbarFullscreen', 'toggleSummary',
  'updateSummaryButtons',
]) moduleOwners[name] = rightbarModule;
const toolOutputModule = createToolOutputModule(moduleDeps([
  '$', 'action', 'api', 'botNav', 'childIsSettled', 'closeRightbar', 'current', 'currentExecutionKind', 'deliver', 'loadPreview',
  'localFileReference', 'openAgentDrilldown', 'openBotSession', 'openMessageLink', 'openRightbarTab', 'persistRightbar', 'previewCodeBody',
  'previewCsvBody', 'previewDiffFile', 'previewIsImage', 'previewIsText', 'previewRenderers', 'previewUnavailable', 'renderOpenInAppInto',
  'renderRightbar', 'rightbarOpen', 'rightbarTabs', 'sessionFileRoot',
]));
for (const name of ['openToolOutput', 'planView', 'previewView', 'subagentView', 'toolOutputRequests', 'toolOutputView', 'toolOutputViews']) moduleOwners[name] = toolOutputModule;
const layoutModule = createLayoutModule(moduleDeps([
  '$', 'nextSummaryMode', 'positionContextOverview', 'renderSummary', 'renderedRightWidth', 'rightbarExpanded', 'rightbarOpen', 'rightbarWidth',
  'root', 'scheduleBrowserSurface', 'summaryMode', 'updateSummaryButtons', 'wideSidebarCollapsed',
]));
for (const name of ['closeNarrowSidebar', 'layout']) moduleOwners[name] = layoutModule;
const settingsModule = createSettingsModule(moduleDeps([
  '$', 'PERMISSION_MODES', 'action', 'agentOptionsForm', 'agentOptionsNote', 'api', 'applyContentFont', 'applyTheme', 'budgetCostText',
  'budgetDurationText', 'budgetTokenText', 'connectionState', 'controls', 'current', 'expandedProviders', 'fontSettingsOpen', 'loading',
  'openMcpPage', 'openMemoryDialog', 'openingTask', 'refreshAgentOptions', 'refreshBrowserSettings', 'refreshBudget', 'refreshProviders', 'refreshSearchSettings',
  'refreshTasks', 'refreshThinkingSettings', 'removeStoredTask', 'renderComposerMeta', 'renderContextMeter', 'renderConversation',
  'renderMcpSettings', 'renderModelSettings', 'renderPresetSettings', 'renderSearchSettings', 'requestSkills', 'saveSettings',
  'scheduleBrowserSurface', 'searchForm', 'searchSaveNote', 'settings', 'settingsSection', 'showHelpDialog', 'sideMode', 'stopMcpPolling',
  'uncertain', 'workspaceDisplayName',
]));
for (const name of [
  'checkForUpdate', 'closeSettings', 'menuControl', 'openSettings', 'paintSettingsRuntime', 'renderSettings', 'settingRow', 'settingsRuntimeProbe',
  'showShortcuts', 'switchControl',
]) moduleOwners[name] = settingsModule;
const providerSettingsModule = createProviderSettingsModule(moduleDeps([
  '$', 'action', 'api', 'connectionState', 'controls', 'current', 'expandedProviders', 'openSettings', 'providerBusy', 'providerSetupSignature',
  'providerState', 'providerTest', 'renderComposerMeta', 'renderSettings', 'selection', 'settingsSection', 'sideMode',
]));
for (const name of [
  'editorField', 'editorSelect', 'ensureProviderState', 'openProviderEditor', 'providerConfigurationBlocksStart', 'providerEditorDialog',
  'providerSetupMessage', 'refreshProviders', 'renderModelSettings', 'renderProviderSetup',
]) moduleOwners[name] = providerSettingsModule;
const skillsModule = createSkillsModule(moduleDeps([
  '$', 'agentOptionsForm', 'agentOptionsNote', 'agentOptionsSaving', 'agentOptionsState', 'api', 'browserCustomBusy', 'browserDraft', 'browserNote',
  'browserProfileBusy', 'browserProfileConfirm', 'browserProfileEditor', 'browserProfileNote', 'browserProfilesFingerprint', 'browserProfilesState',
  'browserSaving', 'browserSettingsState', 'browserTestSeq', 'browserTestStates', 'commandCatalog', 'current', 'homeSkills', 'menuControl',
  'openReviewDialog', 'paintReviewDialog', 'presetPane', 'refreshCommandMenu', 'renderConversation', 'renderSettings', 'reviewFacts',
  'reviewHistoryQueryId', 'reviewReportQueries', 'searchForm', 'searchSaveNote', 'searchSaving', 'searchState', 'selection', 'settingRow',
  'settingsSection', 'skillDetail', 'skillRead', 'switchControl', 'thinkingDraft', 'thinkingNote', 'thinkingSaving', 'thinkingSettingsState',
]));
for (const name of [
  'consumeBrowserTestEvent', 'consumeReviewEvent', 'consumeSkillEvent', 'paintSkills', 'refreshAgentOptions', 'refreshBrowserSettings',
  'refreshSearchSettings', 'refreshThinkingSettings', 'renderPresetSettings', 'renderSearchSettings', 'requestHomeSkills', 'requestSkills',
  'resetSkillsForSessionChange',
]) moduleOwners[name] = skillsModule;
const entryPagesModule = createEntryPagesModule(moduleDeps([
  '$', 'api', 'appendBotDraft', 'botNav', 'botReturn', 'botText', 'botsPage', 'current', 'currentSource', 'entryPage', 'layout',
  'openPreviewForPath', 'openRightbarTab', 'openSchedulesPage', 'openTask', 'refreshTasks', 'render', 'renderAutomationPage', 'renderComposerMeta',
  'renderConversationPlan', 'renderHeader', 'selectedTask', 'sideMode', 'stopSchedulePolling', 'switchBotProject', 'tasks',
]));
for (const name of ['closePage', 'openBotSession', 'openPage', 'renderEntryPage']) moduleOwners[name] = entryPagesModule;
const automationModule = createAutomationModule(moduleDeps([
  '$', 'action', 'api', 'botNav', 'botText', 'current', 'entryPage', 'openPage', 'openTask', 'refreshTasks', 'renderEntryPage', 'scheduleBoard',
  'scheduleBulkOutstanding', 'scheduleMutation', 'schedulePending', 'schedulePollTimer', 'scheduleRefreshQueued', 'tasks',
]));
for (const name of [
  'consumeScheduleEvent', 'emptyScheduleView', 'openSchedulesPage', 'readBotRules', 'renderAutomationPage', 'resetScheduleProjection',
  'stopSchedulePolling',
]) moduleOwners[name] = automationModule;
const mcpModule = createMcpModule(moduleDeps([
  '$', 'api', 'closeSettings', 'connectionState', 'current', 'currentSource', 'editorField', 'editorSelect', 'mcpBoard', 'mcpMutation', 'mcpPending',
  'mcpPollTimer', 'mcpRowsSignature', 'providerEditorDialog', 'refreshMountedToolTitles', 'renderSettings', 'settingsSection', 'switchControl',
]));
for (const name of ['consumeMcpEvent', 'mcpTransportLost', 'openMcpPage', 'refreshMcp', 'renderMcpSettings', 'resetMcpForSessionChange', 'stopMcpPolling']) moduleOwners[name] = mcpModule;
const eventsModule = createEventsModule(moduleDeps([
  '$', 'GOAL_STATUS_PROBE_LIMIT', 'activeJobRecord', 'activeView', 'agentDrilldown', 'api', 'applyConnection', 'applySecretCaptureEvent',
  'assistantTextNode', 'attachExtras', 'attachmentDrafts', 'attachmentEarly', 'attachments', 'awaitingSwitch', 'botNav', 'budgetQueryId',
  'bufferChildHistory', 'childHistoryBuffers', 'childPendingSubmissions', 'clearAcceptedChildDraft', 'clearContextRead', 'consumeBrowserTestEvent',
  'consumeMcpEvent', 'consumeMemoryEvent', 'consumeReviewEvent', 'consumeScheduleEvent', 'consumeSkillEvent', 'controls', 'current', 'currentSource',
  'currentTranscriptOwner', 'diagnosticRequests', 'disarmJob', 'dismissedPlanApprovals', 'displayedGoalTerminal', 'displayedTaskStatus', 'draftKey',
  'draftKeyFor', 'drilldownDraftKey', 'dropChildPendingSubmission', 'estimateTranscriptBlock', 'flushQueuedMessage', 'goalStatusProbes', 'goalStops',
  'hasWorkspace', 'history', 'historyLoaded', 'isSnapshotRetryableError', 'jobsArmed', 'knowledge', 'lastEventSeq', 'liveTrajectory',
  'liveTurnClosed', 'liveTurnStartAt', 'loadHistory', 'loading', 'markChildFollowupRunning', 'measureTranscriptBlocks', 'mergeChildHistoryEntries',
  'modelRetry', 'observeLiveToolClock', 'openingTask', 'paintPending', 'pendingJobStops', 'pendingSubmit', 'persistRightbar', 'providerTest',
  'queueDraftScan', 'reconcileUserShellTabs', 'recordLiveTrajectory', 'refreshBackgroundTab', 'refreshContextUsage', 'refreshMetadata',
  'refreshProviders', 'refreshRunTelemetry', 'refreshSnapshot', 'refreshTasks', 'refreshWorkspaceViews', 'reloadHistory', 'render',
  'renderAttachments', 'renderBtw', 'renderComposerDocks', 'renderComposerMeta', 'renderContextMeter', 'renderConversation', 'renderGoalStatus',
  'renderHeader', 'renderInteractions', 'renderRightbar', 'renderSidebar', 'renderStartupRecovery', 'renderSummary', 'renderTrajectory',
  'requestDiff', 'requestReviews', 'requestSkills', 'resetMcpForSessionChange', 'resetMemoryForSessionChange', 'resetScheduleProjection',
  'resetSkillsForSessionChange', 'rightbarOpen', 'rightbarTabs', 'scheduleRunTelemetry', 'scheduleSnapshotRetry', 'sessionDraft', 'sessionFileRoot',
  'sessionUsageQuery', 'setStateSyncing', 'showError', 'sideMode', 'staleSequence', 'startupRecovery', 'summaryMode', 'suspendedSessions',
  'terminals', 'toolOutputRequests', 'trajectoryNodeLimit', 'trajectoryRange', 'trajectorySelectedId', 'trajectoryViewport', 'transcriptFindCache',
  'transcriptPlan', 'transcriptPlanVersion', 'transcriptProgrammaticScrollTop', 'transcriptWindow', 'uncertain', 'updateBackgroundOutput',
  'updateFind', 'updateScrollBottom', 'updateTurnRailActive', 'uploadingKey', 'visiblePlanDetail',
]));
for (const name of ['scheduleConversation', 'unknownEvents']) moduleOwners[name] = eventsModule;
for (const name of [
  'settings', 'applyTheme', 'applyContentFont', 'sessionFileRoot', 'attachments', 'draftKeyFor', 'draftKey', 'uploadPending', 'stashDraft',
  'controls', 'applyConnection', 'action', 'showError', 'composerError', 'workspacePreference', 'workspaceDisplayName', 'editWorkspace',
  'assignProject', 'renderSidebar', 'unarchiveTask', 'archiveTask', 'openAccountMenu', 'openViewOptions', 'openSidebarSearch', 'ensureHeaderActions',
  'renderHeader', 'openInApp', 'renderComposerDocks', 'renderComposerMeta', 'render', 'transcriptWindow', 'transcriptProgrammaticScrollTop',
  'transcriptFollowSmooth', 'resetTranscriptSurface', 'installTranscriptResizeObserver', 'scheduleTranscriptWindowPaint',
  'onTranscriptSelectionChange', 'onConversationScroll', 'renderConversation', 'renderBtw', 'installTurnRailDelegation',
  'installConversationDelegation', 'scrollBottomObserver', 'renderTrajectory', 'renderInteractions', 'openSecretReview', 'submitUserShellCommand',
  'openDirectoryPicker', 'openBotProjectMenu', 'openWorkspaceMenu', 'selectWorkspace', 'modelChoices', 'openModelMenu', 'permissionChoices',
  'openPermissionMenu', 'openCollaborationMenu', 'commandCatalog', 'composingCommand', 'openCommandMenu', 'openSlashMenu', 'closeComposerPopovers',
  'executeCommand', 'newSession', 'createTask', 'openTask', 'leaveActiveSession', 'scheduleBackgroundStatusRefresh', 'refreshTasks',
  'refreshMetadata', 'deliver', 'renderAttachments', 'installPasteImages', 'installDropImages', 'openFind', 'closeFind', 'updateFind', 'moveFind',
  'openReviewDialog', 'rightbarOpen', 'rightbarExpanded', 'rightbarWidth', 'rightbarTabs', 'rightbarPanes', 'rightbarActivePane', 'sideChats',
  'browserData', 'summaryMode', 'agentDrilldown', 'agentDrilldownDrafts', 'drilldownDraftKey', 'childFollowupRunning', 'noteChildPendingSubmission',
  'dropChildPendingSubmission', 'closeTemporarySummary', 'toggleSummary', 'drilldownChild', 'loadRightbar', 'persistRightbar',
  'ensureRightbarSession', 'activePane', 'openRightbarTab', 'openRightbar', 'closeRightbar', 'closeTab', 'toggleRightbarFullscreen',
  'renderRightbar', 'floatTab', 'scheduleBrowserSurface', 'openPreviewForPath', 'layout', 'closeNarrowSidebar', 'openSettings', 'closeSettings',
  'paintSettingsRuntime', 'showShortcuts', 'refreshProviders', 'ensureProviderState', 'providerConfigurationBlocksStart', 'providerSetupMessage',
  'requestSkills', 'openPage', 'closePage', 'openBotSession', 'emptyScheduleView', 'readBotRules',
]) {
  Object.defineProperty(runtimeApi, name, {
    enumerable: true,
    get: () => moduleOwners[name][name],
    set: nextValue => { moduleOwners[name][name] = nextValue; },
  });
}
const botTasks = createBotTasks({
  api, locale: botLocale, openSession: runtimeApi.openBotSession, session: () => current?.session.id,
  workspace: runtimeApi.sessionFileRoot, openTab: runtimeApi.openRightbarTab, preview: runtimeApi.openPreviewForPath,
  persist: runtimeApi.persistRightbar, close: runtimeApi.closeRightbar,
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
  const connection = restoreBotProjectResult(await api.connectBotProject(target ? (folder ? folder.id : { workspace: target }) : null));
  if (current) {
    runtimeApi.stashDraft();
    runtimeApi.leaveActiveSession(current, currentSource);
    current = null;
    history = [];
    $('message').value = drafts.get('new-session') ?? '';
    runtimeApi.resetTranscriptSurface();
    $('conversation').replaceChildren();
  }
  currentSource = connection.source_id;
  selection = folder;
  botNav.noteRuntimeSwitch(target, connection.source_id);
  runtimeApi.render();
  return connection.source_id;
}
const botCatalog = createModelCatalog(api);
const botNav = botSidebar({
  catalog: botCatalog,
  folder: path => chosenWorkspaces.get(workspaceKey(path)),
  syncTasks: scope => botTasks.sync(scope),
  headerChanged() {
    runtimeApi.renderHeader();
    // Group membership may arrive after the chat snapshot. Its execution
    // scope picker must follow that binding into the shared composer.
    if (current) runtimeApi.renderComposerMeta();
  },
  switchProject: switchBotProject, appendDraft: appendBotDraft, workspace: botWorkspace,
  defaultModel: () => providerState.data?.resolved_default_model ?? null,
  api, locale: () => botLanguage || browserSettingsState?.data?.language || 'zh',
  session: () => current?.session.id, openSession: runtimeApi.openBotSession,
  sessionScope: () => ({
    project: current?.session.repository,
    managed: !!current?.session.execution_workspace || currentExecutionKind === 'managed',
  }),
  openingSession: () => !!openingTask,
  busy: () => !!openingTask || composerSubmitting || runtimeApi.uploadPending(),
  manage(route) {
    if (route.modal?.type === 'new-bot' && route.modal.workspace === undefined) route.modal.workspace = route.transfer?.workspace || '';
    if (entryPage === 'bots') runtimeApi.closePage();
    runtimeApi.openPage('bots', route);
  },
  directoryChanged: runtimeApi.renderSidebar,
  onDirectory: () => { if (entryPage === 'automation') void runtimeApi.readBotRules(); },
  consumeMention() {
    if ($('message').value === '@') {
      $('message').value = '';
      syncComposerDraft();
    }
  },
  repaint() { runtimeApi.renderHeader(); runtimeApi.renderConversation(); },
});
const botsPage = createBotsPage({
  sharedSubscription: true, catalog: botCatalog, entryName: botNav.entryName,
  isGroupSession: botNav.isGroupSession,
  groupName: botNav.groupName,
  group: id => botNav.entries().find(entry => entry.id === id && entry.members) || null,
  async archiveSession(id, archived, requestedSource) {
    const source = requestedSource || botNav.source() || currentSource;
    const index = await api.listTasks({ include_archived: true });
    const task = sessionInSource(index.tasks, id, source);
    if (!task) throw new Error(botText('会话已不可用', 'Session no longer available'));
    if (archived) await runtimeApi.unarchiveTask(task);
    else await runtimeApi.archiveTask(task);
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
    const spaces = recentWorkspaces(tasks).filter(space => !runtimeApi.workspacePreference(space.path)?.removed).slice(0, 12);
    const items = spaces.map(space => ({
      label: runtimeApi.workspaceDisplayName(space.path), icon: 'folder',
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
  pickModel,
  pickPermission(anchor, selected, onSelect, label) {
    openMenu({ anchor, items: runtimeApi.permissionChoices(selected, onSelect, label), width: 300, side: 'top' });
  },
  openSession: runtimeApi.openBotSession,
  close() {
    if (botsPage.isManagerOpen()) { botsPage.close(); return; }
    runtimeApi.closePage();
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
let scheduleBoard = runtimeApi.emptyScheduleView();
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
    filters: { scope: 'all', category: 'all', state: 'all', query: '' },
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
  deliver: command => runtimeApi.deliver(command),
  sessionId: () => current?.session?.id ?? null,
  busy: () => (current ? ['running', 'waiting_user'].includes(current.status) : false) || composerSubmitting || pendingSubmit,
  openPage: kind => runtimeApi.openPage(kind),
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
  const key = runtimeApi.draftKey();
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
function clearDraft() { drafts.delete(runtimeApi.draftKey()); cleanDrafts.delete(runtimeApi.draftKey()); draftScan = { key: null, text: '', status: 'idle', findings: [], useTargets: [], useFields: [], error: null }; saveDrafts(); }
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
  runtimeApi.renderInteractions();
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
  runtimeApi.renderInteractions();
}

function removeClarificationImage(requestId, key) {
  setClarificationItems(requestId, clarificationItems(requestId).filter(entry => entry.key !== key));
  runtimeApi.renderInteractions();
}
const renderedSources = new WeakMap();
let disclosureOwner = null;
let openExecution = new Set();
let openTools = new Set();
let wrappedCode = new Set();
let openRecaps = new Set();
let openDetails = new Set();
const MAX_DISCLOSURE_ENTRIES = 256;
// Bounded LRU of per-owner disclosure state: the active transcript keeps its
// open groups, code wrapping, recap cards and expanded notices across
// unmounts, while old sessions are released instead of growing forever.
const disclosureSets = new BoundedOwnerMap();
const executionState = new WeakMap();

function rememberDisclosure(set, key, present = true) {
  if (!set || key == null) return;
  if (!present) {
    set.delete(key);
    return;
  }
  set.delete(key);
  set.add(key);
  while (set.size > MAX_DISCLOSURE_ENTRIES) set.delete(set.values().next().value);
}

function codeWrapOptions(prefix) {
  const set = wrappedCode;
  return {
    codeKeyPrefix: prefix,
    codeWrap: {
      has: key => set.has(key),
      set: (key, wrapped) => rememberDisclosure(set, key, wrapped),
    },
  };
}

// Collapse state belongs to one transcript. Keeping a set per owner lets a
// windowed block unmount and remount with its open tools and execution groups
// intact, and keeps that state isolated from other sessions.
function activateDisclosureOwner(owner) {
  if (owner === disclosureOwner) return false;
  if (disclosureOwner !== null) {
    disclosureSets.set(disclosureOwner, { openExecution, openTools, wrappedCode, openRecaps, openDetails });
  }
  const saved = disclosureSets.get(owner);
  openExecution = saved?.openExecution ?? new Set();
  openTools = saved?.openTools ?? new Set();
  wrappedCode = saved?.wrappedCode ?? new Set();
  openRecaps = saved?.openRecaps ?? new Set();
  openDetails = saved?.openDetails ?? new Set();
  disclosureOwner = owner;
  return true;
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
  if (sideMode) sideParentUi.setup();
  document.querySelector('.brand-mark').append(brandLogo(18));
  $('hero-mark').append(brandLogo(25));
  $('sidebar-toggle').append(iconNode('panel', { size: 16 }));
  $('leading-toggle').append(iconNode('panel', { size: 16 }));
  $('leading-new').append(iconNode('compose', { size: 16 }));
  $('new-session').querySelector('.new-session-content').append(iconNode('compose', { size: 16 }), el('span', undefined, '新会话'));
  $('nav-automation').append(iconNode('automation', { size: 16 }), el('span', undefined, '自动化任务'));
  if (!sideMode) botNav.init();
  if (!sideMode) document.addEventListener('visibilitychange', runtimeApi.scheduleBackgroundStatusRefresh);
  const knowledgeCount = el('span', 'panel-count');
  knowledgeCount.id = 'nav-knowledge-count';
  knowledgeCount.hidden = true;
  $('nav-knowledge').append(iconNode('folderTree', { size: 16 }), el('span', undefined, '知识空间'), knowledgeCount);
  $('session-search').append(iconNode('search', { size: 14 }));
  $('view-options').append(iconNode('sliders', { size: 14 }));
  $('create-workspace').append(iconNode('plus', { size: 16 }));
  $('create-workspace').addEventListener('click', event => runtimeApi.editWorkspace(event.currentTarget));
  $('add-workspace').append(iconNode('folderPlus', { size: 14 }));
  $('account-menu').querySelector('.account-icon').append(iconNode('settings', { size: 16 }));
  $('sidebar-update').addEventListener('click', () => runtimeApi.openSettings('general'));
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
  runtimeApi.installPasteImages();
  runtimeApi.installDropImages();
  $('review-entry').append(iconNode('review', { size: 16 }));
  $('settings-close').append(iconNode('close', { size: 16 }));
  $('scroll-bottom').append(iconNode('arrowDown', { size: 16 }));
  const conversationScroller = $('conversation-scroll');
  conversationScroller.addEventListener('scroll', runtimeApi.onConversationScroll, { passive: true });
  document.addEventListener('selectionchange', runtimeApi.onTranscriptSelectionChange);
  const cancelFollowSmooth = () => { runtimeApi.transcriptFollowSmooth = false; };
  conversationScroller.addEventListener('wheel', cancelFollowSmooth, { passive: true });
  conversationScroller.addEventListener('touchstart', cancelFollowSmooth, { passive: true });
  conversationScroller.addEventListener('keydown', cancelFollowSmooth);
  $('scroll-bottom').addEventListener('click', () => {
    const scroller = $('conversation-scroll');
    runtimeApi.transcriptFollowSmooth = true;
    runtimeApi.transcriptProgrammaticScrollTop = null;
    if (runtimeApi.transcriptWindow) runtimeApi.transcriptWindow.followBottom();
    if (runtimeApi.transcriptWindow && !runtimeApi.transcriptWindow.fullRender) {
      runtimeApi.scheduleTranscriptWindowPaint();
    } else {
      scroller.scrollTo({ top: scroller.scrollHeight, behavior: 'smooth' });
    }
  });
  runtimeApi.installConversationDelegation();
  runtimeApi.installTurnRailDelegation();
  runtimeApi.installTranscriptResizeObserver();
  runtimeApi.scrollBottomObserver?.observe($('conversation-scroll'));
  runtimeApi.scrollBottomObserver?.observe($('conversation'));
  runtimeApi.ensureHeaderActions();
  runtimeApi.applyTheme();
  runtimeApi.applyContentFont();
  api.appInfo?.().then(info => {
    const label = productVersionLabel(info?.version);
    if (!label) return;
    $('brand-version').textContent = label;
    $('brand-version').title = '与终端界面相同的产品版本';
    runtimeApi.paintSettingsRuntime();
  }).catch(() => {});
  api.connectionStatus?.().then(runtimeApi.applyConnection).catch(() => {});
  if (!sideMode) {
    void runtimeApi.refreshProviders();
    void migrateLegacyDrafts();
  }
  if (!sideMode) api.onBrowserState(data => {
    runtimeApi.browserData = data;
    for (const tab of Object.values(runtimeApi.rightbarTabs)) {
      if (tab.kind !== 'browser' || !tab.browserId) continue;
      const found = data.tabs.find(item => item.id === tab.browserId);
      if (!found) { tab.browserId = null; continue; }
      tab.title = found.url && found.url !== 'about:blank' ? browserChrome(found).title : '浏览器';
    }
    if (runtimeApi.rightbarOpen) {
      // Native state can arrive while the address field is focused. Re-render
      // there would destroy the input and the keystrokes in it.
      if (document.activeElement?.closest?.('.browser-address-wrap')) {
        // Keep the field alive, but still publish the native title in the
        // pane strip so the tab does not look stale.
        for (const node of document.querySelectorAll('.pane-tab[data-tab-id]')) {
          const record = runtimeApi.rightbarTabs[node.dataset.tabId];
          const title = node.querySelector('.tab-title');
          if (record?.kind === 'browser' && title) title.textContent = record.title;
        }
        runtimeApi.scheduleBrowserSurface();
      } else runtimeApi.renderRightbar();
    } else runtimeApi.scheduleBrowserSurface();
  });
  if (!sideMode) api.onOpenSettings?.(() => runtimeApi.openSettings('general'));
  if (!sideMode) api.onQuitInspect?.(() => {
    const active = status => ['running', 'waiting_user'].includes(status);
    // `loading` also covers passive refreshes that follow a completed turn;
    // it is not evidence that a task would be interrupted. Only a submit in
    // flight, an uncertain delivery, queued work, uploads or live tasks are.
    const busy = composerSubmitting || pendingSubmit || uncertain || runtimeApi.uploadPending() || queuedMessages.length > 0
      || (current ? active(current.status) : false)
      || tasks.some(task => active(task.status));
    api.quitInspectResult?.(busy);
  });
  window.addEventListener('ui-overlay-change', () => runtimeApi.scheduleBrowserSurface());

  $('new-session').addEventListener('click', runtimeApi.newSession);
  $('leading-new').addEventListener('click', runtimeApi.newSession);
  $('sidebar-toggle').addEventListener('click', toggleSidebar);
  $('leading-toggle').addEventListener('click', toggleSidebar);
  $('nav-automation').addEventListener('click', () => runtimeApi.openPage('automation'));
  $('nav-knowledge').addEventListener('click', () => runtimeApi.openPage('knowledge'));
  $('session-search').addEventListener('click', runtimeApi.openSidebarSearch);
  $('view-options').addEventListener('click', event => runtimeApi.openViewOptions(event.currentTarget));
  $('add-workspace').addEventListener('click', () => runtimeApi.openDirectoryPicker(folder => {
    if (!runtimeApi.workspacePreference(folder.path)?.workspaceId) runtimeApi.assignProject(folder.path, runtimeApi.settings.sidebarWorkspaces.find(item => item.id === 'default'));
    runtimeApi.selectWorkspace(folder);
  }));
  $('account-menu').addEventListener('click', event => runtimeApi.openAccountMenu(event.currentTarget));
  $('workspace-picker').addEventListener('click', event => {
    if (current && botNav.isBotSession(current.session.id)) runtimeApi.openBotProjectMenu(event.currentTarget);
    else runtimeApi.openWorkspaceMenu(event.currentTarget);
  });
  $('model-picker').addEventListener('click', event => runtimeApi.openModelMenu(event.currentTarget));
  $('mode-picker').addEventListener('click', event => runtimeApi.openCollaborationMenu(event.currentTarget));
  $('permission-picker').addEventListener('click', event => runtimeApi.openPermissionMenu(event.currentTarget));
  // The one manual review entry. It only opens the confirmation dialog; the
  // review itself starts on an explicit "开始审查" and is confirmed by the
  // runtime's own event.
  $('review-entry').addEventListener('click', () => runtimeApi.openReviewDialog());
  $('attachment-add').addEventListener('click', () => {
    if (document.querySelector('#command-popover')) runtimeApi.closeComposerPopovers();
    else runtimeApi.openCommandMenu();
  });
  $('send').addEventListener('click', () => submitComposer(false));
  $('stop').addEventListener('click', () => {
    if (runtimeApi.agentDrilldown) {
      const sessionId = runtimeApi.agentDrilldown.parentSessionId;
      const childId = runtimeApi.agentDrilldown.childId;
      if (!runtimeApi.childFollowupRunning(sessionId, childId)) return;
      runtimeApi.action(() => runtimeApi.deliver({ type: 'cancel_child', session_id: sessionId, child_id: childId }), { onError: runtimeApi.composerError, clearGlobal: false });
      return;
    }
    runtimeApi.action(() => runtimeApi.deliver({ type: 'interrupt_current_turn', session_id: current.session.id, start_next: true }));
  });
  $('header-summary-toggle').addEventListener('click', () => runtimeApi.toggleSummary());
  $('header-right-toggle').addEventListener('click', () => (runtimeApi.rightbarOpen ? runtimeApi.closeRightbar() : runtimeApi.openRightbar()));
  $('floating-right-toggle').addEventListener('click', () => (runtimeApi.rightbarOpen ? runtimeApi.closeRightbar() : runtimeApi.openRightbar()));
  $('find-input').addEventListener('input', () => { findSelected = 0; runtimeApi.updateFind(true); });
  $('find-input').addEventListener('keydown', event => {
    if (event.key === 'Enter') { event.preventDefault(); runtimeApi.moveFind(event.shiftKey ? -1 : 1); }
    if (event.key === 'Escape') { event.preventDefault(); runtimeApi.closeFind(); }
  });
  $('find-prev').addEventListener('click', () => runtimeApi.moveFind(-1));
  $('find-next').addEventListener('click', () => runtimeApi.moveFind(1));
  $('find-close').addEventListener('click', runtimeApi.closeFind);
  $('btw-close').addEventListener('click', () => { if (current) current = { ...current, btw: null }; runtimeApi.renderBtw(); });
  $('btw-stop').addEventListener('click', () => runtimeApi.action(async () => {
    if (!current?.session?.id) return;
    await runtimeApi.deliver({ type: 'cancel_btw', session_id: current.session.id });
  }, { onError: runtimeApi.composerError, clearGlobal: false }));
  $('settings-close').addEventListener('click', runtimeApi.closeSettings);
  $('settings-dialog').addEventListener('keydown', event => { trapTab($('settings-dialog'), event); if (event.key === 'Escape') event.stopPropagation(); });
  $('settings-open-config').addEventListener('click', () => runtimeApi.action(async () => {
    await api.openConfig();
    toast('已打开配置文件', { tone: 'success', holdMs: 1800 });
  }));
  $('message').addEventListener('compositionstart', () => {
    runtimeApi.composingCommand = true;
    runtimeApi.closeComposerPopovers();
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
    runtimeApi.composingCommand = false;
    syncComposerDraft();
    runtimeApi.openSlashMenu();
  });
  $('message').addEventListener('input', event => {
    if (runtimeApi.composingCommand || event.isComposing) return;
    sideParentUi.clearReceipt();
    if (botNav.active() && $('message').value === '@') {
      syncComposerDraft();
      botNav.pickRecipient(true);
      return;
    }
    syncComposerDraft();
    if (sideParentUi.hasDestination($('message').value)) {
      runtimeApi.closeComposerPopovers();
      return;
    }
    runtimeApi.openSlashMenu();
  });
  $('message').addEventListener('keydown', event => {
    if (event.defaultPrevented || runtimeApi.composingCommand || event.isComposing || event.keyCode === 229) return;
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
    if (!event.target.closest('#command-popover,#message,#attachment-add')) runtimeApi.closeComposerPopovers();
    if (!event.target.closest('.menu')) closeMenu();
    if (innerWidth < 1024 && document.body.classList.contains('sidebar-open')
      && !event.target.closest('#sidebar,#leading-seat,#sidebar-toggle,.menu,dialog[open]')) {
      document.body.classList.remove('sidebar-open');
      runtimeApi.layout();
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
      runtimeApi.action(async () => {
        await runtimeApi.deliver({ type: 'definition_trust_decision', request_id: trustRequest.id, decision: 'deny', session_id: current.session.id });
        await runtimeApi.refreshMetadata();
        runtimeApi.requestSkills({ force: true });
      });
      return;
    }
    if (approvalKey && event.key === 'Escape') {
      event.preventDefault(); event.stopImmediatePropagation();
      runtimeApi.action(async () => {
        await runtimeApi.deliver({ type: 'approval_decision', request_id: approval.id, decision: 'deny', session_id: current.session.id });
        await runtimeApi.refreshMetadata();
      });
      return;
    }
    if (event.key === 'Escape') {
      if (event.target.closest('dialog[open]')) return;
      runtimeApi.closeComposerPopovers();
      if (trajectorySelectedId) { trajectorySelectedId = null; runtimeApi.renderTrajectory(); }
      if (!$('find-bar').hidden) runtimeApi.closeFind();
      if (document.body.classList.contains('sidebar-open')) { document.body.classList.remove('sidebar-open'); runtimeApi.layout(); }
    }
    const shortcut = matchShortcut(event, {
      platform: root.dataset.platform,
      context: {
        composing: event.isComposing || event.keyCode === 229 || runtimeApi.composingCommand,
        dialogOpen: !!document.querySelector('dialog[open]'),
        menuOpen: !!document.querySelector('.menu, .header-popover'),
        editable: !!event.target?.closest?.('input, textarea, select, [contenteditable="true"]'),
        // The document dispatcher never claims the message box's own keys:
        // Enter/Shift+Enter// stay with the focused composer listener, so an
        // unfocused Enter can never become an approval or a send shortcut.
        composer: false,
        hasSession: !!current,
        hasRepository: !!current?.session.repository,
      },
    });
    if (shortcut?.allowed) { event.preventDefault(); runShortcut(shortcut.id); return; }
    if (event.key === 'Escape' && runtimeApi.summaryMode === 'float' && !document.querySelector('dialog[open], .menu')) {
      event.preventDefault();
      runtimeApi.closeTemporarySummary();
      $('header-summary-toggle')?.focus({ preventScroll: true });
      return;
    }
    if (event.key === 'Escape' && document.body.classList.contains('rightbar-expanded')) { event.preventDefault(); runtimeApi.toggleRightbarFullscreen(); }
    if (event.key === 'Escape' && current && ['running', 'waiting_user'].includes(current.status)
      && !document.querySelector('dialog[open], .menu')) {
      const now = Date.now();
      if (isStopEscape(now, lastEscapeAt)) { lastEscapeAt = 0; $('stop').click(); }
      else lastEscapeAt = now;
    }
    if (event.key === 'Tab' && document.body.classList.contains('rightbar-overlay') && runtimeApi.rightbarOpen) trapTab($('rightbar'), event);
  });
  document.addEventListener('pointerdown', event => {
    if (runtimeApi.summaryMode !== 'float') return;
    if (event.target.closest?.('#summary-panel, .conversation-header')) return;
    if (document.querySelector('dialog[open], .menu')) return;
    runtimeApi.closeTemporarySummary();
  }, true);
  document.addEventListener('dragover', event => {
    if (event.dataTransfer?.types.includes('text/plain') && !event.target.closest?.('#rightbar,#float-layer')) event.preventDefault();
  });
  document.addEventListener('drop', event => {
    if (event.target.closest?.('#rightbar,#float-layer')) return;
    const tabId = event.dataTransfer?.getData('text/plain');
    if (!tabId || !runtimeApi.rightbarTabs[tabId]) return;
    const pane = runtimeApi.rightbarPanes.find(item => item.tabs.includes(tabId));
    if (!pane) return;
    event.preventDefault();
    runtimeApi.floatTab(pane, tabId);
  });
  window.addEventListener('resize', () => {
    if ($('context-overview')) {
      closePopover();
      $('context-occupancy')?.focus({ preventScroll: true });
    }
    runtimeApi.layout();
    runtimeApi.renderRightbar();
  });
  setupRightResize();
}

function toggleSidebar() {
  if (sideMode) return;
  if (innerWidth < 1024) document.body.classList.toggle('sidebar-open');
  else {
    wideSidebarCollapsed = !wideSidebarCollapsed;
    try { localStorage.setItem('codeleveler.sidebar.collapsed', String(wideSidebarCollapsed)); } catch { /* optional */ }
  }
  if (document.body.classList.contains('sidebar-open')) runtimeApi.rightbarOpen && runtimeApi.closeRightbar();
  runtimeApi.layout();
  if ($('sidebar').inert && $('sidebar').contains(document.activeElement)) $('leading-toggle').focus();
}

/** The only action table for global shortcuts; the catalog decides what fires. */
function runShortcut(id) {
  if (id === 'new-session') runtimeApi.newSession();
  else if (id === 'settings') runtimeApi.openSettings('general');
  else if (id === 'shortcuts') runtimeApi.showShortcuts();
  else if (id === 'find') runtimeApi.openFind();
  else if (id === 'files') runtimeApi.openRightbarTab('files');
  else if (id === 'browser') runtimeApi.openRightbarTab('browser');
  else if (id === 'rightbar') { if (runtimeApi.rightbarOpen) runtimeApi.closeRightbar(); else runtimeApi.openRightbar(); }
  else if (id === 'sidebar') toggleSidebar();
  else if (id === 'summary') runtimeApi.toggleSummary();
  else if (id === 'terminal') {
    runtimeApi.ensureRightbarSession();
    const existing = Object.values(runtimeApi.rightbarTabs).find(tab => tab.kind === 'terminal');
    if (existing) {
      const pane = runtimeApi.rightbarPanes.find(item => item.tabs.includes(existing.id));
      if (pane) { pane.activeId = existing.id; runtimeApi.rightbarActivePane = pane.id; }
      runtimeApi.openRightbar();
    } else runtimeApi.openRightbarTab('terminal');
  } else if (id === 'close-tab') {
    if (runtimeApi.rightbarOpen) {
      const pane = runtimeApi.activePane();
      if (pane?.activeId) runtimeApi.closeTab(pane, pane.activeId); else runtimeApi.closeRightbar();
    } else window.close();
  } else if (id === 'open-in-app') {
    const apps = openInAppState.apps ?? [];
    const preferred = apps.find(app => app.id === openInAppState.preferred) ?? apps[0];
    if (preferred) runtimeApi.openInApp(current.session.repository, preferred.id, { remember: true });
    else toast('本地打开应用尚未就绪', { tone: 'info', holdMs: 2400 });
  }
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
  if (openingTask || loading || composerSubmitting || pendingSubmit || runtimeApi.composingCommand
      || uncertain || document.querySelector('dialog[open]')) {
    toast('主窗口正在处理操作，草稿未改变。请完成操作后再试。', { tone: 'warning' });
    return false;
  }
  let next;
  const previous = input.value || drafts.get(runtimeApi.draftKey()) || '';
  try {
    next = composeQuestion(previous, request);
  } catch (error) {
    toast(error.message, { tone: 'warning' });
    return false;
  }
  if (entryPage) runtimeApi.closePage();
  if (activeView !== 'chat') {
    activeView = 'chat';
    runtimeApi.render();
  }
  runtimeApi.closeComposerPopovers();
  runtimeApi.closeNarrowSidebar();
  if (runtimeApi.rightbarOpen && (runtimeApi.rightbarExpanded || document.body.classList.contains('rightbar-overlay'))) runtimeApi.closeRightbar();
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
  runtimeApi.composerError('');
  resizeComposer();
  runtimeApi.controls();
  const value = $('message').value;
  if (sideMode) sideParentUi.paint();
  if (runtimeApi.agentDrilldown) {
    runtimeApi.agentDrilldownDrafts.set(
      runtimeApi.drilldownDraftKey(runtimeApi.agentDrilldown.parentSessionId, runtimeApi.agentDrilldown.childId),
      value,
    );
    return;
  }
  drafts.set(runtimeApi.draftKey(), value);
  saveDrafts();
  queueDraftScan(runtimeApi.draftKey(), value);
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
  const span = composerCommandSpan(input.value, runtimeApi.commandCatalog());
  const painted = !!span && !runtimeApi.composingCommand;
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
  if (runtimeApi.agentDrilldown) {
    const child = runtimeApi.drilldownChild();
    if (!runtimeApi.agentDrilldown.historyLoaded) { runtimeApi.composerError('正在读取子 Agent 历史，请稍候'); return; }
    if (runtimeApi.agentDrilldown.historyReadOnly) { runtimeApi.composerError('此子 Agent 只读：没有独立会话历史'); return; }
    if (!child) { runtimeApi.composerError('该子 Agent 已不可用'); return; }
    if (!content) return;
    if (content.startsWith('!')) { runtimeApi.composerError('子 Agent 续聊不支持 ! 命令；命令不会发送给模型'); return; }
    const sessionId = runtimeApi.agentDrilldown.parentSessionId;
    const childId = runtimeApi.agentDrilldown.childId;
    if (current?.session.id !== sessionId) return;
    if (runtimeApi.childFollowupRunning(sessionId, childId)) { runtimeApi.composerError('子 Agent 续聊正在进行中，请等待结束或先停止'); return; }
    if (!connectionUsable(connectionState)) { runtimeApi.composerError('Runtime 连接不可用，消息未发送；请重试连接'); return; }
    runtimeApi.composerError('');
    composerSubmitting = true;
    runtimeApi.controls();
    runtimeApi.noteChildPendingSubmission(sessionId, childId, content);
    try {
      await runtimeApi.deliver({
        type: 'submit_child_message',
        session_id: sessionId,
        child_id: childId,
        content,
      });
      // The command receipt is not acceptance: the draft stays until the
      // matching ChildInputAccepted event names this session and child.
    } catch (error) {
      runtimeApi.dropChildPendingSubmission(sessionId, childId, content);
      runtimeApi.composerError(error.message);
    } finally {
      composerSubmitting = false;
      runtimeApi.controls();
    }
    return;
  }
  // `!command` is direct user execution, never a model message. It is routed
  // before slash intent, so a command that happens to look like `/x` stays a
  // shell command.
  if (content.startsWith('!')) {
    const command = parseUserShellInput(content);
    if (!command) { runtimeApi.composerError('在 ! 后输入要执行的命令'); return; }
    await runtimeApi.submitUserShellCommand(content, command);
    return;
  }
  if (sideMode) {
    const rawValue = $('message').value;
    const plan = planMainForward(rawValue, {
      attachments: runtimeApi.attachments().length,
      uploadPending: runtimeApi.uploadPending(),
    });
    if (plan) {
      if (plan.action === 'reject') {
        runtimeApi.composerError(plan.message);
        return;
      }
      await sideParentUi.submit(plan, rawValue);
      return;
    }
  }
  const intent = slashIntent(content, runtimeApi.commandCatalog());
  if (intent.kind === 'action') { runtimeApi.executeCommand(intent.id, intent.argument ?? ''); return; }
  if (intent.kind === 'goal') { runtimeApi.executeCommand('goal', intent.content); return; }
  if (intent.kind === 'blocked') { runtimeApi.composerError(intent.reason); return; }
  if (botNav.needsRecipient()) { botNav.pickRecipient(); return; }
  const refs = runtimeApi.attachments().filter(item => item.status === 'ready').map(item => item.attachment);
  if (!connectionUsable(connectionState)) { runtimeApi.composerError('Runtime 连接不可用，消息未发送；请重试连接'); return; }
  if ((!content && !refs.length) || loading || uncertain || runtimeApi.uploadPending()) return;
  const unsupported = attachmentSubmissionError(refs);
  if (unsupported) { runtimeApi.composerError(unsupported); return; }
  runtimeApi.composerError('');
  const sourceDraft = runtimeApi.draftKey();
  const sourceWorkspace = selection?.id;
  const sameDraftOwner = () => runtimeApi.draftKey() === sourceDraft && selection?.id === sourceWorkspace;
  // Reserve the send before credentials or provider settings cross IPC.
  composerSubmitting = true;
  runtimeApi.controls();
  try {
    if (!current) await runtimeApi.ensureProviderState();
    if (!current && runtimeApi.providerConfigurationBlocksStart()) { runtimeApi.composerError(runtimeApi.providerSetupMessage()); return; }
    if (!sameDraftOwner() || botNav.needsRecipient()) return;
    // Review before anything leaves the client. A scan that has not finished
    // is awaited for the exact text taken from the composer.
    const secretScan = content ? await scanForSubmit(content) : null;
    if (!sameDraftOwner() || botNav.needsRecipient()) return;
    if (secretScan?.findings?.length) {
      const running = ['running', 'waiting_user'].includes(current?.status);
      const steer = running && !!content && (complement ? runtimeApi.settings.busySend !== 'steer' : runtimeApi.settings.busySend === 'steer');
      if (running && !steer) { runtimeApi.composerError('回合仍在运行：排队发送不支持凭据接管；请选择插话发送或等待回合结束'); return; }
      runtimeApi.openSecretReview({ original: content, refs, scan: secretScan, complement });
      return;
    }
    await runtimeApi.action(async () => {
      if (!current) await runtimeApi.createTask();
      const sessionId = current.session.id;
      const running = ['running', 'waiting_user'].includes(current.status);
      const steer = running && !!content && (complement ? runtimeApi.settings.busySend !== 'steer' : runtimeApi.settings.busySend === 'steer');
      if (running && !steer) {
        queuedMessages.push({ id: crypto.randomUUID(), sessionId, content, attachments: refs });
        const sent = new Set(refs.map(ref => ref.id));
        attachmentDrafts.set(runtimeApi.draftKey(), runtimeApi.attachments().filter(item => !sent.has(item.attachment?.id)));
        runtimeApi.renderAttachments();
        if ($('message').value.trim() === content) { $('message').value = ''; clearDraft(); resizeComposer(); }
        runtimeApi.renderComposerDocks();
        return;
      }
      if (steer) {
        await runtimeApi.deliver({ type: 'steer_current_turn', session_id: sessionId, content, attachments: refs });
        // A steer is queued for the running turn's next model call; no message
        // event acknowledges it immediately.
        toast('已插话：将在当前回合的下一次模型调用中送达', { tone: 'info', holdMs: 2800 });
        // The pictures traveled with the steer, so they leave the draft with
        // the text that carried them.
        const sent = new Set(refs.map(ref => ref.id));
        attachmentDrafts.set(runtimeApi.draftKey(), runtimeApi.attachments().filter(item => !sent.has(item.attachment?.id)));
        runtimeApi.renderAttachments();
        if (current?.session.id === sessionId && $('message').value.trim() === content) {
          $('message').value = '';
          clearDraft();
          resizeComposer();
        }
      } else {
        await runtimeApi.deliver({ type: 'submit_message', session_id: sessionId, content, attachments: refs });
        if (current?.session.id === sessionId) pendingSubmit = true;
      }
      if (current?.session.id === sessionId) void runtimeApi.refreshMetadata().catch(error => runtimeApi.showError(error.message));
    }, { onError: runtimeApi.composerError, clearGlobal: false });
  } catch (error) {
    runtimeApi.composerError(error.message);
  } finally {
    composerSubmitting = false;
    runtimeApi.controls();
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
      runtimeApi.rightbarWidth = Math.max(300, Math.min(Math.round(innerWidth * 0.7), startWidth + (startX - moveEvent.clientX)));
      runtimeApi.layout();
      runtimeApi.renderRightbar();
    };
    const up = () => {
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', up);
      handle.removeEventListener('pointercancel', up);
      document.body.classList.remove('resizing-right');
      runtimeApi.persistRightbar();
      runtimeApi.renderRightbar();
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', up, { once: true });
    handle.addEventListener('pointercancel', up, { once: true });
  });
  handle.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
    event.preventDefault();
    const base = runtimeApi.rightbarWidth ?? $('rightbar').getBoundingClientRect().width;
    runtimeApi.rightbarWidth = Math.max(300, Math.min(Math.round(innerWidth * 0.7), base + (event.key === 'ArrowLeft' ? 20 : -20)));
    runtimeApi.persistRightbar();
    runtimeApi.layout();
    runtimeApi.renderRightbar();
  });
}

try {
  wideSidebarCollapsed = localStorage.getItem('codeleveler.sidebar.collapsed') === 'true';
} catch { /* optional */ }
window.addEventListener('pagehide', () => runtimeApi.sideChats?.dispose());
if (sideMode) {
  window.addEventListener('pagehide', () => sideParentUi.dispose());
}

async function startSideChat() {
  try {
    runtimeApi.controls();
    const boot = await api.sideBootstrap();
    const session = boot?.session;
    const source_id = boot?.source_id;
    if (!session?.id || !source_id) throw new Error('旁问会话不可用');
    draftsKey = sideDraftsKey(source_id, session.id);
    loadDrafts();
    if (legacyDrafts.size) void migrateLegacyDrafts();
    await runtimeApi.openTask({ id: session.id, source_id, primary_workspace: session.repository }, { restoring: true });
    if (current?.session?.id !== session.id || currentSource !== source_id) throw new Error('旁问会话未绑定到当前会话');
    sideReady = true;
    runtimeApi.controls();
    saveDrafts();
    if (typeof api.onParentStatus === 'function') {
      sideParentUi.subscribeParentStatus(handler => api.onParentStatus(handler));
    }
    sideParentUi.paint();
    if (typeof api.notifyReady === 'function') api.notifyReady();
  } catch (error) {
    sideReady = false;
    runtimeApi.controls();
    runtimeApi.showError(error?.message ?? '旁问会话启动失败');
  }
}

boot();
if (sideMode) {
  startSideChat();
} else {
  runtimeApi.loadRightbar('new-session');
  runtimeApi.render();
  runtimeApi.refreshTasks().then(async () => {
    runtimeApi.render();
    if (current) return;
    try {
      const remembered = await api.lastSession?.();
      const matches = remembered ? tasks.filter(item => item.id === remembered) : [];
      if (matches.length === 1 && !current && !openingTask) await runtimeApi.openTask(matches[0], { restoring: true });
    } catch { /* remembered session may no longer exist */ }
  }).catch(error => runtimeApi.showError(error.message)).finally(() => {
    // Accept quotations after the restored conversation has populated its draft.
    api.onMindspaceQuestion?.(receiveMindspaceQuestion).catch(() => runtimeApi.showError('知识空间提问入口暂不可用。'));
  });
}
