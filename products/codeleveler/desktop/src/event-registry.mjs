// Desktop ownership registry for the authoritative RuntimeEvent protocol.
//
// The wire authority is products/codeleveler/leveler-client-protocol/src/event.rs
// (serde `rename_all = "snake_case"`). Every variant is listed explicitly here:
// either a Desktop module consumes it, the Desktop bridge consumes it before
// forwarding, or the entry states the concrete reason the Desktop intentionally
// ignores it. There is no wildcard, prefix, or default entry. Adding or removing
// a protocol variant must update this table; test/event-registry.test.mjs compares
// the table against event.rs directly and checks each entry against its real
// handler or ignore path.
//
// Unknown events: a newer runtime may send a variant this client does not know.
// `createUnknownEventDiagnostics()` returns an isolated counter for one window
// or session. It stores a number only: no event payload, no type tag, no log
// line, and no shared module state, so unknown traffic cannot leak data or
// pollute another window's or session's diagnostics.
//
// Renderer integration:
//   import {createScopedUnknownEventDiagnostics} from './event-registry.mjs';
//   const unknownEvents = createScopedUnknownEventDiagnostics(); // one per window
//   // in renderer-events.mjs onEvent, before the event-specific branches:
//   if (frame?.event === 'runtime') unknownEvents.record(frame.session_id, frame.data?.type);
//   // diagnostics read: unknownEvents.snapshot(sessionId).count (or snapshot() for window total)
// `KNOWN_RUNTIME_EVENTS` is the explicit whitelist for tests/tooling; it is not
// a dispatch table and must not replace the per-event handlers.

/**
 * @typedef {{readonly owner: string, readonly handler: string}
 *   | {readonly ignored: string}} RuntimeEventRegistryEntry
 */

/** @param {string} owner @param {string} handler @returns {RuntimeEventRegistryEntry} */
const consumed = (owner, handler) => Object.freeze({owner, handler});

/** @param {string} reason @returns {RuntimeEventRegistryEntry} */
const ignored = reason => Object.freeze({ignored: reason});

