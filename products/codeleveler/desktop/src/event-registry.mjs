// Desktop ownership registry for the authoritative RuntimeEvent protocol.
//
// The wire authority is products/codeleveler/leveler-client-protocol/src/event.rs
// (serde `rename_all = "snake_case"`). Every variant is listed explicitly here:
// either a Desktop module actually consumes it, or the entry states the concrete
// reason the Desktop intentionally ignores it. There is no wildcard, prefix, or
// default entry. Adding or removing a protocol variant must update this table;
// test/event-registry.test.mjs compares the table against event.rs directly.
//
// Unknown events: a newer runtime may send a variant this client does not know.
// `createUnknownEventDiagnostics()` returns an isolated counter for one window
// or session. It stores a number only: no event payload, no type tag, no log
// line, and no shared module state, so unknown traffic cannot leak data or
// pollute another window's or session's diagnostics.
//
// Renderer integration (owned by the renderer entry-point work package):
//   import {isKnownRuntimeEvent, createUnknownEventDiagnostics} from './event-registry.mjs';
//   const unknownEvents = createUnknownEventDiagnostics(); // one per window/session
//   // in handleEvent's dispatch, before the event-specific branches:
//   if (!isKnownRuntimeEvent(data?.type)) unknownEvents.record(data?.type);
//   // diagnostics read: unknownEvents.snapshot().count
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
  // Query / management answers consumed by renderer.mjs.
  global_tasks_loaded: consumed('renderer.mjs', 'handleEvent: global tasks query answer'),
  diagnostics_loaded: consumed('renderer.mjs', 'handleEvent: diagnostics query answer'),
  schedule_managed: consumed('renderer.mjs', 'handleEvent: schedule management answer'),
  mcp_managed: consumed('renderer.mjs', 'handleEvent: MCP management answer'),
  settings_loaded: ignored('QuerySettings answer; the primary Desktop window has no settings-query consumer or cross-window settings refresh wired (R0 report 11).'),
  bot_projection_changed: ignored('Bot projection refresh signal; Desktop has no Bot projection surface wired.'),
  bot_managed: ignored('ManageBots answer; Desktop has no Bot management panel wired.'),
  runtime_ready: consumed('renderer.mjs', 'handleEvent: runtime readiness/connection state'),
  // Transport lifecycle events: bridge/connection state owns the renderer chrome.
  runtime_build_observed: ignored('Connect-time build identity is a transport fact; bridge connection state owns the status and the renderer paints no build-change notice.'),
  runtime_reconnected: ignored('Transport-emitted reconnect fact; the renderer rebuilds from bridge connection state and snapshot resync, not from this event.'),
  session_resync_failed: ignored('Reconnect resync failure; Desktop has no resync-failure branch and relies on bridge connection state and SessionOpened recovery.'),
  runtime_link_changed: ignored('Transport-emitted link state; connection chrome is driven by the bridge connection message, not by this runtime frame.'),
  crash_window_acknowledged: ignored('Crash-window acknowledgement receipt; Desktop shows no closed-call acknowledgement count and trusts the post-ack snapshot.'),
  // Session / waiter lifecycle folded by state.mjs.
  session_opened: consumed('renderer.mjs', 'handleEvent -> projectSnapshot / mergeRestoredConversation (state.mjs)'),
  session_updated: consumed('state.mjs', 'applySessionMetadata'),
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
  secret_captured: consumed('renderer.mjs', 'handleEvent: secret capture answer (opaque vault ref, never the value)'),
  secret_capture_failed: consumed('renderer.mjs', 'handleEvent: secret capture failure answer'),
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
  turn_finalizing: consumed('renderer.mjs', 'handleEvent: finalization stage status'),
  agent_activity: consumed('state.mjs', 'applyEvent'),
  command_progress: consumed('state.mjs', 'applyEvent'),
  model_retrying: consumed('renderer.mjs', 'handleEvent: ephemeral model retry status'),
  goal_recovery: consumed('renderer.mjs', 'handleEvent: ephemeral goal recovery status'),
  goal_continuation_stopped: consumed('renderer.mjs', 'handleEvent: goal continuation policy stop notice'),
  project_rules_loaded: consumed('renderer.mjs', 'handleEvent: loaded project rules sources notice'),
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
  session_list: consumed('renderer.mjs', 'handleEvent: sidebar task list'),
  foreign_session_list: ignored('Foreign-agent session discovery answer; Desktop has no foreign-session browse or import UI wired.'),
  foreign_session_imported: ignored('Foreign-session import result; Desktop has no foreign-session import UI wired.'),
  foreign_session_import_failed: ignored('Foreign-session import failure; Desktop has no foreign-session import UI wired.'),
  context_updated: consumed('renderer.mjs', 'handleEvent: context package candidate files/token estimate'),
  context_compacted: consumed('state.mjs', 'applyEvent (compaction notice); trajectory.mjs also replays it'),
  context_expanded: ignored('Replay-only legacy event; the adaptive-context ladder was removed from the runtime and nothing emits it, so the client intentionally ignores it.'),
  // User shell (`!command`) rows folded by user-shell.mjs.
  user_shell_started: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_backgrounded: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_output: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_terminal_output: consumed('renderer.mjs', 'handleEvent -> attached terminal emulator view (never the transcript)'),
  user_shell_output_replaced: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_capture_ready: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  user_shell_exited: consumed('user-shell.mjs', 'applyUserShellEvent (called from applyEvent)'),
  // Usage / context gauges and completion chrome owned by renderer.mjs.
  token_usage: consumed('renderer.mjs', 'handleEvent: live token usage gauge'),
  turn_usage: consumed('state.mjs', 'applyEvent'),
  context_usage: consumed('renderer.mjs', 'handleEvent: context accounting gauge/query'),
  session_completed: consumed('renderer.mjs', 'handleEvent: completion report'),
  prompt_suggestion: consumed('renderer.mjs', 'handleEvent: composer prompt suggestion'),
  away_summary: consumed('renderer.mjs', 'handleEvent: durable away summary notice'),
  // Turn terminals folded by state.mjs.
  turn_completed: consumed('state.mjs', 'applyEvent'),
  turn_completed_partially_unverified: consumed('state.mjs', 'applyEvent'),
  turn_completed_with_warnings: consumed('state.mjs', 'applyEvent'),
  turn_answered: consumed('state.mjs', 'applyEvent'),
  turn_paused: consumed('state.mjs', 'applyEvent'),
  turn_yielded: consumed('renderer.mjs', 'handleEvent: goal window boundary (non-terminal, paints no receipt)'),
  turn_truncated: consumed('state.mjs', 'applyEvent'),
  turn_incomplete: consumed('state.mjs', 'applyEvent'),
  turn_blocked: consumed('state.mjs', 'applyEvent'),
  turn_failed: consumed('state.mjs', 'applyEvent'),
  turn_cancelled: consumed('state.mjs', 'applyEvent'),
  turn_interrupted: consumed('state.mjs', 'applyEvent'),
  task_cancelled: consumed('state.mjs', 'applyEvent'),
  // Delegated children and sub-agents owned by renderer.mjs panels.
  sub_agent_updated: consumed('renderer.mjs', 'handleEvent: sub-agent card'),
  sub_agent_state_changed: consumed('renderer.mjs', 'handleEvent: sub-agent lifecycle state'),
  sub_agent_progress: consumed('renderer.mjs', 'handleEvent: sub-agent usage progress'),
  sub_agent_activity: consumed('renderer.mjs', 'handleEvent: sub-agent tool activity'),
  child_history_loaded: consumed('renderer.mjs', 'handleEvent: child history query answer'),
  child_input_accepted: consumed('renderer.mjs', 'handleEvent: child follow-up input accepted'),
  child_history_appended: consumed('renderer.mjs', 'handleEvent: child history append'),
  child_followup_started: consumed('renderer.mjs', 'handleEvent: child follow-up started'),
  child_followup_finished: consumed('renderer.mjs', 'handleEvent: child follow-up finished'),
  child_contribution_loaded: consumed('renderer.mjs', 'handleEvent: child contribution query answer'),
  goal_recap_created: consumed('state.mjs', 'applyEvent'),
  unfinished_goals_loaded: consumed('renderer.mjs', 'handleEvent: unfinished goals query answer'),
  // Skills: query answers live in skills-settings.mjs; delivery notice in state.mjs.
  skills_loaded: consumed('skills-settings.mjs', 'skillListAnswer (called from handleEvent)'),
  skill_loaded: consumed('skills-settings.mjs', 'skillDetailAnswer (called from handleEvent)'),
  // Reviews: cards and durable history in review.mjs; picker/scope chrome in renderer.mjs.
  review_started: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_progress: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_finished: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_report_loaded: consumed('review.mjs', 'applyReviewEvent (called from applyEvent)'),
  review_history_loaded: consumed('review.mjs', 'reconcileReviewHistory (called from applyEvent)'),
  review_scopes_loaded: consumed('renderer.mjs', 'handleEvent: review scope facts answer (picker)'),
  review_scope_required: consumed('renderer.mjs', 'handleEvent: review scope selection prompt'),
  notification: consumed('renderer.mjs', 'handleEvent: status-line notification'),
  startup_recovery: consumed('renderer.mjs', 'handleEvent: startup recovery notice'),
  skill_delivery: consumed('state.mjs', 'applyEvent -> skillDeliveryNotice (skills-settings.mjs)'),
  // Background tasks owned by renderer.mjs lists/detail views.
  background_task_started: consumed('renderer.mjs', 'handleEvent: background task started'),
  background_task_output: consumed('renderer.mjs', 'handleEvent: background task live output'),
  background_task_ready: consumed('renderer.mjs', 'handleEvent: background task readiness observation'),
  background_task_unknown: consumed('renderer.mjs', 'handleEvent: background task unknown outcome'),
  background_task_exited: consumed('renderer.mjs', 'handleEvent: background task exited'),
  background_tasks_reconciled: consumed('renderer.mjs', 'handleEvent: authoritative active background task replacement'),
  // Side-question (`/btw`) folded by state.mjs.
  btw_started: consumed('state.mjs', 'applyEvent'),
  btw_text_delta: consumed('state.mjs', 'applyEvent'),
  btw_completed: consumed('state.mjs', 'applyEvent'),
  btw_cancelled: consumed('state.mjs', 'applyEvent'),
  btw_failed: consumed('state.mjs', 'applyEvent'),
  btw_tool_started: consumed('state.mjs', 'applyEvent'),
  btw_tool_finished: consumed('state.mjs', 'applyEvent'),
  // Status/query answers owned by renderer.mjs.
  turn_progress: consumed('renderer.mjs', 'handleEvent: coarse turn progress/closeout status'),
  context_loaded: consumed('renderer.mjs', 'handleEvent: context query answer'),
  observability_loaded: consumed('renderer.mjs', 'handleEvent: observability query answer'),
  usage_loaded: consumed('renderer.mjs', 'handleEvent: usage query answer'),
  budget_loaded: consumed('renderer.mjs', 'handleEvent: budget query answer'),
  memory_loaded: consumed('renderer.mjs', 'handleEvent: memory status query answer'),
  memory_file_loaded: consumed('renderer.mjs', 'handleEvent: memory file query answer'),
  memory_action_finished: consumed('renderer.mjs', 'handleEvent: memory action outcome'),
  config_reloaded: consumed('renderer.mjs', 'handleEvent: config reload outcome'),
  session_history_loaded: consumed('state.mjs', 'projectSnapshot / mergeRestoredConversation (called from handleEvent)'),
  tool_output_loaded: consumed('renderer.mjs', 'handleEvent: tool output detail query answer'),
  // MindSpace: the main window forwards these to the independent MindSpace window.
  mind_space_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space status answer'),
  mind_space_nodes_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space node list answer'),
  mind_space_node_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space node detail answer'),
  mind_space_revision_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space revision detail answer'),
  mind_space_search_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space search page answer'),
  mind_space_graph_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space graph answer'),
  mind_space_proposals_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space proposal page answer'),
  mind_space_proposal_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space proposal detail answer'),
  mind_space_issues_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space issue page answer'),
  mind_space_issue_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space issue detail answer'),
  mind_space_health_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space health answer'),
  mind_space_layout_plan_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space layout migration preview answer'),
  mind_space_action_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space mutation outcome'),
  mind_space_issue_reassessment_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space issue reassessment outcome'),
  mind_space_proposal_reassessment_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space proposal reassessment outcome'),
  mind_space_assets_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space asset page answer'),
  mind_space_asset_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space asset detail answer'),
  mind_space_asset_search_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space asset search page answer'),
  mind_space_asset_proposal_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space asset proposal outcome'),
  mind_space_visual_analysis_updated: consumed('mindspace-window.mjs', 'handleEvent: mind_space visual analysis update'),
  mind_space_backups_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space backups answer'),
  mind_space_backup_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space backup creation outcome'),
  mind_space_backup_verify_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space backup verification outcome'),
  mind_space_restore_preflight_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space restore preflight answer'),
  mind_space_restore_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space restore outcome'),
  mind_space_cutover_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space cutover answer'),
  mind_space_cutover_finished: consumed('mindspace-window.mjs', 'handleEvent: mind_space cutover outcome'),
  mind_space_usage_loaded: consumed('mindspace-window.mjs', 'handleEvent: mind_space usage answer'),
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
