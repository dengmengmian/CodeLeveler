// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: rightbar.
// Factory with explicit live-binding accessors passed through `deps`.
import { connectionUsable } from './connection-state.mjs';
import { workspaceReference, workspaceSearch, workspaceChange } from './workspace.mjs';
import { DesktopTerminals } from './terminal.mjs';
import { summaryPresentation, summaryIndicator } from './summary.mjs';
import { createSummaryView } from './summary-view.mjs';
import { createSideChats } from './side-chat.mjs';
import {
  taskDisplayStatus, safeToolPatch, browserChrome, browserSurfaceBounds, childConversationState, confirmedChangeFiles, sideQuestionOwner,
  sideQuestionQuote, sideQuestionHistory, sideQuestionHistoryEntry, sideQuestionParentAction, sideQuestionMatches, sideQuestionChatTab,
  sideQuestionFindTab, sideQuestionExistingTab, sideQuestionPersistableTab, turnDelivery,
} from './presentation.mjs';
import { commandEnvelope, beginDiffQuery, expireDiffQuery, sessionModelState } from './state.mjs';
import { fileIcon } from './icons.mjs';
import { el, iconNode, iconButton, toast, openMenu, closePopover, copyText, wireTabs } from './ui.mjs';
export function createRightbarModule(deps) {
/* ---------------------------------------------------------------- rightbar */

const RIGHT_KEY = 'codeleveler.rightbar.v1';
let rightbarOpen = false;
let rightbarExpanded = false;
let rightbarWidth = null;
let rightbarSessionKey = null;
let rightbarSource = null;
const searches = new Map();
let rightbarTabs = {};
const tabStripObservers = [];
let rightbarPanes = [{ id: 'pane1', tabs: [], activeId: null }];
let rightbarActivePane = 'pane1';
let rightbarSeq = 1;
let rightbarVisitOrder = [];
const sideQuestionQuotes = new Map();
function sideQuestionOwnerNow() {
  return sideQuestionOwner(deps.current?.session?.id, deps.currentSource);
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
  const pageOpen = !deps.$('entry-page').hidden;
  for (const tab of Object.values(rightbarTabs)) {
    if (tab.kind !== 'side-question') continue;
    if (!owner || pageOpen || !sideQuestionMatches(tab, owner)) releaseSideQuestionTab(tab);
  }
}
function sideQuestionCreateTab(owner, { title, quote = '', sideId, ownerSource, replaceTab = null } = {}) {
  if (deps.sideMode || !owner) return null;
  const source = typeof ownerSource === 'string' ? ownerSource : owner.source;
  const nextTitle = typeof title === 'string' && title ? title : '侧边聊天';
  const active = activePane();
  const activeTab = active?.activeId ? rightbarTabs[active.activeId] : null;
  const replace = replaceTab ?? activeTab;
  const reuse = replace && rightbarTabs[replace.id] === replace && isBlankTab(replace)
    ? replace : null;
  let tab;
  if (reuse) {
    tab = reuse;
    searches.get(tab)?.cancel();
    searches.delete(tab);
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
  persistRightbar();
  renderRightbar();
  deps.layout();
  return tab;
}
async function openSideQuestionTab(message = null, { replaceTab = null } = {}) {
  if (deps.sideMode) return null;
  const owner = sideQuestionOwnerNow();
  if (!owner) { toast('请先打开一个会话', { tone: 'warning' }); return null; }
  const quote = message ? sideQuestionQuote(message) : null;
  ensureRightbarSession();
  const tab = sideQuestionCreateTab(owner, { quote: quote?.text ?? '', replaceTab });
  if (tab) {
    if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
    focusSideChat(tab);
  }
  return tab;
}
function focusSideChat(tab) {
  if (!tab || !sideChats) return false;
  const chatTab = sideQuestionChatTabFor(tab);
  return sideChats.requestFocus(
    chatTab,
    () => rightbarOpen && activePane()?.activeId === tab.id && !document.querySelector('dialog[open]'),
  );
}
function openSideChat() {
  if (deps.sideMode) return null;
  const owner = sideQuestionOwnerNow();
  if (!owner) { toast('请先打开一个会话', { tone: 'warning' }); return null; }
  ensureRightbarSession();
  const ordered = [];
  const add = id => {
    const candidate = rightbarTabs[id];
    if (candidate && !ordered.includes(candidate)) ordered.push(candidate);
  };
  const active = activePane();
  if (active?.activeId) add(active.activeId);
  for (const id of rightbarVisitOrder) add(id);
  for (const tab of Object.values(rightbarTabs)) if (!ordered.includes(tab)) ordered.push(tab);
  const existing = sideQuestionExistingTab(ordered, owner, active?.activeId ?? null);
  if (existing) {
    const pane = rightbarPanes.find(candidate => candidate.tabs.includes(existing.id));
    const floating = rightbarFloats.find(item => item.tabId === existing.id);
    if (pane) {
      pane.activeId = existing.id;
      rightbarActivePane = pane.id;
    } else if (floating) {
      floating.z = Math.max(1, ...rightbarFloats.map(item => item.z ?? 1)) + 1;
    } else {
      const target = ensureDockPane();
      target.tabs.push(existing.id);
      target.activeId = existing.id;
      rightbarActivePane = target.id;
    }
    noteTabVisit(existing.id);
    rightbarOpen = true;
    if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
    persistRightbar();
    renderRightbar();
    focusSideChat(existing);
    return existing;
  }
  const tab = sideQuestionCreateTab(owner, {});
  if (tab) focusSideChat(tab);
  return tab;
}
function sideQuestionOpenHistory(entry, pane = null) {
  if (deps.sideMode) return null;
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
    title: entry.title || '侧边聊天',
    sideId: entry.sideId,
    ownerSource: entry.sourceId || owner.source,
  });
}
function openBlankTab(pane = null) {
  const target = pane ?? ensureDockPane();
  const existing = target.tabs.map(id => rightbarTabs[id]).find(isBlankTab);
  const tab = existing ?? newTabRecord('new-tab');
  if (!existing) {
    rightbarTabs[tab.id] = tab;
    target.tabs.push(tab.id);
  }
  target.activeId = tab.id;
  rightbarActivePane = target.id;
  noteTabVisit(tab.id);
  rightbarOpen = true;
  persistRightbar();
  renderRightbar();
  searches.get(tab)?.input.focus({ preventScroll: true });
  return tab;
}
async function openSideQuestionMenu(anchor, pane = null) {
  if (deps.sideMode) return;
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
      label: '新建侧边聊天',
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
    ...(entries.length ? [{ divider: true }, { heading: '侧边聊天历史' }] : []),
    ...entries.map(entry => ({
      label: entry.title || '侧边聊天',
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
  const identity = deps.current?.session?.identity;
  const botId = identity?.kind === 'bot' && typeof identity.id === 'string' && identity.id.trim()
    ? identity.id
    : deps.current?.session?.id ? deps.botNav.sessionOwner(deps.current.session.id)?.id ?? null : null;
  return {
    parentId: deps.current?.session?.id ?? '',
    sourceId: deps.currentSource ?? '',
    botId,
    messages: deps.current?.messages ?? [],
    status: deps.current?.status,
    plan: deps.current?.plan,
    model: deps.current ? sessionModelState(deps.current.session).configured : null,
    workspace: deps.current?.session.repository ?? null,
    mode: deps.current?.session.mode,
    models: deps.current?.session.available_models ?? [],
    managed: !!deps.current?.session.execution_workspace,
  };
}
const sendToParent = async (tab, text) => {
  if (!tab || !sideQuestionMatches(tab, sideQuestionOwnerNow())) {
    throw new Error('侧边聊天不属于当前主会话，已拒绝发送到目标会话');
  }
  const owner = sideQuestionOwnerNow();
  if (!owner) {
    throw new Error('侧边聊天不属于当前主会话，已拒绝发送到目标会话');
  }
  if (!deps.current || deps.current.session.id !== owner.sessionId || (deps.currentSource ?? '') !== owner.source) {
    throw new Error('侧边聊天不属于当前主会话，已拒绝发送到目标会话');
  }
  const content = String(text ?? '').trim();
  if (!content) throw new Error('请输入要发送到主会话的内容');
  const running = ['running', 'waiting_user'].includes(deps.current.status);
  const command = sideQuestionParentAction(tab, owner, content, running);
  if (!command) throw new Error('侧边聊天不属于当前主会话，已拒绝发送到目标会话');
  // Scan the exact payload handed to the parent, including any source title
  // prefix, so sensitive content outside the raw user text cannot bypass it.
  const outgoing = typeof command.content === 'string' ? command.content : '';
  if (!outgoing) throw new Error('发送到主会话的内容无效');
  let scan;
  try {
    scan = await deps.api.scanSecrets(outgoing);
  } catch (error) {
    throw new Error(`凭据扫描失败，内容未发送：${error?.message ?? '未知错误'}`);
  }
  if (!Array.isArray(scan?.findings)) {
    throw new Error('凭据扫描结果无效，内容未发送');
  }
  if (scan.findings.length) {
    throw new Error('内容包含疑似凭据，已拒绝发送到主会话；请移除凭据后重试');
  }
  const ownerAfter = sideQuestionOwnerNow();
  if (!ownerAfter || !sideQuestionMatches(tab, ownerAfter)
    || !deps.current || deps.current.session.id !== owner.sessionId || (deps.currentSource ?? '') !== owner.source) {
    throw new Error('主会话已切换，拒绝跨会话发送');
  }
  if (!connectionUsable(deps.connectionState)) {
    throw new Error('Runtime 连接不可用，内容未发送；请重试连接');
  }
  let result;
  try {
    result = await deps.api.deliver(commandEnvelope(ownerAfter.sessionId, command, deps.current.session.last_sequence ?? 0));
  } catch (error) {
    const failure = new Error(`发送到主会话失败：${error?.message ?? '未知错误'}`);
    if (typeof error?.kind === 'string' && error.kind) failure.kind = error.kind;
    throw failure;
  }
  if (!result?.ok) {
    const failure = new Error(`发送到主会话失败：${result?.error?.message ?? 'Runtime 未接受'}`);
    if (typeof result?.error?.kind === 'string' && result.error.kind) failure.kind = result.error.kind;
    throw failure;
  }
  return result;
};
const sideChats = deps.sideMode ? null : createSideChats({
  api: deps.api,
  parent: () => sideQuestionParent(),
  persist: sideQuestionPersist,
  sendToParent: sendToParent,
  report: sideQuestionReport,
});
let browserData = { tabs: [], selectedId: null };
let lastSurface = null;
let paneShare = 0.5;
let rightbarFloats = [];
const summaryView = createSummaryView(deps, { openRightbarTab, openAgentDrilldown, openPreviewForPath, afterSummaryNavigation });
let summaryMode = 'none';
let summaryOwner = null;
let summaryPreference;
let summaryMeaningful = false;
let summaryTemporary = false;
let summaryScroll = 0;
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
  if (!agentDrilldown || !deps.current || agentDrilldown.parentSessionId !== deps.current.session.id) return deps.current;
  if (childTranscriptCache
    && childTranscriptCache.history === agentDrilldown.history
    && childTranscriptCache.childId === agentDrilldown.childId
    && childTranscriptCache.sessionId === deps.current.session.id
    && childTranscriptCache.loaded === agentDrilldown.historyLoaded) return childTranscriptCache.state;
  const state = childConversationState(agentDrilldown, deps.current);
  childTranscriptCache = {
    history: agentDrilldown.history,
    childId: agentDrilldown.childId,
    sessionId: deps.current.session.id,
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
  return !!child && !deps.childIsSettled(child);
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
    if (text && deps.$('message').value.trim() === text) {
      deps.$('message').value = '';
      deps.resizeComposer();
      deps.controls();
    }
  }
}

// Store only explicit intent. Workspace and viewport changes are transient.
function summaryKey() {
  return deps.current?.session?.id ? 'codeleveler.summary.v1:' + deps.draftKey() : null;
}

function syncSummaryOwner() {
  const key = summaryKey();
  if (key === summaryOwner) return;
  summaryOwner = key;
  summaryTemporary = false;
  summaryMeaningful = false;
  summaryScroll = 0;
  summaryPreference = undefined;
  if (!key) return;
  try {
    const saved = localStorage.getItem(key);
    if (saved === 'open' || saved === 'closed') summaryPreference = saved === 'open';
  } catch { /* Storage may be disabled in this profile. */ }
}

function nextSummaryMode(summaryOpen = summaryPreference) {
  if (!summaryOwner || deps.openingTask || !deps.$('entry-page').hidden || deps.isHome()) return 'none';
  const sidebarWidth = innerWidth < 1024 || deps.wideSidebarCollapsed ? 0 : 280;
  return summaryPresentation({
    summaryOpen,
    meaningful: summaryMeaningful,
    workspaceOpen: rightbarOpen,
    availableWidth: innerWidth - sidebarWidth - 16,
    previousMode: summaryMode,
    temporaryOpen: summaryTemporary,
    sideMode: deps.sideMode,
  });
}

function applySummaryMode(mode) {
  summaryMode = mode;
  if (mode !== 'float') summaryTemporary = false;
  const panel = deps.$('summary-panel');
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
  if (!deps.current) return { state: null, label: '打开会话摘要' };
  const cleared = deps.clearedJobsFor(deps.current.session?.id);
  return summaryIndicator({
    plan: deps.current.plan,
    session: { ...deps.current.session, status: taskDisplayStatus(deps.current) },
    children: deps.current.children ?? [],
    backgroundTasks: deps.current.backgroundTasks ?? [],
    settledBackgroundTasks: (deps.current.settledBackgroundTasks ?? []).filter(job => !cleared.has(job.task_id)),
  });
}

function updateSummaryButtons() {
  const button = deps.$('header-summary-toggle');
  if (!button) return;
  let dot = button.querySelector('.summary-state-dot');
  if (!dot) {
    dot = el('span', 'summary-state-dot');
    button.prepend(dot);
  }
  const indicator = currentSummaryIndicator();
  dot.dataset.state = indicator.state ?? '';
  dot.hidden = !indicator.state || (summaryMode !== 'none' && indicator.state === 'running');
  const visible = summaryMode !== 'none';
  button.setAttribute('aria-pressed', String(visible));
  button.setAttribute('aria-expanded', String(visible));
  button.dataset.tooltip = visible ? '收起会话摘要' : indicator.label;
  button.setAttribute('aria-label', visible ? '收起会话摘要' : indicator.label);
}

function closeTemporarySummary() {
  if (!summaryTemporary) return;
  summaryTemporary = false;
  renderSummary();
}

function afterSummaryNavigation() {
  if (summaryMode === 'float') closeTemporarySummary();
}

function workspaceTabLabel(tab) {
  if (tab.kind !== 'terminal' && tab.kind !== 'side-question') return tab.title;
  const peers = Object.values(rightbarTabs).filter(other => other.kind === tab.kind && other.title === tab.title);
  return peers.length > 1 ? tab.title + ' · ' + (peers.indexOf(tab) + 1) : tab.title;
}

function liveWorkspaceTerminals() {
  const session = deps.current?.session;
  if (!session || session.id !== rightbarSessionKey || (deps.currentSource ?? null) !== rightbarSource) return [];
  return Object.values(rightbarTabs)
    .filter(tab => tab.kind === 'terminal' && terminals.statusOf(tab, session) === 'running')
    .map(tab => ({ terminalId: tab.terminalId, title: tab.mode === 'user-shell' ? '交互命令' : workspaceTabLabel(tab) }));
}

function renderSummary() {
  const panel = deps.$('summary-panel');
  if (!panel || deps.sideMode) return;
  const priorMode = summaryMode;
  if (priorMode !== 'none') summaryScroll = panel.scrollTop;
  syncSummaryOwner();
  const liveTerminals = liveWorkspaceTerminals();
  if (!deps.openingTask && deps.current && document.body.classList.contains('blank-session') !== deps.isHome()) deps.renderHeader();
  const project = summaryOwner && !deps.openingTask && (summaryTemporary || (!rightbarOpen && summaryPreference !== false));
  const sections = project ? summaryView.sections(drilldownChild(), liveTerminals) : [];
  // A partial replay or a plan replacement during a turn is not a removal.
  if (project && (sections.length || !(deps.current?.historyPending || deps.current?.status === 'running'))) {
    summaryMeaningful = sections.length > 0;
  }
  const mode = nextSummaryMode();
  applySummaryMode(mode);
  if (mode !== priorMode) deps.renderGoalStatus();
  if (mode === 'none') {
    if (panel.childElementCount) panel.replaceChildren();
    if (mode !== priorMode) deps.layout();
    return;
  }
  const focus = panel.contains(document.activeElement) ? document.activeElement.dataset.summaryFocus : null;
  const head = el('div', 'summary-head');
  head.append(el('strong', 'summary-title', deps.botText('摘要', 'Summary')));
  const label = deps.botText('关闭会话摘要', 'Close summary');
  const close = iconButton('close', label, { size: 15, className: 'icon-button', tooltip: label });
  close.dataset.summaryFocus = 'close';
  close.addEventListener('click', toggleSummary);
  head.append(close);
  panel.replaceChildren(head);
  if (sections.length) summaryView.render(panel, sections);
  else panel.append(el('p', 'summary-empty', deps.botText('当前会话暂无摘要。', 'No summary yet.')));
  if (mode !== priorMode) deps.layout();
  panel.scrollTop = summaryScroll;
  if (focus) panel.querySelector(`[data-summary-focus="${CSS.escape(focus)}"]`)?.focus({ preventScroll: true });
}

function toggleSummary() {
  syncSummaryOwner();
  if (!summaryOwner || deps.openingTask || deps.sideMode || deps.isHome() || !deps.$('entry-page').hidden) return;
  const trigger = deps.$('header-summary-toggle');
  if (summaryMode === 'float') {
    closeTemporarySummary();
    trigger.focus({ preventScroll: true });
    return;
  }
  if (summaryMode === 'none' && nextSummaryMode(true) !== 'dock') {
    summaryTemporary = true;
    renderSummary();
    deps.$('summary-panel').querySelector('.summary-head button')?.focus({ preventScroll: true });
    return;
  }
  summaryPreference = summaryMode !== 'dock';
  try { localStorage.setItem(summaryOwner, summaryPreference ? 'open' : 'closed'); }
  catch { toast('无法保存摘要显示偏好', { tone: 'warning' }); }
  renderSummary();
  trigger.focus({ preventScroll: true });
}

function stashDrilldownDraft() {
  if (!agentDrilldown) return;
  agentDrilldownDrafts.set(
    drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId),
    deps.$('message').value,
  );
}

function restoreDrilldownDraft() {
  if (!agentDrilldown) return;
  deps.$('message').value = agentDrilldownDrafts.get(
    drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId),
  ) ?? '';
  deps.resizeComposer();
  deps.renderAttachments();
  deps.controls();
}