/** @type {Readonly<Record<string, RuntimeEventRegistryEntry>>} */
export const RUNTIME_EVENT_REGISTRY = Object.freeze({
  // Query / management answers consumed by the split renderer modules.
  global_tasks_loaded: ignored('QueryGlobalTasks answer; Desktop sends no global-task query and renderer-events.mjs has no branch, so the answer is never rendered.'),
  diagnostics_loaded: consumed('renderer-events.mjs', 'onEvent: diagnostics query answer resolves the pending waiter'),
  schedule_managed: consumed('renderer-automation.mjs', 'consumeScheduleEvent (called from renderer-events.mjs onEvent)'),
  mcp_managed: consumed('mcp-settings.mjs', 'mcpAnswer (called from consumeMcpEvent in renderer-mcp.mjs)'),
  settings_loaded: ignored('QuerySettings answer; the primary Desktop window has no settings-query consumer and renderer-events.mjs never reads it.'),
  bot_projection_changed: consumed('desktop_bridge.rs', 'subscribe_bots: BotProjectionChanged -> bots_changed event'),
  bot_managed: consumed('desktop_bridge.rs', 'bot_manage: BotManaged matched by query_id and returned'),
  runtime_ready: ignored('Runtime boot-ready notice; Desktop connection chrome is driven by the bridge connection state and renderer-events.mjs has no branch.'),
  // Transport lifecycle events: bridge/connection state owns the renderer chrome.
  runtime_build_observed: ignored('Connect-time build identity is a transport fact; bridge connection state owns the status and the renderer paints no build-change notice.'),
  runtime_reconnected: ignored('Transport-emitted reconnect fact; the renderer rebuilds from bridge connection state and snapshot resync, not from this event.'),
  session_resync_failed: ignored('Reconnect resync failure; Desktop has no resync-failure branch and relies on bridge connection state and SessionOpened recovery.'),
  runtime_link_changed: ignored('Transport-emitted link state; connection chrome is driven by the bridge connection message, not by this runtime frame.'),
  crash_window_acknowledged: ignored('Crash-window acknowledgement receipt; Desktop shows no closed-call acknowledgement count and trusts the post-ack snapshot.'),
  // Session / waiter lifecycle folded by state.mjs.
  session_opened: consumed('renderer-events.mjs', 'onEvent -> projectSnapshot / mergeRestoredConversation'),
  session_updated: consumed('renderer-events.mjs', 'onEvent -> applySessionMetadata (state.mjs)'),
  approval_requested: consumed('state.mjs', 'applyEvent'),
  approval_resolved: consumed('state.mjs', 'applyEvent'),
  definition_trust_requested: consumed('state.mjs', 'applyEvent'),
  definition_trust_resolved: consumed('state.mjs', 'applyEvent'),
  clarification_requested: consumed('state.mjs', 'applyEvent'),
  clarification_resolved: consumed('state.mjs', 'applyEvent'),
  attachment_added: consumed('state.mjs', 'applyUploadEvent'),
  attachment_processing_failed: consumed('state.mjs', 'applyUploadEvent'),
  user_message_added: consumed('state.mjs', 'applyEvent'),
  // Mid-turn input / steer facts not consumed by the current composer.
  input_admitted: ignored('Mid-turn input ACK; Desktop tracks pending submission optimistically and materializes the durable row on user_message_added.'),
  secret_captured: consumed('renderer-events.mjs', 'onEvent -> applySecretCaptureEvent'),
  secret_capture_failed: consumed('renderer-events.mjs', 'onEvent -> applySecretCaptureEvent'),
  input_settled: ignored('Terminal state of an admitted input; Desktop learns delivery from user_message_added and has no cancelled-input surface.'),
  steer_updated: ignored('Authoritative pending-steer state; the Desktop composer owns its local draft and does not render server-side steer revisions.'),
  // Assistant / reasoning / progress stream folded by state.mjs.
  assistant_message_started: consumed('state.mjs', 'applyEvent'),
  assistant_attempt_reset: consumed('state.mjs', 'applyEvent'),
  assistant_text_delta: consumed('state.mjs', 'applyEvent'),
  reasoning_delta: consumed('state.mjs', 'applyEvent'),
  reasoning_started: consumed('state.mjs', 'applyEvent'),
  reasoning_completed: consumed('state.mjs', 'applyEvent'),
  assistant_message_completed: consumed('state.mjs', 'applyEvent'),
  delivery_committed: consumed('state.mjs', 'applyEvent'),
  turn_finalizing: ignored('Finalization stage status for the status line; Desktop derives turn state from the session snapshot and renderer-events.mjs has no turn_finalizing branch or waiter.'),
  agent_activity: consumed('state.mjs', 'applyEvent'),
  command_progress: consumed('state.mjs', 'applyEvent'),
  model_retrying: consumed('renderer-events.mjs', 'onEvent: ephemeral model retry status'),
  goal_recovery: consumed('renderer-events.mjs', 'onEvent: ephemeral goal recovery status'),
  goal_continuation_stopped: consumed('renderer-events.mjs', 'onEvent: goal continuation policy stop notice'),
  project_rules_loaded: ignored('Loaded project-rule source paths; Desktop has no project-rules notice surface and renderer-events.mjs drops the frame.'),
  // Tool calls folded by state.mjs.
  tool_call_started: consumed('state.mjs', 'applyEvent'),
  tool_timing_updated: ignored('Tool dispatch timing; Desktop tool rows show duration_ms from tool_call_completed and have no timing column.'),
  tool_task_outcome: consumed('state.mjs', 'applyEvent (applyToolEvent)'),
  tool_call_completed: consumed('state.mjs', 'applyEvent'),
  tool_call_images: consumed('state.mjs', 'applyEvent'),
  tool_call_output: consumed('state.mjs', 'applyEvent'),
  plan_updated: consumed('state.mjs', 'applyEvent'),
  diff_updated: consumed('state.mjs', 'applyEvent'),
  diff_failed: consumed('state.mjs', 'applyEvent'),
  checkpoint_created: ignored('Checkpoint creation notice; Desktop presentation has no checkpoint surface and does not render snapshot checkpoints.'),
  session_list: ignored('Legacy session-list broadcast; Desktop reads tasks through desktop:list (the bridge index), and renderer-events.mjs has no session_list consumer.'),
  foreign_session_list: ignored('Foreign-agent session discovery answer; Desktop has no foreign-session browse or import UI wired.'),
  foreign_session_imported: ignored('Foreign-session import result; Desktop has no foreign-session import UI wired.'),
  foreign_session_import_failed: ignored('Foreign-session import failure; Desktop has no foreign-session import UI wired.'),
  context_updated: ignored('Orchestrated context-package candidate files/token estimate; Desktop has no context-package candidate UI and renderer-events.mjs drops the frame.'),
  context_compacted: consumed('state.mjs', 'applyEvent (compaction notice); trajectory.mjs also replays it'),
  context_expanded: ignored('Replay-only legacy event; the adaptive-context ladder was removed from the runtime and nothing emits it, so the client intentionally ignores it.'),
  // User shell (`!command`) rows folded by user-shell.mjs.
  user_shell_started: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_backgrounded: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_output: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_terminal_output: consumed('renderer-events.mjs', 'onEvent -> terminals.executionOutput (never the transcript)'),
  user_shell_output_replaced: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_capture_ready: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_exited: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  // Usage / context gauges owned by renderer-events.mjs.
  token_usage: consumed('renderer-events.mjs', 'onEvent: live token usage gauge'),
  turn_usage: consumed('state.mjs', 'applyEvent'),
  context_usage: consumed('renderer-events.mjs', 'onEvent: context accounting gauge/query'),
  session_completed: consumed('renderer-trajectory.mjs', 'recordLiveTrajectory: completion closes the live turn'),
  prompt_suggestion: ignored('Best-effort prompt suggestion; Desktop composer has no suggestion surface and renderer-events.mjs drops the frame.'),
  away_summary: consumed('trajectory.mjs', 'runtimeObservation: durable away summary notice'),
  // Turn terminals folded by state.mjs.
  turn_completed: consumed('state.mjs', 'applyEvent'),
  turn_completed_partially_unverified: consumed('state.mjs', 'applyEvent'),
  turn_completed_with_warnings: consumed('state.mjs', 'applyEvent'),
  turn_answered: consumed('state.mjs', 'applyEvent'),
  turn_paused: consumed('state.mjs', 'applyEvent'),
  turn_yielded: consumed('renderer-events.mjs', 'onEvent: goal window boundary (non-terminal, paints no receipt)'),
  turn_truncated: consumed('state.mjs', 'applyEvent'),
  turn_incomplete: consumed('state.mjs', 'applyEvent'),
  turn_blocked: consumed('state.mjs', 'applyEvent'),
  turn_failed: consumed('state.mjs', 'applyEvent'),
  turn_cancelled: consumed('state.mjs', 'applyEvent'),
  turn_interrupted: consumed('state.mjs', 'applyEvent'),
  task_cancelled: consumed('state.mjs', 'applyEvent'),
  // Delegated children and sub-agents owned by renderer-events.mjs panels.
  sub_agent_updated: consumed('renderer-events.mjs', 'onEvent: applySubagentEvent card'),
  sub_agent_state_changed: consumed('renderer-events.mjs', 'onEvent: applySubagentEvent lifecycle state'),
  sub_agent_progress: consumed('renderer-events.mjs', 'onEvent: applySubagentEvent usage progress'),
  sub_agent_activity: consumed('renderer-events.mjs', 'onEvent: applySubagentEvent tool activity'),
  child_history_loaded: consumed('renderer-events.mjs', 'onEvent: child history query answer'),
  child_input_accepted: consumed('renderer-events.mjs', 'onEvent: child follow-up input accepted'),
  child_history_appended: consumed('renderer-events.mjs', 'onEvent: child history append'),
  child_followup_started: consumed('renderer-events.mjs', 'onEvent: child follow-up started'),
  child_followup_finished: consumed('renderer-events.mjs', 'onEvent: child follow-up finished'),
  child_contribution_loaded: ignored('QueryChildContribution answer; the rightbar has no child-contribution query or ledger view, so no Desktop surface awaits or renders this answer.'),
  goal_recap_created: consumed('state.mjs', 'applyEvent'),
  unfinished_goals_loaded: ignored('ListUnfinishedGoals answer; the goals page never sends that query and renderer-goals.mjs has no unfinished-goals projection to apply.'),
  // Skills: query answers live in skills-settings.mjs; delivery notice in state.mjs.
  skills_loaded: consumed('skills-settings.mjs', 'skillListAnswer (called from consumeSkillEvent in renderer-events.mjs)'),
  skill_loaded: consumed('skills-settings.mjs', 'skillDetailAnswer (called from consumeSkillEvent in renderer-events.mjs)'),
  // Reviews: cards and durable history in review.mjs; picker/scope answers in renderer-skills.mjs.
  review_started: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_progress: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_finished: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_report_loaded: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_history_loaded: consumed('review.mjs', 'reconcileReviewHistory (called from applyEvent)'),
  review_scopes_loaded: consumed('renderer-skills.mjs', 'consumeReviewEvent: review scope facts answer (picker)'),
  review_scope_required: consumed('renderer-skills.mjs', 'consumeReviewEvent: review scope selection prompt'),
  notification: consumed('renderer-events.mjs', 'onEvent: status-line notification'),
  startup_recovery: consumed('renderer-events.mjs', 'onEvent: startup recovery notice'),
  skill_delivery: consumed('state.mjs', 'applyEvent -> skillDeliveryNotice (skills-settings.mjs)'),
  // Background tasks owned by renderer-events.mjs lists/detail views.
  background_task_started: consumed('renderer-events.mjs', 'onEvent: applyBackgroundEvent started'),
  background_task_output: consumed('renderer-events.mjs', 'onEvent: applyBackgroundEvent live output'),
  background_task_ready: consumed('renderer-events.mjs', 'onEvent: applyBackgroundEvent readiness observation'),
  background_task_unknown: consumed('renderer-events.mjs', 'onEvent: applyBackgroundEvent unknown outcome'),
  background_task_exited: consumed('renderer-events.mjs', 'onEvent: applyBackgroundEvent exited'),
  background_tasks_reconciled: consumed('renderer-events.mjs', 'onEvent: applyBackgroundEvent authoritative replacement'),
  // Side-question (`/btw`) folded by state.mjs.
  btw_started: consumed('state.mjs', 'applyEvent'),
  btw_text_delta: consumed('state.mjs', 'applyEvent'),
  btw_completed: consumed('state.mjs', 'applyEvent'),
  btw_cancelled: consumed('state.mjs', 'applyEvent'),
  btw_failed: consumed('state.mjs', 'applyEvent'),
  btw_tool_started: consumed('state.mjs', 'applyEvent'),
  btw_tool_finished: consumed('state.mjs', 'applyEvent'),
  // Status/query answers owned by the split renderer modules.
  turn_progress: consumed('renderer-events.mjs', 'onEvent: coarse turn progress/closeout status'),
  context_loaded: consumed('renderer-events.mjs', 'onEvent: context query answer'),
  observability_loaded: ignored('QueryObservability answer; Desktop never sends a QueryObservability command and renderer-events.mjs has no observability query waiter, so the frame is dropped.'),
  usage_loaded: consumed('renderer-events.mjs', 'onEvent: usage query answer'),
  budget_loaded: consumed('renderer-events.mjs', 'onEvent: budget query answer'),
  memory_loaded: consumed('renderer-memory.mjs', 'consumeMemoryEvent: memory status query answer'),
  memory_file_loaded: consumed('renderer-memory.mjs', 'consumeMemoryEvent: memory file query answer'),
  memory_action_finished: consumed('renderer-memory.mjs', 'consumeMemoryEvent: memory action outcome'),
  config_reloaded: consumed('renderer-events.mjs', 'onEvent: config reload outcome'),
  session_history_loaded: consumed('state.mjs', 'projectSnapshot / mergeRestoredConversation'),
  tool_output_loaded: consumed('renderer-events.mjs', 'onEvent: tool output detail query answer'),
  // MindSpace: the main window forwards these to the independent MindSpace window.
  mind_space_changed: consumed('mindspace-window.mjs', 'onEvent: workspace consumeEvent — mind_space change boundary triggers debounced memory refresh'),
  mind_space_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space status answer'),
  mind_space_nodes_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space node list answer'),
  mind_space_node_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space node detail answer'),
  mind_space_revision_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space revision detail answer'),
  mind_space_search_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space search page answer'),
  mind_space_graph_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space graph answer'),
  mind_space_proposals_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space proposal page answer'),
  mind_space_proposal_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space proposal detail answer'),
  mind_space_issues_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space issue page answer'),
  mind_space_issue_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space issue detail answer'),
  mind_space_health_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space health answer'),
  mind_space_layout_plan_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space layout migration preview answer'),
  mind_space_action_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space mutation outcome'),
  mind_space_issue_reassessment_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space issue reassessment outcome'),
  mind_space_proposal_reassessment_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space proposal reassessment outcome'),
  mind_space_assets_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space asset page answer'),
  mind_space_asset_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space asset detail answer'),
  mind_space_asset_search_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space asset search page answer'),
  mind_space_asset_proposal_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space asset proposal outcome'),
  mind_space_visual_analysis_updated: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space visual analysis update'),
  mind_space_backups_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space backups answer'),
  mind_space_backup_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space backup creation outcome'),
  mind_space_backup_verify_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space backup verification outcome'),
  mind_space_restore_preflight_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space restore preflight answer'),
  mind_space_restore_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space restore outcome'),
  mind_space_cutover_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space cutover answer'),
  mind_space_cutover_finished: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space cutover outcome'),
  mind_space_usage_loaded: consumed('mindspace-window.mjs', 'onEvent: knowledge/workspace consumeEvent — mind_space usage answer'),
});

