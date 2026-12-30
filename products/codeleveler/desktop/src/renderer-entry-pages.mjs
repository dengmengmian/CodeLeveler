// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: entry pages.
// Factory with explicit live-binding accessors passed through `deps`.
import { sessionInSource } from './bot-sidebar.mjs';
import { el, toast } from './ui.mjs';
export function createEntryPagesModule(deps) {
/* -------------------------------------------------------------- entry pages */

function openPage(kind, route) {
  if (deps.sideMode) return;
  if (kind === 'bots' && route?.selectedBot) {
    void deps.botsPage.openManager(route);
    return;
  }
  if (kind === 'knowledge') {
    if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
    deps.api.openMindspace?.().catch(error => toast(`无法打开 MindSpace：${error?.message ?? error}`, { tone: 'error', holdMs: 4000 }));
    return;
  }
  if (innerWidth < 1024) document.body.classList.remove('sidebar-open');
  if (deps.entryPage === kind && !(kind === 'bots' && route)) { closePage(); return; }
  if (deps.entryPage === 'automation' && kind !== 'automation') deps.stopSchedulePolling();
  if (deps.entryPage === 'bots' && kind !== 'bots') deps.botsPage.close();
  deps.entryPage = kind;
  const host = deps.$('entry-page');
  host.hidden = false;
  host.classList.toggle('bot-entry', kind === 'bots');
  if (kind === 'automation') deps.openSchedulesPage();
  if (kind === 'bots') {
    for (const button of document.querySelectorAll('.panel-row')) button.setAttribute('aria-current', button.dataset.panel === (route?.view === 'automations' ? 'automation' : 'bots') ? 'page' : 'false');
    void deps.botsPage.open(host, route);
  } else {
    renderEntryPage();
  }
  deps.renderHeader();
  deps.renderConversationPlan();
  deps.layout();
}
function closePage() {
  if (deps.entryPage === 'bots') deps.botsPage.close();
  deps.entryPage = null;
  for (const button of document.querySelectorAll('.panel-row[aria-current]')) button.removeAttribute('aria-current');
  const host = deps.$('entry-page');
  host.hidden = true;
  host.classList.remove('bot-entry');
  deps.stopSchedulePolling();
  deps.renderHeader();
  deps.render();
}

function renderEntryPage() {
  const host = deps.$('entry-page');
  if (!deps.entryPage) { host.hidden = true; return; }
  if (deps.entryPage === 'bots') return;
  host.hidden = false;
  host.classList.remove('bot-entry');
  for (const button of document.querySelectorAll('.panel-row')) button.setAttribute('aria-current', button.dataset.panel === deps.entryPage ? 'page' : 'false');
  const page = el('div', 'entry-inner');
  deps.renderAutomationPage(page);
  host.replaceChildren(page);
}
async function openBotSession(sessionId, workspace, route) {
  if (!sessionId) return;
  try {
    // A Bot session is owned by the runtime that serves its durable execution
    // context. Route by the session's real source (project host, or the
    // no-project host for projectless and managed sessions), never by the
    // Bot's mutable default project.
    if (route.source && route.source !== deps.currentSource) {
      const target = route.kind === 'projectless' || route.kind === 'managed' ? null : (workspace || null);
      let switched;
      try { switched = await deps.switchBotProject(target); }
      catch (error) { throw new Error(deps.botText('原项目不可用或会话已失效：', 'The original project is unavailable or the session expired: ') + (error?.message || error)); }
      if (!switched || switched !== route.source) {
        throw new Error(deps.botText('无法定位 Bot 会话的来源工作区，请重新选择项目。', 'Could not locate the source workspace for this Bot session. Choose the project again.'));
      }
      await deps.botNav.refresh();
      if (route.shortcut && route.valid) {
        try { if (!route.valid()) return; } catch { /* navigation changed during the switch */ }
      }
    }
    await deps.refreshTasks();
    const source = route.source || deps.botNav.source() || deps.currentSource;
    const task = sessionInSource(deps.tasks, sessionId, source) || (source && {
      id: sessionId, title: route.label, source_id: source, primary_workspace: workspace,
    });
    if (!task) { toast('无法定位 Bot 会话的来源工作区', { tone: 'error', holdMs: 4000 }); return; }
    if (route.shortcut ? !route.valid() : (deps.entryPage !== 'bots' && !deps.botsPage.isManagerOpen())) return;
    const origin = route.transfer;
    if (origin && (origin.id !== deps.current?.session.id || origin.source !== deps.currentSource || origin.workspace !== workspace)) return;
    const parent = route.view?.returnSession && route.view.returnSession === deps.botReturn?.sessionId ? deps.botReturn : null;
    deps.botReturn = { sessionId, source, label: route.label, view: route.view, parent, origin: origin && {
      id: origin.id, source_id: origin.source, primary_workspace: origin.workspace, scroll: origin.scroll, rightbarOpen: origin.rightbarOpen,
    } };
    await deps.openTask(task, { executionKind: route.kind || (workspace ? 'project' : null) });
    if (!deps.selectedTask(task)) return;
    deps.renderComposerMeta();
    if (origin && deps.current.session.repository === origin.workspace) deps.appendBotDraft(origin.text);
    if (route.preview) deps.openPreviewForPath(route.preview);
    if (route.diff) deps.openRightbarTab('changes', {
      source: 'confirmed', workerSessionId: sessionId, workerFile: route.workerFile, title: 'Worker 历史变更',
    });
    return true;
  } catch (error) {
    toast(`无法打开 Bot 会话：${error?.message ?? error}`, { tone: 'error', holdMs: 4000 });
  }
}
  return {
    openPage,
    closePage,
    renderEntryPage,
    openBotSession,
  };
}