function requestChildHistory() {
  const state = agentDrilldown;
  if (!state || !deps.current?.session) return;
  childHistoryBuffers.delete(drilldownDraftKey(deps.current.session.id, state.childId));
  state.historyQueryId = crypto.randomUUID();
  state.historyError = null;
  deps.deliver({
    type: 'query_child_history',
    session_id: deps.current.session.id,
    child_id: state.childId,
    query_id: state.historyQueryId,
  }).catch(error => {
    if (agentDrilldown === state) {
      state.historyError = error.message;
      state.historyLoaded = true;
      deps.renderConversation();
      deps.controls();
    }
  });
}

function openAgentDrilldown(childOrId) {
  if (!deps.current?.session) return;
  const id = typeof childOrId === 'string' ? childOrId : childOrId?.id;
  if (!id) return;
  if (agentDrilldown && agentDrilldown.parentSessionId === deps.current.session.id) {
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
    deps.render();
    return;
  }
  deps.stashDraft();
  agentDrilldown = {
    parentSessionId: deps.current.session.id,
    parentSource: deps.currentSource,
    parentTitle: deps.current.session.title || deps.current.session.goal || '会话',
    childId: id,
    scroll: deps.$('conversation-scroll')?.scrollTop ?? 0,
    parentView: deps.activeView,
    history: [],
    historyLoaded: false,
    historyReadOnly: false,
    historyReason: '',
    historyError: null,
    historyQueryId: null,
  };
  if (deps.activeView !== 'chat') deps.activeView = 'chat';
  restoreDrilldownDraft();
  closePopover();
  requestChildHistory();
  deps.render();
}