/** Explicit whitelist of every known RuntimeEvent type tag. */
export const KNOWN_RUNTIME_EVENTS = Object.freeze(Object.keys(RUNTIME_EVENT_REGISTRY));

const hasOwn = (object, key) => Object.prototype.hasOwnProperty.call(object, key);

/**
 * Look up one event's registry entry. Own-property lookup only: inherited
 * names such as `constructor` or `__proto__` are never treated as events.
 * @param {unknown} type
 * @returns {RuntimeEventRegistryEntry|null}
 */
export function runtimeEventEntry(type) {
  return typeof type === 'string' && hasOwn(RUNTIME_EVENT_REGISTRY, type)
    ? RUNTIME_EVENT_REGISTRY[type]
    : null;
}

/** @param {unknown} type @returns {boolean} */
export function isKnownRuntimeEvent(type) {
  return runtimeEventEntry(type) !== null;
}

/**
 * Create an isolated unknown-event counter for one window or session.
 *
 * Only the count is kept: the unknown type tag, event payload and scope name
 * are never stored, logged, or returned. Callers create one instance per
 * window or session and must not share it across scopes, so unknown traffic
 * in one window/session cannot contaminate another's diagnostics.
 * @returns {{record: (type: unknown) => void, snapshot: () => Readonly<{count: number}>}}
 */
