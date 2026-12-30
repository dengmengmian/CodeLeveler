// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: goal budget.
// Factory with explicit live-binding accessors passed through `deps`.
import { startupRecoveryProblem } from './connection-state.mjs';
import { commandEnvelope } from './state.mjs';
import { el } from './ui.mjs';
export function createGoalsModule(deps) {
/* ----------------------------------------------------------- goal budget */

// The runtime recomputes this from the durable progress ledger on every query.
// The renderer never adds token counts itself: it replaces the whole status, so
// a retry, a reconnect or a restart cannot double count.
let budgetQueryId = null;

function refreshBudget() {
  if (deps.current?.session.collaboration !== 'goal' || deps.openingTask) return;
  const sessionId = deps.current.session.id;
  const queryId = crypto.randomUUID();
  budgetQueryId = queryId;
  deps.api.deliver(commandEnvelope(sessionId, { type: 'query_budget', session_id: sessionId, query_id: queryId }, deps.current.session.last_sequence ?? 0))
    .then(result => { if (!result.ok) throw new Error(result.error.message); })
    .catch(() => { /* an older runtime has no budget projection; it is not a visible failure */ });
}

let telemetryRefresh = null;

function refreshRunTelemetry() {
  clearTimeout(telemetryRefresh?.timer);
  telemetryRefresh = null;
  deps.refreshSessionUsage();
  refreshBudget();
}

function scheduleRunTelemetry() {
  const sessionId = deps.current?.session.id;
  if (!sessionId || deps.openingTask || telemetryRefresh?.sessionId === sessionId) return;
  clearTimeout(telemetryRefresh?.timer);
  const timer = setTimeout(() => {
    telemetryRefresh = null;
    if (deps.current?.session.id === sessionId) refreshRunTelemetry();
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
  const banner = deps.$('recovery-banner');
  if (!banner) return;
  const problem = startupRecoveryProblem(deps.startupRecovery);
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
  if (!deps.sideMode) {
    deps.botNav.syncSession();
    deps.renderSidebar();
    deps.renderProviderSetup();
    deps.renderHeader();
  }
  deps.renderComposerMeta();
  deps.renderComposerDocks();
  deps.renderBtw();
  deps.renderContextMeter();
  deps.renderConversation();
  deps.renderTrajectory();
  deps.renderInteractions();
  deps.renderRightbar();
  renderStartupRecovery();
  deps.controls();
  deps.layout();
  deps.paintComposerCommand();
}
  return {
    get budgetQueryId() { return budgetQueryId; },
    set budgetQueryId(nextValue) { budgetQueryId = nextValue; },
    refreshBudget,
    refreshRunTelemetry,
    scheduleRunTelemetry,
    budgetTokenText,
    budgetCostText,
    budgetDurationText,
    renderStartupRecovery,
    render,
  };
}