function closeAgentDrilldown() {
  if (!agentDrilldown) return;
  stashDrilldownDraft();
  const saved = agentDrilldown;
  childHistoryBuffers.delete(drilldownDraftKey(saved.parentSessionId, saved.childId));
  agentDrilldown = null;
  if (deps.activeView !== 'chat') deps.activeView = 'chat';
  if (deps.current?.session) deps.$('message').value = deps.sessionDraft(deps.draftKey(), deps.current.session.id) ?? '';
  deps.render();
  deps.renderAttachments();
  deps.resizeComposer();
  const scroller = deps.$('conversation-scroll');
  if (scroller) scroller.scrollTop = saved.scroll ?? 0;
  deps.$('message')?.focus({ preventScroll: true });
}

function clearAgentDrilldown() {
  if (agentDrilldown) childHistoryBuffers.delete(drilldownDraftKey(agentDrilldown.parentSessionId, agentDrilldown.childId));
  agentDrilldown = null;
  deps.$('message').disabled = false;
  deps.$('message').placeholder = '描述任务，/ 调用指令';
  deps.renderAttachments();
}

function drilldownChild() {
  if (!agentDrilldown || !deps.current) return null;
  return (deps.current.children ?? []).find(child => child.id === agentDrilldown.childId) ?? null;
}

// Keep legacy session keys readable. A copied SessionId owned by another
// source receives a disjoint key and cannot attach to the first one's tabs.
function layoutKey(saved, id, source) {
  const other = JSON.stringify([source, id]);
  if (Object.hasOwn(saved?.bySession ?? {}, other)) return other;
  const layout = saved?.bySession?.[id];
  return layout && Object.hasOwn(layout, 'source') && layout.source !== source ? other : id;
}

function readLayouts() {
  try {
    const saved = JSON.parse(localStorage.getItem(RIGHT_KEY) || '{}');
    if (saved?.bySession && typeof saved.bySession === 'object' && !Array.isArray(saved.bySession)) return saved;
  } catch { /* Ignore malformed optional preferences. */ }
  return { bySession: {} };
}

function tabReference(tab) {
  return tab.kind === 'side-question' ? sideQuestionPersistableTab(tab) : workspaceReference(tab);
}

function dropWorkspace(task) {
  const saved = readLayouts();
  const key = layoutKey(saved, task.id, task.source_id ?? null);
  const owner = rightbarSessionKey === task.id && rightbarSource === (task.source_id ?? null);
  const records = owner ? rightbarTabs : saved.bySession[key]?.tabs ?? {};
  for (const tab of Object.values(records)) {
    closeNativeBrowserTab(tab);
    if (tab.kind === 'terminal') void terminals.close(tab, task.id).catch(error => {
      toast(error.message, { tone: 'warning' });
    });
  }
  if (owner) rightbarSessionKey = null;
  fileTreeStates.delete(JSON.stringify([task.source_id ?? null, task.id]));
  delete saved.bySession[key];
  try { localStorage.setItem(RIGHT_KEY, JSON.stringify(saved)); }
  catch { toast('无法清理工作区布局', { tone: 'warning' }); }
}