export function createUnknownEventDiagnostics() {
  let count = 0;
  return Object.freeze({
    record(type) {
      if (typeof type !== 'string' || type === '') return;
      if (isKnownRuntimeEvent(type)) return;
      count += 1;
    },
    snapshot() {
      return Object.freeze({count});
    },
  });
}

/**
 * Create an isolated unknown-event counter collection scoped by window and
 * session. The caller owns one collection per window; each session key gets
 * its own numeric count, and snapshot() without a key returns the window's
 * total unknown count. Only numeric counts are stored or exposed; event type
 * tags and payloads are never retained, and scope keys are bounded session ids
 * used solely for isolation.
 * @returns {{record: (sessionScope: unknown, type: unknown) => void, snapshot: (sessionScope?: unknown) => Readonly<{count: number}>}}
 */
export function createScopedUnknownEventDiagnostics() {
  let total = 0;
  const scopes = new Map();
  const normalizeScope = sessionScope => typeof sessionScope === 'string' && sessionScope && sessionScope.length <= 128
    ? sessionScope
    : '';
  return Object.freeze({
    record(sessionScope, type) {
      if (typeof type !== 'string' || type === '') return;
      if (isKnownRuntimeEvent(type)) return;
      total += 1;
      const key = normalizeScope(sessionScope);
      const current = scopes.get(key) ?? 0;
      if (!scopes.has(key) && scopes.size >= 64) {
        scopes.delete(scopes.keys().next().value);
      }
      scopes.set(key, current + 1);
    },
    snapshot(sessionScope) {
      if (sessionScope === undefined) return Object.freeze({count: total});
      const key = normalizeScope(sessionScope);
      return Object.freeze({count: scopes.get(key) ?? 0});
    },
  });
}