function loadRightbar(sessionKey) {
  if (deps.sideMode) return;
  for (const tab of Object.values(rightbarTabs)) releaseSideQuestionTab(tab);
  for (const search of searches.values()) search.cancel();
  searches.clear();
  rightbarSessionKey = sessionKey;
  rightbarSource = deps.currentSource ?? null;
  const saved = readLayouts();
  const layout = saved.bySession[layoutKey(saved, sessionKey, rightbarSource)];
  rightbarWidth = Number.isSafeInteger(layout?.width) && layout.width >= 300 ? layout.width : null;
  rightbarOpen = layout?.open === true;
  const savedOrder = [];
  if (layout && Array.isArray(layout.panes)) {
    rightbarPanes = layout.panes.map(pane => ({ id: pane.id, tabs: [...(pane.tabs ?? [])], activeId: pane.activeId ?? null }));
    rightbarTabs = Object.fromEntries(Object.entries(layout.tabs ?? {})
      .filter(([id, tab]) => tab?.id === id && Object.hasOwn(TAB_TITLES, tab.kind))
      .map(([id, tab]) => [id, tabReference(tab)]));
    rightbarActivePane = layout.activePane && rightbarPanes.some(pane => pane.id === layout.activePane) ? layout.activePane : (rightbarPanes[0]?.id ?? 'pane1');
    rightbarSeq = Number(layout.seq) || 1;
    rightbarExpanded = !!layout.expanded;
    paneShare = Number(layout.paneShare) >= .2 && Number(layout.paneShare) <= .8 ? Number(layout.paneShare) : .5;
    rightbarFloats = Array.isArray(layout.floats) ? layout.floats.filter(f => rightbarTabs[f.tabId]) : [];
    if (Array.isArray(layout.visitOrder)) savedOrder.push(...layout.visitOrder.filter(id => typeof id === 'string'));
  } else {
    const tab = newTabRecord('new-tab');
    rightbarPanes = [{ id: 'pane1', tabs: [tab.id], activeId: tab.id }];
    rightbarTabs = { [tab.id]: tab };
    rightbarActivePane = 'pane1';
    rightbarExpanded = false;
    rightbarFloats = [];
    savedOrder.push(tab.id);
  }
  const singleton = new Set(['files', 'changes', 'subagent', 'bot-tasks', 'background']);
  const sideOwner = sideQuestionOwnerNow();
  // A layout saved before a surface was removed must not resurrect it.
  for (const [id, tab] of Object.entries(rightbarTabs)) {
    if (!TAB_TITLES[tab.kind]) delete rightbarTabs[id];
    if (tab.kind === 'terminal' && tab.mode !== 'user-shell') {
      if (!tab.terminalId) delete rightbarTabs[id];
      else tab.restored = true;
    }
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
  const saved = readLayouts();
  const tabs = Object.fromEntries(Object.entries(rightbarTabs).map(([id, tab]) => [id, tabReference(tab)]));
  saved.bySession[layoutKey(saved, rightbarSessionKey, rightbarSource)] = {
    open: rightbarOpen, source: rightbarSource, width: rightbarWidth,
    panes: rightbarPanes, tabs, activePane: rightbarActivePane,
    seq: rightbarSeq, expanded: rightbarExpanded, paneShare, floats: rightbarFloats,
    visitOrder: rightbarVisitOrder,
  };
  try { localStorage.setItem(RIGHT_KEY, JSON.stringify(saved)); } catch { /* optional */ }
}

function tabIcon(tab) {
  if (tab.kind === 'preview' && tab.path) return fileIcon(tab.path);
  const glyph = iconNode(deps.TAB_ICON[tab.kind] ?? 'file', { size: tab.kind === 'browser' ? 14 : 16, className: 'tab-icon' });
  return glyph;
}

function changesTabTitle() {
  return '工作区变更';
}

const TAB_TITLES = {
  start: '新标签页', 'new-tab': '新标签页', files: '文件', terminal: '终端', browser: '浏览器', changes: '变更', 'bot-tasks': '任务',
  preview: '预览', subagent: '协作分工', background: '后台任务', review: '审查', 'tool-output': '完整输出',
  'side-question': '侧边聊天',
};

function tabTitle(kind, extra = {}) {
  return extra.title ?? TAB_TITLES[kind] ?? kind;
}

function newTabRecord(kind, extra = {}) {
  const id = `tab${rightbarSeq++}`;
  return { id, kind, title: tabTitle(kind, extra), ...extra };
}

function ensureRightbarSession() {
  const key = deps.current?.session.id ?? 'new-session';
  if (key !== rightbarSessionKey || (deps.currentSource ?? null) !== rightbarSource) loadRightbar(key);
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
  if (kind === 'changes' && !confirmed && !deps.hasWorkspace()) { toast('当前会话没有工作区', { tone: 'warning' }); return null; }
  if (kind === 'terminal' && extra.mode !== 'user-shell' && !deps.hasWorkspace()) {
    toast('终端需要项目工作区', { tone: 'warning' });
    return null;
  }
  const pane = ensureDockPane();
  const reusable = kind === 'terminal'
    ? extra.terminalId
      ? Object.values(rightbarTabs).find(tab => tab.kind === kind && tab.terminalId === extra.terminalId)
      : extra.reuse ? rightbarVisitOrder.map(id => rightbarTabs[id]).find(tab =>
        tab?.kind === kind && tab.mode !== 'user-shell' && ['running', 'starting'].includes(terminals.statusOf(tab, deps.current.session))) : null
    : kind === 'preview'
    ? Object.values(rightbarTabs).find(tab => tab.kind === 'preview' && tab.path === extra.path)
    : kind === 'tool-output'
      ? Object.values(rightbarTabs).find(tab => tab.kind === 'tool-output' && tab.callId === extra.callId)
      : kind === 'review'
        ? Object.values(rightbarTabs).find(tab => tab.kind === 'review' && tab.reviewId === extra.reviewId)
        : ['files', 'changes', 'subagent', 'bot-tasks', 'background'].includes(kind)
          ? Object.values(rightbarTabs).find(tab => tab.kind === kind) : null;
  if (kind === 'terminal' && extra.terminalId && !reusable) {
    toast('此终端已关闭', { tone: 'warning' });
    return null;
  }
  const tab = reusable ?? newTabRecord(kind, extra);
  if (kind === 'bot-tasks') Object.assign(tab, extra);
  if (kind === 'background') {
    tab.filter = extra.filter ?? tab.filter ?? 'all';
    tab.taskId = extra.taskId ?? null;
  }
  if (kind === 'changes') {
    tab.workerSessionId = extra.workerSessionId ?? null;
    tab.workerFile = extra.workerFile ?? null;
    tab.sessionChanges = confirmed && extra.sessionChanges === true;
    const previous = { source: tab.source ?? 'workspace', toolIds: JSON.stringify(tab.toolIds ?? []) };
    if (confirmed) {
      tab.source = 'confirmed';
      tab.toolIds = tab.sessionChanges ? [] : [...new Set(extra.toolIds ?? [])];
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
  if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
  persistRightbar();
  renderRightbar();
  deps.layout();
  if (kind === 'terminal' && reusable) terminals.focus(tab, deps.current.session);
  if (kind === 'changes' && tab.source !== 'confirmed' && !tab.workerSessionId) requestDiff();
  return tab;
}

function openRightbar(kind = null) {
  ensureRightbarSession();
  if (kind) { openRightbarTab(kind); return; }
  if (!rightbarPanes.some(pane => pane.tabs.length)) {
    const pane = ensureDockPane();
    const tab = newTabRecord('new-tab');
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
  deps.layout();
}
function closeRightbar() {
  summaryTemporary = false;
  sideChats?.cancelFocus();
  rightbarOpen = false;
  rightbarExpanded = false;
  persistRightbar();
  renderRightbar();
  deps.layout();
  scheduleBrowserSurface();
}
// An empty split pane disappears. The last dock pane keeps its launcher.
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
  deps.toolOutputViews.delete(tabId);
  if (pane.activeId === tabId) pane.activeId = nextVisitedTab(pane, tabId);
  if (!pane.tabs.length) {
    if (rightbarPanes.length > 1) {
      rightbarPanes = rightbarPanes.filter(item => item !== pane);
      if (!rightbarPanes.some(item => item.id === rightbarActivePane)) rightbarActivePane = rightbarPanes[0].id;
    } else {
      const replacement = newTabRecord('new-tab');
      rightbarTabs[replacement.id] = replacement;
      pane.tabs.push(replacement.id);
      pane.activeId = replacement.id;
      noteTabVisit(replacement.id);
    }
  }
  normalizePanes();
  persistRightbar();
  renderRightbar();
  if (keyboard && rightbarOpen) deps.$('right-panes').querySelector('.pane-tab[aria-selected="true"]')?.focus({ preventScroll: true });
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
      const tab = newTabRecord('new-tab');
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
  deps.layout();
  persistRightbar();
  renderRightbar();
}

function renderRightbar() {
  if (deps.sideMode) return;
  ensureRightbarSession();
  const bar = deps.$('rightbar');
  const overlay = document.body.classList.contains('rightbar-overlay');
  document.body.classList.toggle('rightbar-open', rightbarOpen);
  document.body.classList.toggle('rightbar-expanded', rightbarOpen && rightbarExpanded);
  bar.hidden = !rightbarOpen;
  deps.$('right-resize').hidden = !rightbarOpen || overlay || rightbarExpanded;
  renderSummary();
  updateRightbarButtons();
  const container = deps.$('right-panes');
  const focusedSearch = document.activeElement?.closest?.('.workspace-search') ? document.activeElement : null;
  for (const [tab, search] of searches) {
    if (rightbarTabs[tab.id] !== tab || !isBlankTab(tab)) {
      search.cancel();
      searches.delete(tab);
    }
  }
  for (const ro of tabStripObservers) ro.disconnect();
  tabStripObservers.length = 0;
  if (!rightbarOpen) {
    container.replaceChildren();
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
      const label = workspaceTabLabel(tab);
      button.title = tab.kind === 'preview' ? tab.path : label;
      const closable = canCloseTab(pane, tabId);
      button.append(tabIcon(tab), el('span', 'tab-title', label));
      if (closable) {
        const close = el('button', 'tab-close');
        close.type = 'button';
        close.setAttribute('aria-label', `关闭 ${label}`);
        close.append(iconNode('close', { size: 14 }));
        close.addEventListener('click', event => { event.stopPropagation(); closeTab(pane, tabId, event.detail === 0); });
        button.append(close);
      }
      button.addEventListener('click', () => {
        const focused = document.activeElement === button;
        if (tab.kind !== 'side-question') sideChats?.cancelFocus();
        pane.activeId = tabId;
        rightbarActivePane = pane.id;
        noteTabVisit(tabId);
        persistRightbar();
        renderRightbar();
        void selectBrowserTab(rightbarTabs[tabId]);
        // Keyboard activation re-renders the strip; keep focus on the new tab
        // so arrow keys continue from the selected tab.
        if (focused) document.querySelector(`#right-panes .pane-tab[data-tab-id="${tabId}"]`)?.focus({ preventScroll: true });
      });
      button.addEventListener('keydown', event => {
        if (event.target !== button) return;
        if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); button.click(); return; }
        if (event.key === 'Delete' || event.key === 'Backspace') { event.preventDefault(); closeTab(pane, tabId, true); return; }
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
    const revealActive = () => items.querySelector('.pane-tab[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    requestAnimationFrame(revealActive);
    if (typeof ResizeObserver === 'function') {
      const ro = new ResizeObserver(revealActive);
      ro.observe(items);
      tabStripObservers.push(ro);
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
    // Each pane is its own tablist. Anchor wireTabs on the pane's active tab,
    // then keep the rendered aria-selected state (inactive panes mark none).
    const activeButton = pane.activeId ? items.querySelector(`.pane-tab[data-tab-id="${pane.activeId}"]`) : null;
    const renderedSelected = activeButton?.getAttribute('aria-selected');
    activeButton?.setAttribute('aria-selected', 'true');
    wireTabs(strip);
    if (activeButton && renderedSelected !== null) activeButton.setAttribute('aria-selected', renderedSelected);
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
  if (focusedSearch?.isConnected) focusedSearch.focus({ preventScroll: true });
  deps.updateBackgroundClock();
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
    head.append(tabIcon(tab), el('span', 'float-title', workspaceTabLabel(tab)));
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
    const button = deps.$(id);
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
  deps.$('floating-right-toggle').hidden = !deps.isHome() || !deps.$('entry-page').hidden || rightbarOpen;
}

function renderTabView(tab, pane) {
  if (tab.kind === 'start' || tab.kind === 'new-tab') return startView(tab);
  if (tab.kind === 'bot-tasks') return deps.botTasks.view(tab);
  if (tab.kind === 'files') return filesView(tab);
  if (tab.kind === 'terminal') return terminalView(tab);
  if (tab.kind === 'browser') return browserView(tab, pane);
  if (tab.kind === 'changes') return changesView(tab);
  if (tab.kind === 'preview') return deps.previewView(tab);
  if (tab.kind === 'tool-output') return deps.toolOutputView(tab);
  if (tab.kind === 'subagent') return deps.subagentView();
  if (tab.kind === 'background') return deps.backgroundTasksView(tab);
  if (tab.kind === 'review') return deps.reviewDetailView(tab);
  if (tab.kind === 'side-question') return sideQuestionView(tab);
  return startView();
}

function startView(tab = null) {
  const guide = el('div', 'start-guide');

  const cards = el('div', 'start-cards');
  const card = (icon, tone, title, description, shortcut, onClick, unavailable = null) => {
    const button = el('button', 'start-card');
    button.type = 'button';
    if (unavailable) {
      button.disabled = true;
      button.title = unavailable;
      button.setAttribute('aria-disabled', 'true');
    }
    if (shortcut) {
      button.setAttribute('aria-keyshortcuts', shortcut === '⌘ P' ? 'Meta+P' : shortcut === '⌃ `' ? 'Control+`' : 'Meta+T');
    }
    const iconWrap = el('span', `start-card-icon ${tone}`);
    iconWrap.append(iconNode(icon, { size: 26 }));
    button.title = unavailable ?? description;
    if (tone === 'terminal') button.setAttribute('aria-label', description);
    button.append(iconWrap, el('span', 'start-card-title', title));
    button.addEventListener('click', event => {
      if (unavailable) { event?.preventDefault?.(); return; }
      onClick(event);
    });
    return button;
  };
  const openSideChat = () => {
    if (isBlankTab(tab)) { void openSideQuestionTab(null, { replaceTab: tab }); return; }
    else { void openSideQuestionTab(); }
  };
  const workspace = !!deps.sessionFileRoot(deps.current?.session);
  const terminalUnavailable = deps.hasWorkspace() ? null : '终端需要项目工作区';
  cards.append(card('chat', 'chat', '侧边聊天', '输入 /btw 快速打开', null, openSideChat, deps.current ? null : '请先打开会话'));
  cards.append(card('diff', 'changes', '变更', '查看工作区变更', null, () => openRightbarTab('changes'), deps.hasWorkspace() ? null : '当前会话没有项目工作区'));
  cards.append(card('terminal', 'terminal', '终端', '新建终端', '⌃ `', () => openRightbarTab('terminal'), terminalUnavailable));
  cards.append(card('globe', 'globe', '页面', '打开浏览器', '⌘ T', () => openRightbarTab('browser')));
  if (!searches.has(tab)) {
    searches.set(tab, workspaceSearch({
      sessionId: workspace ? deps.current?.session.id : null,
      filesList: request => deps.api.filesList(request),
      active: () => tab && rightbarTabs[tab.id] === tab && isBlankTab(tab),
      browse: () => openRightbarTab('files'),
      openFile: path => openPreviewForPath(path),
      openPage: async url => {
        const page = openRightbarTab('browser');
        if (page && await ensureBrowserTab(page)) await browserCommand('navigate', { url }, page);
      },
    }));
  }
  guide.append(searches.get(tab).node, cards);
  return guide;
}

const fileTreeStates = new Map();

function filesStateFor(session) {
  const key = JSON.stringify([rightbarSource, session.id]);
  const fileRoot = deps.sessionFileRoot(session);
  let state = fileTreeStates.get(key);
  if (!state || state.root !== fileRoot) {
    state = {
      sessionId: session.id,
      root: fileRoot,
      status: 'idle',
      entries: new Map(),
      expanded: new Set(),
      loading: new Set(),
      errors: new Map(),
    };
    fileTreeStates.set(key, state);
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
    if (!session || session.id !== rightbarSessionKey || rightbarSource !== (deps.currentSource ?? null)) return;
    const tabs = rightbarTabs;
    const state = fileTreeStates.get(JSON.stringify([rightbarSource, session.id]));
    if (state) {
      for (const rel of [...state.entries.keys()]) {
        if (tabs !== rightbarTabs) return;
        await filesLoad(state, rel, { force: true });
      }
    }
    for (const tab of Object.values(tabs)) {
      if (tab.kind === 'preview' && tab.path && rightbarTabs[tab.id] === tab) await loadPreview(tab, { force: true });
    }
  })();
}

function filesRefresh(state) {
  state.entries.clear();
  state.errors.clear();
  state.loading = new Set();
  state.status = 'idle';
  if (rightbarOpen) renderRightbar();
}

function filesLoad(state, rel = '', { force = false } = {}) {
  if (state.loading.has(rel)) return Promise.resolve();
  if (!force && state.entries.has(rel)) return Promise.resolve();
  const loading = state.loading;
  loading.add(rel);
  state.errors.delete(rel);
  if (rel === '') state.status = 'loading';
  return deps.api.filesList({ sessionId: state.sessionId, path: rel }).then(result => {
    if (state.loading !== loading) return;
    state.entries.set(rel, result);
    state.loading.delete(rel);
    if (rel === '') state.status = 'ready';
  }).catch(error => {
    if (state.loading !== loading) return;
    state.loading.delete(rel);
    state.errors.set(rel, error?.message ?? '无法读取目录');
    if (rel === '') state.status = 'error';
  }).finally(() => {
    if (rightbarOpen && activePane()?.activeId && rightbarTabs[activePane()?.activeId]?.kind === 'files') renderRightbar();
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
  const session = deps.current?.session;
  const path = deps.sessionFileRoot(session);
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
  deps.renderFileDirectoryControl(open, session);
  if (!session || !path) {
    refresh.disabled = true;
    const state = el('div', 'files-empty');
    state.append(el('div', undefined, '当前会话没有工作区。先选择一个本地文件夹。'));
    const choose = el('button', 'button secondary small', '选择工作区');
    choose.type = 'button';
    choose.addEventListener('click', () => deps.$('workspace-picker').click());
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

const terminals = new DesktopTerminals(deps.api, () => { persistRightbar(); renderRightbar(); }, {
  openUrl: url => deps.openMessageLink(url),
  openFile: (path, line) => openPreviewForPath(path, null, { line }),
  currentOwner: () => ({ session: deps.current?.session?.id, source: deps.currentSource, root: deps.sessionFileRoot() }),
  addQuote: (text, command = false) => {
    const field = deps.$('message');
    if (deps.loading || deps.uncertain || agentDrilldown || field.disabled || field.readOnly || document.body.classList.contains('composer-takeover')) {
      throw new Error('当前会话暂时无法接收引用，请稍后再试');
    }
    if (command && field.value) throw new Error('请先处理输入框中已有的草稿');
    if (/^[!\/]/.test(field.value.trimStart())) throw new Error('请先处理输入框中已有的命令');
    field.value += (field.value ? '\n\n' : '') + text;
    field.dispatchEvent(new Event('input', { bubbles: true }));
    if (rightbarExpanded || document.body.classList.contains('rightbar-overlay')) closeRightbar();
    // Focus after the review dialog closes, before a later user action can take focus.
    queueMicrotask(() => field.focus());
  },
  onStatus: () => renderSummary(),
  startExecution: (tab, cols, rows) => deps.startUserShellTerminalExecution(tab, cols, rows),
  // A finished interactive command returns the person to the composer, but
  // only when the terminal was where their focus actually was.
  onExecutionExit: entry => {
    persistRightbar();
    const active = document.activeElement;
    if (active && (entry.view.contains(active) || active.closest?.('.terminal-view'))) deps.$('message').focus();
  },
});
function terminalView(tab) {
  const created = !tab.terminalId;
  const view = terminals.view(tab, deps.current?.session);
  if (created) persistRightbar();
  return view;
}

function browserTabData(tab) {
  if (!tab?.browserId) return null;
  return browserData.tabs.find(item => item.id === tab.browserId) ?? null;
}

function ensureBrowserTab(tab) {
  if (!tab || rightbarTabs[tab.id] !== tab) return Promise.resolve(null);
  if (tab.creating) return tab.creating;
  if (browserTabData(tab)) return Promise.resolve(browserTabData(tab));
  tab.creating = (async () => {
    if (tab.browserId) {
      browserData = await deps.api.browserState();
      if (rightbarTabs[tab.id] !== tab) return null;
      if (browserTabData(tab)) {
        updateBrowserTabTitle(tab);
        return browserTabData(tab);
      }
      tab.browserError = '上次打开的页面已关闭，请重新输入地址';
    }
    browserData = await deps.api.browserCommand({ type: 'new' });
    const id = browserData.createdId;
    if (rightbarTabs[tab.id] !== tab) {
      // The owner disappeared before Main acknowledged creation.
      if (id) browserData = await deps.api.browserCommand({ type: 'close', id });
      return null;
    }
    tab.browserId = id;
    updateBrowserTabTitle(tab);
    persistRightbar();
    return browserTabData(tab);
  })().catch(error => {
    tab.browserError = error.message;
    return null;
  }).finally(() => { delete tab.creating; });
  return tab.creating;
}

function activeBrowserTab() {
  const tab = rightbarTabs[activePane()?.activeId];
  return tab?.kind === 'browser' ? tab : null;
}

function updateBrowserTabTitle(tab) {
  const data = browserTabData(tab);
  tab.title = data && data.url && data.url !== 'about:blank' ? browserChrome(data).title : '浏览器';
}

/** Drive one UI browser tab explicitly; the active pane is not necessarily its owner. */
async function browserCommand(type, extra = {}, tab = activeBrowserTab()) {
  if (!tab || rightbarTabs[tab.id] !== tab) return false;
  tab.browserError = null;
  try {
    const native = await ensureBrowserTab(tab);
    if (!native || rightbarTabs[tab.id] !== tab) {
      if (rightbarTabs[tab.id] === tab) renderRightbar();
      return false;
    }
    browserData = await deps.api.browserCommand({ type, id: native.id, ...extra });
    if (rightbarTabs[tab.id] !== tab) return false;
    if (tab) updateBrowserTabTitle(tab);
    renderRightbar();
    return true;
  } catch (error) {
    tab.browserError = error.message;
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
    if (!native || activeBrowserTab() !== tab || tab.browserId === browserData.selectedId || tab.selecting) return;
    tab.selecting = true;
    try { browserData = await deps.api.browserCommand({ type: 'select', id: tab.browserId }); }
    finally { delete tab.selecting; }
    scheduleBrowserSurface();
  } catch (error) {
    tab.browserError = error.message;
    renderRightbar();
  }
}

function closeNativeBrowserTab(tab) {
  if (tab?.kind !== 'browser' || !tab.browserId) return;
  deps.api.browserCommand({ type: 'close', id: tab.browserId })
    .then(data => { browserData = data; scheduleBrowserSurface(); })
    .catch(error => toast(error.message, { tone: 'warning' }));
  tab.browserId = null;
}

function browserView(tab, pane = null) {
  if (!browserTabData(tab) && !tab.creating && !tab.browserError) void ensureBrowserTab(tab).then(() => {
    if (rightbarTabs[tab.id] !== tab) return;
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
    void browserCommand('navigate', { url }, tab).finally(() => { delete tab.navigating; });
  };
  address.addEventListener('input', () => { tab.addressDraft = address.value; tab.addressDirty = true; });
  address.addEventListener('keydown', event => {
    if (event.key !== 'Enter' || event.isComposing) return;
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
  go.addEventListener('mousedown', event => event.preventDefault());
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
  if (tab.browserError) {
    const error = el('div', 'browser-error');
    error.append(el('div', undefined, tab.browserError));
    const edit = el('button', 'button secondary small', '修改地址');
    edit.type = 'button';
    edit.addEventListener('click', () => {
      const input = address;
      input?.focus();
      input?.select();
    });
    const dismiss = el('button', 'button secondary small', '关闭提示');
    dismiss.type = 'button';
    dismiss.addEventListener('click', () => { tab.browserError = null; renderRightbar(); });
    error.append(edit, dismiss);
    view.append(error);
  }
  if (data?.error) {
    const error = el('div', 'browser-error');
    error.append(el('div', undefined, `网页无法打开：${data.error}`));
    const retry = el('button', 'button secondary small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => browserCommand('reload', {}, tab));
    error.append(retry);
    view.append(error);
  }
  if (data && data.url !== 'about:blank' && !data.error) empty.hidden = true;
  view.append(surface);
  requestAnimationFrame(scheduleBrowserSurface);
  return view;
}

function scheduleBrowserSurface() {
  if (!deps.api.browserSurface) return;
  const candidates = [...document.querySelectorAll('.browser-surface')]
    .filter(node => node.getClientRects().length)
    .map(node => ({ node, tab: rightbarTabs[node.dataset.browserTab] }))
    .filter(item => item.tab && browserTabData(item.tab)?.id === browserData.selectedId);
  // A selected native page is never evidence of a missing tab's identity.
  const active = candidates[0] ?? null;
  const data = active?.tab ? browserTabData(active.tab) : null;
  const dialogsOpen = [...document.querySelectorAll('dialog')].some(dialog => dialog.open);
  const menusOpen = !!document.querySelector('.menu');
  const visible = !!active && !!data && data.url !== 'about:blank' && !data.error
    && !dialogsOpen && !menusOpen;
  const rect = active?.node.getBoundingClientRect();
  const bounds = visible && rect ? browserSurfaceBounds(rect, { width: innerWidth, height: innerHeight }) : null;
  const panel = summaryMode === 'float' && deps.$('summary-panel')?.getBoundingClientRect();
  const covered = panel && rect && panel.left < rect.right && panel.right > rect.left
    && panel.top < rect.bottom && panel.bottom > rect.top;
  const surface = { visible: !!bounds && !covered, bounds: bounds ?? { x: 0, y: 0, width: 1, height: 1 } };
  const signature = JSON.stringify(surface);
  if (lastSurface === signature) return;
  lastSurface = signature;
  deps.api.browserSurface(surface).catch(error => {
    if (lastSurface === signature) {
      lastSurface = null;
      if (active) active.tab.browserError = error.message;
    }
  });
}

function requestDiff() {
  if (!deps.current?.session.repository || deps.current.diffQuery?.status === 'pending' || deps.loading || deps.uncertain) return;
  const sessionId = deps.current.session.id;
  const queryId = crypto.randomUUID();
  const source = deps.currentSource;
  const pending = () => deps.current?.session.id === sessionId && deps.currentSource === source
    && deps.current.diffQuery?.id === queryId && deps.current.diffQuery.status === 'pending';
  deps.current = beginDiffQuery(deps.current, queryId);
  renderRightbar();
  const timer = setTimeout(() => {
    if (!pending()) return;
    deps.current = expireDiffQuery(deps.current, queryId, '15 秒内未收到读取结果，变更结果未确认。可以重新读取。');
    renderRightbar();
  }, 15000);
  deps.action(async () => { await deps.deliver({ type: 'request_diff', session_id: sessionId, query_id: queryId }); }, {
    onError: message => {
      if (!pending()) return;
      deps.current = expireDiffQuery(deps.current, queryId, `无法确认读取结果：${message}`);
      clearTimeout(timer);
      renderRightbar();
    },
    clearGlobal: false,
  });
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
  let toolIds = tab.sessionChanges ? (deps.current?.tools ?? []).map(tool => tool.id) : tab.toolIds ?? [];
  if (tab.workerSessionId) {
    if (tab.workerSessionId !== deps.current?.session.id) return el('div', 'review-status', '此 Worker 会话不可用。');
    if (!deps.historyLoaded) return el('div', 'review-status', '正在读取变更…');
    toolIds = tab.workerFile ? deps.current.tools.map(tool => tool.id) : turnDelivery(deps.current).confirmedToolIds;
  }
  const confirmed = !!tab.workerSessionId || tab.source === 'confirmed';
  if (!confirmed && deps.hasWorkspace() && !deps.current.diff && !deps.current.diffError && deps.current.diffQuery?.status !== 'pending') {
    queueMicrotask(() => {
      if (rightbarTabs[tab.id] === tab && tab.source !== 'confirmed' && !deps.current?.diff) requestDiff();
    });
  }
  const view = el('div');
  view.style.display = 'flex'; view.style.flexDirection = 'column'; view.style.flex = '1'; view.style.minHeight = '0';
  const deliveryPanel = tab.workerSessionId ? null : deps.turnDeliveryPanel(tab);
  if (deliveryPanel) view.append(deliveryPanel);
  const allFiles = confirmed ? confirmedChangeFiles(toolIds, deps.current?.tools ?? [], deps.current?.session) : deps.current?.diff?.files ?? [];
  if (!tab.workerSessionId) {
    const sources = el('div', 'workspace-sources');
    const scope = (label, active, extra, disabled = false) => {
      const button = el('button', undefined, label);
      button.type = 'button';
      button.disabled = disabled;
      button.setAttribute('aria-pressed', String(active));
      button.addEventListener('click', () => { if (!active) openRightbarTab('changes', extra); });
      sources.append(button);
    };
    if (confirmed && !tab.sessionChanges) scope('已选修改', true, {});
    scope('会话更改', tab.sessionChanges === true, { source: 'confirmed', sessionChanges: true, title: '会话更改' });
    scope('工作区', !confirmed, {}, !deps.hasWorkspace());
    view.append(sources);
  }
  const files = tab.workerFile ? allFiles.filter(file => file.path === tab.workerFile) : allFiles;
  if (!tab.selected || !files.some(file => file.path === tab.selected)) tab.selected = files[0]?.path ?? null;
  const selected = files.find(file => file.path === tab.selected);
  const change = selected && workspaceChange(selected);
  const mode = tab.mode ?? 'split';
  const head = el('div', 'review-head');
  const fileButton = el('button', 'review-file');
  fileButton.type = 'button';
  fileButton.append(iconNode('file', { size: 14 }), el('span', 'review-path', selected?.path ?? '选择文件'), iconNode('chevronDown', { size: 12 }));
  fileButton.addEventListener('click', () => openMenu({
    anchor: fileButton, width: 360,
    items: files.length
      ? files.map(file => {
        const { type, counts } = workspaceChange(file);
        const label = [file.path, type, counts ? `+${file.added} −${file.removed}` : ''].filter(Boolean).join('    ');
        return { label, title: file.path, checked: file.path === tab.selected, onSelect: () => { tab.selected = file.path; persistRightbar(); renderRightbar(); } };
      })
      : [{ label: '没有变更文件', disabled: true }],
  }));
  head.append(fileButton);
  const counts = el('div', 'review-counts');
  if (change) counts.append(el('span', 'change-type', change.type));
  if (change?.counts) counts.append(el('span', 'add', `+${selected.added}`), el('span', 'del', `−${selected.removed}`));
  head.append(counts);
  const tools = el('div', 'review-tools');
  const visiblePatch = confirmed && selected?.patch ? safeToolPatch(selected.patch) : selected?.patch;
  const copyPatch = iconButton('copy', '复制完整 diff', { size: 15, tooltip: '复制完整 diff' });
  copyPatch.disabled = !selected?.patch;
  copyPatch.addEventListener('click', () => { if (visiblePatch) void copyText(deps.api, visiblePatch); });
  const split = iconButton('columns', '切换左右对比', { size: 15, tooltip: '切换左右对比' });
  split.setAttribute('aria-pressed', String(mode === 'split'));
  split.addEventListener('click', () => { tab.mode = mode === 'split' ? 'unified' : 'split'; persistRightbar(); renderRightbar(); });
  const wrap = iconButton('wrap', '切换换行', { size: 15, tooltip: '切换换行' });
  wrap.setAttribute('aria-pressed', String(!!tab.wrap));
  wrap.addEventListener('click', () => { tab.wrap = !tab.wrap; renderRightbar(); });
  const open = iconButton('external', '打开完整文件', { size: 15, tooltip: '打开完整文件' });
  open.disabled = !selected || change.type === '删除';
  open.addEventListener('click', () => { if (selected) openPreviewForPath(selected.path); });
  const refresh = iconButton('refresh', '重新读取工作区变更', { size: 15, tooltip: '重新读取工作区变更' });
  refresh.disabled = confirmed || deps.current?.diffQuery?.status === 'pending';
  refresh.addEventListener('click', requestDiff);
  const openApp = el('div', 'open-in-app-pane');
  tools.append(copyPatch, split, wrap);
  if (!tab.workerSessionId) {
    tools.append(open, refresh, openApp);
    if (selected?.path && !open.disabled) deps.renderOpenInAppInto(openApp, selected.path, 'file');
  }
  head.append(tools);
  view.append(head);
  view.append(el('div', 'review-scope', tab.workerSessionId
    ? '仅显示此 Worker 会话已确认的历史补丁。当前文件内容可能已变化。'
    : confirmed
    ? '工具已确认的历史补丁，按修改次数累计。'
    : '当前工作区 Git 变更，可能包含其他来源的修改。'));
  const body = el('div', 'review-body');
  if (tab.wrap) body.classList.add('wrap');
  if (!confirmed && deps.current?.diffQuery?.status === 'pending' && !deps.current.diff) body.append(el('div', 'review-status', '正在读取变更…'));
  else if (!confirmed && deps.current?.diffError) {
    const status = el('div', 'review-status error', deps.current.diffError);
    const retry = el('button', 'button secondary small', '重新读取');
    retry.type = 'button';
    retry.addEventListener('click', requestDiff);
    status.append(retry);
    body.append(status);
  } else if (!selected) body.append(el('div', 'review-status',
    tab.workerFile ? '此会话没有该文件的已确认补丁。' : confirmed ? '运行时没有提供已确认的变更。' : deps.hasWorkspace() ? '工作区没有变更' : '当前会话没有工作区'));
  else if (!selected.patch) body.append(el('div', 'review-status', '该快照未包含补丁正文。'));
  else {
    const lines = parsePatch(visiblePatch);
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

function previewCodeBody(content, path, tab) {
  const wrap = el('div', 'preview-code');
  const lines = String(content).split('\n');
  const banner = el('div', 'preview-code-banner');
  banner.append(el('span', undefined, String(path ?? '').split('.').pop()?.toLowerCase() || 'text'));
  const pre = el('pre', 'preview-code-pre');
  const code = el('code');
  const size = 1000;
  const start = Math.floor(Math.min(lines.length - 1, Math.max(0, (tab.targetLine || 1) - 1)) / size) * size;
  const end = Math.min(lines.length, start + size);
  if (lines.length > size) {
    const step = (label, offset, disabled) => {
      const button = el('button', 'button secondary small', label);
      button.type = 'button';
      button.disabled = disabled;
      button.addEventListener('click', () => {
        tab.targetLine = tab.targetLineEnd = start + offset + 1;
        persistRightbar();
        renderRightbar();
      });
      return button;
    };
    banner.append(step('上一页', -size, !start), el('span', undefined, `${start + 1}–${end} / ${lines.length}`), step('下一页', size, end === lines.length));
  }
  const language = previewLanguage(path);
  let budget = 65536;
  for (let index = start; index < end; index++) {
    const line = lines[index];
    const row = el('span', 'preview-code-line');
    row.dataset.line = String(index + 1);
    const text = el('span', 'preview-line-text');
    if (language === 'text' || line.length > 4096 || (budget -= line.length) < 0) text.textContent = line;
    else appendHighlighted(text, line, language);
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
  const sessionId = deps.current?.session?.id;
  if (!tab || rightbarTabs[tab.id] !== tab || tab.kind !== 'preview' || !sessionId) return;
  const pdf = tab.renderer === 'pdf';
  if (!pdf && !previewIsText(tab.renderer) && !previewIsImage(tab.renderer)) return;
  if (tab.loading) return;
  if (!force && tab.loadedPath === tab.path && (pdf ? tab.pdf !== undefined : previewIsImage(tab.renderer) ? tab.image !== undefined : tab.content !== undefined)) return;
  tab.loading = true;
  tab.error = null;
  try {
    if (pdf) {
      tab.pdf = await deps.api.filesRead({ sessionId, path: tab.path, format: 'pdf' });
    } else if (previewIsImage(tab.renderer)) {
      const result = await deps.api.filesImage({ sessionId, path: tab.path });
      tab.image = result.dataUrl;
      tab.imageMime = result.mime;
      tab.content = undefined;
    } else {
      const result = await deps.api.filesRead({ sessionId, path: tab.path });
      tab.content = result.text;
      tab.truncated = result.truncated === true;
      tab.image = undefined;
    }
    tab.loadedPath = tab.path;
    tab.loading = false;
  } catch (error) {
    tab.loading = false;
    tab.error = error?.message ?? '无法读取文件';
    delete tab.content;
    delete tab.image;
    delete tab.loadedPath;
    delete tab.pdf;
  }
  if (rightbarTabs[tab.id] === tab && (rightbarOpen || rightbarFloats.some(item => item.tabId === tab.id))) renderRightbar();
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
  if (existing) {
    tab.renderer = preferredRenderer;
    tab.loadedPath = undefined;
  }
  persistRightbar();
  void loadPreview(tab);
  return tab;
}

function previewDiffFile(path) {
  const normalized = String(path ?? '').replace(/^\.\//, '');
  return (deps.current?.diff?.files ?? []).find(file => file.path === normalized) ?? null;
}

function previewUnavailable(label, path) {
  const empty = el('div', 'right-empty');
  const mark = el('span', 'empty-icon'); mark.append(iconNode('file', { size: 48, stroke: 1.1 }));
  empty.append(mark, el('h3', undefined, `${label} 预览尚未接入`), el('p', undefined, '当前只读文件桥接未提供该格式的渲染能力，请用系统应用打开。'));
  const openHost = el('div', 'open-in-app-unpreviewable');
  empty.append(openHost);
  deps.renderOpenInAppInto(openHost, path, 'file');
  return empty;
}
  return {
    get rightbarOpen() { return rightbarOpen; },
    set rightbarOpen(nextValue) { rightbarOpen = nextValue; },
    get rightbarExpanded() { return rightbarExpanded; },
    set rightbarExpanded(nextValue) { rightbarExpanded = nextValue; },
    get rightbarWidth() { return rightbarWidth; },
    set rightbarWidth(nextValue) { rightbarWidth = nextValue; },
    get rightbarSessionKey() { return rightbarSessionKey; },
    set rightbarSessionKey(nextValue) { rightbarSessionKey = nextValue; },
    get rightbarTabs() { return rightbarTabs; },
    set rightbarTabs(nextValue) { rightbarTabs = nextValue; },
    get rightbarPanes() { return rightbarPanes; },
    set rightbarPanes(nextValue) { rightbarPanes = nextValue; },
    get rightbarActivePane() { return rightbarActivePane; },
    set rightbarActivePane(nextValue) { rightbarActivePane = nextValue; },
    releaseSideChatOnOwnerChange,
    openSideQuestionTab,
    openSideChat,
    get sideChats() { return sideChats; },
    get browserData() { return browserData; },
    set browserData(nextValue) { browserData = nextValue; },
    get rightbarFloats() { return rightbarFloats; },
    set rightbarFloats(nextValue) { rightbarFloats = nextValue; },
    get summaryMode() { return summaryMode; },
    set summaryMode(nextValue) { summaryMode = nextValue; },
    get renderedRightWidth() { return renderedRightWidth; },
    set renderedRightWidth(nextValue) { renderedRightWidth = nextValue; },
    get agentDrilldown() { return agentDrilldown; },
    set agentDrilldown(nextValue) { agentDrilldown = nextValue; },
    get agentDrilldownDrafts() { return agentDrilldownDrafts; },
    get childHistoryBuffers() { return childHistoryBuffers; },
    get childPendingSubmissions() { return childPendingSubmissions; },
    drilldownDraftKey,
    mergeChildHistoryEntries,
    bufferChildHistory,
    activeTranscriptState,
    childFollowupRunning,
    markChildFollowupRunning,
    noteChildPendingSubmission,
    dropChildPendingSubmission,
    clearAcceptedChildDraft,
    nextSummaryMode,
    updateSummaryButtons,
    closeTemporarySummary,
    renderSummary,
    toggleSummary,
    openAgentDrilldown,
    closeAgentDrilldown,
    clearAgentDrilldown,
    drilldownChild,
    liveWorkspaceTerminals,
    dropWorkspace,
    loadRightbar,
    persistRightbar,
    ensureRightbarSession,
    activePane,
    openRightbarTab,
    openRightbar,
    closeRightbar,
    closeTab,
    toggleRightbarFullscreen,
    renderRightbar,
    floatTab,
    refreshWorkspaceViews,
    get terminals() { return terminals; },
    ensureBrowserTab,
    browserCommand,
    scheduleBrowserSurface,
    requestDiff,
    previewRenderers,
    previewCsvBody,
    previewCodeBody,
    previewIsText,
    previewIsImage,
    loadPreview,
    openPreviewForPath,
    previewDiffFile,
    previewUnavailable,
  };
}