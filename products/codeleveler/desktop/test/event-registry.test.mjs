// Contract and replay-matrix coverage for the Desktop RuntimeEvent registry.
//
// The authoritative variant list is parsed straight from the read-only Rust
// protocol source with Node's built-in fs module. No compiler or generated
// binding is involved, so a missing build can never masquerade as a red test:
// drift between event.rs and the registry fails as an ordinary assertion.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import {
  RUNTIME_EVENT_REGISTRY,
  KNOWN_RUNTIME_EVENTS,
  runtimeEventEntry,
  isKnownRuntimeEvent,
  createUnknownEventDiagnostics,
} from '../src/event-registry.mjs';
import * as stateModule from '../src/state.mjs';
import * as reviewModule from '../src/review.mjs';
import * as userShellModule from '../src/user-shell.mjs';
import * as skillsSettingsModule from '../src/skills-settings.mjs';
const {
  applyEvent,
  applySessionMetadata,
  applyUploadEvent,
  projectSnapshot,
  uploadDraft,
} = stateModule;
const { skillDetailAnswer, skillListAnswer } = skillsSettingsModule;

const here = dirname(fileURLToPath(import.meta.url));
const protocolEventSource = join(here, '..', '..', 'leveler-client-protocol', 'src', 'event.rs');
// Modules present in this slice of the Desktop source tree: their handler must
// be an actual exported function. Renderer/MindSpace live in the full app tree
// (R0 report 11) and are validated as documented modules whose handler names
// the `handleEvent` entry point.
const MODULE_EXPORTS = {
  'state.mjs': stateModule,
  'review.mjs': reviewModule,
  'user-shell.mjs': userShellModule,
  'skills-settings.mjs': skillsSettingsModule,
};
const DOCUMENTED_DESKTOP_MODULES = new Set([
  'renderer.mjs',
  'trajectory.mjs',
  'mindspace-window.mjs',
  'knowledge.mjs',
]);

// The 17 events R0 report 11 found unreferenced in Desktop source strings.
const AUDITED_UNCONSUMED = [
  'settings_loaded',
  'bot_projection_changed',
  'bot_managed',
  'runtime_build_observed',
  'runtime_reconnected',
  'session_resync_failed',
  'runtime_link_changed',
  'crash_window_acknowledged',
  'input_admitted',
  'input_settled',
  'steer_updated',
  'tool_timing_updated',
  'checkpoint_created',
  'foreign_session_list',
  'foreign_session_imported',
  'foreign_session_import_failed',
  'context_expanded',
];

function stripLineComment(line) {
  let quote = null;
  for (let index = 0; index < line.length; index += 1) {
    const char = line[index];
    if (quote) {
      if (char === '\\') index += 1;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (char === '/' && line[index + 1] === '/') return line.slice(0, index);
  }
  return line;
}

// Extract top-level variant identifiers from `pub enum RuntimeEvent { ... }`.
function parseProtocolEventTypes(source) {
  const marker = 'pub enum RuntimeEvent {';
  const start = source.indexOf(marker);
  assert.notEqual(start, -1, 'RuntimeEvent enum not found in event.rs');
  const lines = source.slice(start + marker.length).split('\n');
  const names = [];
  let depth = 1;
  for (const raw of lines) {
    const code = stripLineComment(raw);
    if (depth === 1) {
      const match = /^\s*([A-Z][A-Za-z0-9]*)\s*(?:\{|,|\(|$)/.exec(code);
      if (match) names.push(match[1]);
    }
    for (const char of code) {
      if (char === '{') depth += 1;
      else if (char === '}') depth -= 1;
    }
    if (depth === 0) break;
  }
  return names;
}

function snakeCase(name) {
  return name
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .toLowerCase();
}

function protocolEventTypes() {
  return parseProtocolEventTypes(readFileSync(protocolEventSource, 'utf8')).map(snakeCase);
}

test('registry covers the authoritative RuntimeEvent variants exactly (drift guard)', () => {
  const protocol = protocolEventTypes();
  // Pinned protocol snapshot: an added or removed Rust variant changes this
  // number and the set comparison below until the registry is updated.
  assert.equal(protocol.length, 163, 'RuntimeEvent variant count drifted from the audited 163');
  const registered = Object.keys(RUNTIME_EVENT_REGISTRY);
  const missing = protocol.filter(type => !Object.hasOwn(RUNTIME_EVENT_REGISTRY, type));
  const extra = registered.filter(type => !protocol.includes(type));
  assert.deepEqual(missing, [], `protocol events missing from event-registry.mjs: ${missing.join(', ')}`);
  assert.deepEqual(extra, [], `registry events absent from event.rs: ${extra.join(', ')}`);
  assert.deepEqual([...KNOWN_RUNTIME_EVENTS].sort(), [...registered].sort());
  assert.equal(registered.length, protocol.length);
});

test('every variant has an explicit consumer module or a concrete intentional-ignore reason', () => {
  assert.ok(Object.isFrozen(RUNTIME_EVENT_REGISTRY), 'registry must be immutable');
  for (const [type, entry] of Object.entries(RUNTIME_EVENT_REGISTRY)) {
    assert.match(type, /^[a-z][a-z0-9_]*$/, `${type} must be a snake_case serde tag`);
    assert.ok(!/[*?]/.test(type), `${type}: wildcard entries are not allowed`);
    assert.ok(entry && typeof entry === 'object', `${type}: missing entry`);
    assert.ok(Object.isFrozen(entry), `${type}: entry must be frozen`);
    const hasOwner = Object.hasOwn(entry, 'owner');
    const hasIgnored = Object.hasOwn(entry, 'ignored');
    assert.notEqual(hasOwner, hasIgnored, `${type}: entry must declare exactly one of owner or ignored`);
    if (hasOwner) {
      assert.equal(Object.hasOwn(entry, 'handler'), true, `${type}: owner requires a handler`);
      assert.equal(typeof entry.handler, 'string');
      assert.ok(entry.handler.trim().length >= 3, `${type}: handler must name the consuming entry point`);
      assert.ok(!/^(default|unknown|fallback|handler)$/i.test(entry.handler.trim()), `${type}: catch-all handlers are not allowed`);
      assert.match(entry.owner, /^[a-z0-9-]+\.mjs$/, `${type}: owner must be a Desktop module name`);
      const module = MODULE_EXPORTS[entry.owner];
      if (module) {
        const handlerName = entry.handler.trim().split(/[\s(/]/)[0];
        assert.equal(typeof module[handlerName], 'function', `${type}: ${entry.owner} does not export handler ${handlerName}`);
      } else {
        assert.ok(DOCUMENTED_DESKTOP_MODULES.has(entry.owner), `${type}: consumer module ${entry.owner} is not a known Desktop module`);
        assert.match(entry.handler, /^handleEvent\b/, `${type}: ${entry.owner} handler must name the handleEvent entry point`);
      }
      assert.equal(Object.hasOwn(entry, 'ignored'), false);
    } else {
      assert.equal(typeof entry.ignored, 'string');
      assert.ok(entry.ignored.trim().length >= 40, `${type}: ignore reason must be concrete, not a placeholder`);
      assert.ok(!/^(ignored|unknown|default|unused|n\/a|skip)\.?$/i.test(entry.ignored.trim()));
      assert.equal(Object.hasOwn(entry, 'owner'), false);
      assert.equal(Object.hasOwn(entry, 'handler'), false);
    }
  }
  // Lookup is own-property only: inherited Object keys are not events.
  for (const inherited of ['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf']) {
    assert.equal(isKnownRuntimeEvent(inherited), false);
    assert.equal(runtimeEventEntry(inherited), null);
  }
  for (const malformed of [undefined, null, '', 42, {}, [], { type: 'turn_answered' }]) {
    assert.equal(isKnownRuntimeEvent(malformed), false);
    assert.equal(runtimeEventEntry(malformed), null);
  }
  for (const type of Object.keys(RUNTIME_EVENT_REGISTRY)) {
    assert.equal(isKnownRuntimeEvent(type), true);
    assert.equal(runtimeEventEntry(type), RUNTIME_EVENT_REGISTRY[type]);
  }
});

test('the 17 audited unreferenced events are intentionally ignored with distinct reasons', () => {
  assert.equal(AUDITED_UNCONSUMED.length, 17);
  const reasons = new Set();
  for (const type of AUDITED_UNCONSUMED) {
    const entry = runtimeEventEntry(type);
    assert.ok(entry, `${type} must be registered`);
    assert.equal(Object.hasOwn(entry, 'ignored'), true, `${type} must carry an intentional-ignore reason`);
    assert.equal(Object.hasOwn(entry, 'owner'), false, `${type} has no Desktop consumer module today`);
    assert.ok(entry.ignored.trim().length >= 40, `${type}: ignore reason too vague`);
    reasons.add(entry.ignored);
  }
  assert.equal(reasons.size, 17, 'each ignored event needs its own concrete reason');
});

test('unknown events accumulate only a count, stay silent, and never leak payload or cross scopes', () => {
  const captured = [];
  const original = { warn: console.warn, error: console.error, log: console.log };
  console.warn = (...args) => captured.push(['warn', ...args]);
  console.error = (...args) => captured.push(['error', ...args]);
  console.log = (...args) => captured.push(['log', ...args]);
  try {
    const windowA = createUnknownEventDiagnostics();
    const windowB = createUnknownEventDiagnostics();
    assert.deepEqual(windowA.snapshot(), { count: 0 });
    assert.deepEqual(windowB.snapshot(), { count: 0 });
    assert.notEqual(windowA, windowB, 'each window/session gets an isolated diagnostics instance');

    const secretType = 'future_event_with_token_sk-abcdef123456';
    const payload = { type: secretType, token: 'super-secret', text: 'private body', session_id: 'other' };
    windowA.record(payload.type);
    windowA.record(payload.type);
    windowA.record('another_unknown_event');
    // Known events and malformed tags are not unknown-event diagnostics.
    windowA.record('turn_answered');
    windowA.record('settings_loaded');
    windowA.record('');
    windowA.record(null);
    windowA.record(undefined);
    windowA.record(123);
    windowA.record(payload);

    const snapshot = windowA.snapshot();
    assert.deepEqual(snapshot, { count: 3 });
    assert.deepEqual(Object.keys(snapshot), ['count'], 'diagnostics expose one numeric count only');
    assert.ok(Object.isFrozen(snapshot));
    const serialized = JSON.stringify(snapshot);
    for (const fragment of ['future_event', 'another_unknown', 'super-secret', 'private body', secretType]) {
      assert.equal(serialized.includes(fragment), false, `diagnostics leaked ${fragment}`);
    }

    // Another window/session is not polluted by this one.
    assert.deepEqual(windowB.snapshot(), { count: 0 });
    windowB.record('only_from_b');
    assert.deepEqual(windowA.snapshot(), { count: 3 });
    assert.deepEqual(windowB.snapshot(), { count: 1 });
    assert.deepEqual(captured, [], 'unknown events produce no console noise');
  } finally {
    console.warn = original.warn;
    console.error = original.error;
    console.log = original.log;
  }
});

const TRANSCRIPT_OWNERS = new Set(['state.mjs', 'review.mjs', 'user-shell.mjs']);
const eventCase = sample => ({
  sample,
  run: (base, event) => applyEvent(base, event),
  check: (next, base, type) => assert.notDeepEqual(next, base, `${type} must change its transcript projection`),
});

const REPLAY_CASES = {
  // state.mjs: applyEvent
  user_message_added: eventCase({ type: 'user_message_added', message: { id: 'u1', role: 'user', text: 'next' } }),
  assistant_message_started: eventCase({ type: 'assistant_message_started', message_id: 'a2' }),
  assistant_attempt_reset: eventCase({ type: 'assistant_attempt_reset', message_id: 'a2' }),
  assistant_text_delta: eventCase({ type: 'assistant_text_delta', message_id: 'a2', delta: 'hello' }),
  assistant_message_completed: eventCase({ type: 'assistant_message_completed', message_id: 'a1' }),
  delivery_committed: eventCase({ type: 'delivery_committed', text: 'final' }),
  reasoning_started: eventCase({ type: 'reasoning_started', seq: 101 }),
  reasoning_delta: eventCase({ type: 'reasoning_delta', delta: 'more' }),
  reasoning_completed: eventCase({ type: 'reasoning_completed', elapsed_ms: 500 }),
  plan_updated: eventCase({ type: 'plan_updated', plan: { steps: [{ index: 0, description: 'Read', status: 'running' }] } }),
  turn_usage: eventCase({ type: 'turn_usage', usage: { requests: 1, unmeasured_requests: 0, input_tokens: 10, output_tokens: 5 } }),
  context_compacted: eventCase({ type: 'context_compacted', from: 5, to: 2 }),
  skill_delivery: eventCase({ type: 'skill_delivery', seq: 103, delivery: { entries: [{ name: 'deploy', requested_as: '/deploy' }] } }),
  goal_recap_created: eventCase({ type: 'goal_recap_created', recap: { checkpoint_id: 'c1', display_summary: '阶段回顾' } }),
  btw_started: eventCase({ type: 'btw_started', question: 'what' }),
  btw_text_delta: eventCase({ type: 'btw_text_delta', delta: 'chunk' }),
  btw_completed: eventCase({ type: 'btw_completed' }),
  btw_cancelled: eventCase({ type: 'btw_cancelled' }),
  btw_failed: eventCase({ type: 'btw_failed', error: 'boom' }),
  btw_tool_started: eventCase({ type: 'btw_tool_started', call_id: 'call-2', tool: 'bash' }),
  btw_tool_finished: eventCase({ type: 'btw_tool_finished', call_id: 'call-1', tool: 'read', is_error: false, elapsed_ms: 10 }),
  approval_requested: eventCase({ type: 'approval_requested', request: { id: 'a2', summary: 'run' } }),
  approval_resolved: eventCase({ type: 'approval_resolved', id: 'a1' }),
  clarification_requested: eventCase({ type: 'clarification_requested', request: { id: 'q2', question: 'choose' } }),
  clarification_resolved: eventCase({ type: 'clarification_resolved', id: 'q1' }),
  definition_trust_requested: eventCase({ type: 'definition_trust_requested', request: { id: 'd2', identity: 'skill:x' } }),
  definition_trust_resolved: eventCase({ type: 'definition_trust_resolved', id: 'd1' }),
  agent_activity: eventCase({ type: 'agent_activity', label: 'thinking' }),
  command_progress: eventCase({ type: 'command_progress', label: 'running', elapsed_ms: 100 }),
  tool_call_started: eventCase({ type: 'tool_call_started', id: 't1', name: 'read', arguments: '{}' }),
  tool_task_outcome: eventCase({ type: 'tool_task_outcome', id: 't0', outcome: 'cancelled' }),
  tool_call_completed: eventCase({ type: 'tool_call_completed', id: 't0', ok: true, preview: 'done', duration_ms: 5 }),
  tool_call_images: eventCase({ type: 'tool_call_images', id: 't0', images: [{ sha256: 'a'.repeat(64), mime_type: 'image/png' }] }),
  tool_call_output: eventCase({ type: 'tool_call_output', id: 't0', stream: 'stdout', chunk: 'line' }),
  diff_updated: eventCase({ type: 'diff_updated', diff: { files: [] } }),
  diff_failed: eventCase({ type: 'diff_failed', message: 'not a work tree' }),
  turn_completed: eventCase({ type: 'turn_completed' }),
  turn_completed_partially_unverified: eventCase({ type: 'turn_completed_partially_unverified', requirements: ['first check'] }),
  turn_completed_with_warnings: eventCase({ type: 'turn_completed_with_warnings', reason: 'contract warning' }),
  turn_answered: eventCase({ type: 'turn_answered' }),
  turn_paused: eventCase({ type: 'turn_paused', reason: 'waiting' }),
  turn_blocked: eventCase({ type: 'turn_blocked', reason: 'blocked' }),
  turn_failed: eventCase({ type: 'turn_failed', error: 'boom' }),
  turn_cancelled: eventCase({ type: 'turn_cancelled' }),
  turn_interrupted: eventCase({ type: 'turn_interrupted' }),
  task_cancelled: eventCase({ type: 'task_cancelled' }),
  turn_truncated: eventCase({ type: 'turn_truncated', error: 'limit' }),
  turn_incomplete: eventCase({ type: 'turn_incomplete', reason: 'budget' }),
  session_updated: {
    sample: { type: 'session_updated', session: { id: 'matrix', task_status: 'running', goal: 'renamed' } },
    run: (base, event) => applySessionMetadata(base, event.session),
    check: (next, base, type) => {
      assert.notDeepEqual(next, base, `${type} must change the session metadata projection`);
      assert.equal(next.session.goal, 'renamed');
    },
  },
  session_history_loaded: {
    sample: {
      type: 'session_history_loaded', query_id: 'q1', session_id: 'matrix',
      entries: [{ event: { type: 'user_message_added', message: { id: 'hu1', role: 'user', text: 'durable' } } }],
      omitted_turns: 0,
    },
    run: (base, event) => projectSnapshot(base.session, event.entries),
    check: next => {
      assert.equal(next.session.id, 'matrix');
      assert.deepEqual(next.messages.map(message => message.id), ['hu1']);
    },
  },
  attachment_added: {
    sample: { type: 'attachment_added', command_id: 'cmd-1', attachment: { id: 'att-1', kind: 'image', name: 'shot.png' } },
    input: () => uploadDraft([], { key: 'pick', status: 'queued', import_id: 'cmd-1' }),
    run: (base, event) => applyUploadEvent(base, event),
    check: (next, base, type) => {
      assert.notDeepEqual(next, base, `${type} must settle the matching upload draft`);
      assert.equal(next[0].status, 'ready');
      assert.equal(next[0].attachment.id, 'att-1');
    },
  },
  attachment_processing_failed: {
    sample: { type: 'attachment_processing_failed', command_id: 'cmd-1', error: 'read failed' },
    input: () => uploadDraft([], { key: 'pick', status: 'queued', import_id: 'cmd-1' }),
    run: (base, event) => applyUploadEvent(base, event),
    check: (next, base, type) => {
      assert.notDeepEqual(next, base, `${type} must fail the matching upload draft`);
      assert.equal(next[0].status, 'failed');
      assert.equal(next[0].error.message, 'read failed');
    },
  },
  // review.mjs
  review_started: eventCase({ type: 'review_started', review: { id: 'r2', status: 'running' } }),
  review_progress: eventCase({ type: 'review_progress', review_id: 'r1', active: true, input_tokens: 1, output_tokens: 2, cached_input_tokens: 0, elapsed_ms: 5 }),
  review_finished: eventCase({ type: 'review_finished', review: { id: 'r1', status: 'completed' } }),
  review_report_loaded: eventCase({ type: 'review_report_loaded', report: { summary: { id: 'r1', status: 'completed' }, findings: [] } }),
  review_history_loaded: eventCase({ type: 'review_history_loaded', reviews: [{ id: 'r2', status: 'completed' }], reports: [], delivered: [] }),
  // user-shell.mjs
  user_shell_started: eventCase({ type: 'user_shell_started', execution_id: 'ush2', command: 'ls', cwd: '/repo' }),
  user_shell_backgrounded: eventCase({ type: 'user_shell_backgrounded', execution_id: 'ush1', task_id: 'task-1' }),
  user_shell_output: eventCase({ type: 'user_shell_output', execution_id: 'ush1', stream: 'stdout', chunk: 'out\n' }),
  user_shell_output_replaced: eventCase({ type: 'user_shell_output_replaced', execution_id: 'ush1', output_tail: 'replaced', output_truncated: false }),
  user_shell_capture_ready: eventCase({ type: 'user_shell_capture_ready', execution_id: 'ush1', directory: '/tmp/cap' }),
  user_shell_exited: eventCase({ type: 'user_shell_exited', execution_id: 'ush1', exit_code: 0, duration_ms: 20, status: 'success' }),
  // skills-settings.mjs owns these query answers directly.
  skills_loaded: {
    sample: { type: 'skills_loaded', query_id: 'q1', skills: [{ name: 'deploy' }], problems: [] },
    run: (base, event) => skillListAnswer({ event: 'runtime', session_id: 'matrix', data: event }, 'matrix'),
    check: answer => {
      assert.ok(answer, 'skills_loaded must be recognized as the owned query answer');
      assert.equal(answer.queryId, 'q1');
      assert.deepEqual(answer.skills, [{ name: 'deploy' }]);
    },
  },
  skill_loaded: {
    sample: { type: 'skill_loaded', query_id: 'q1', name: 'deploy', skill: { name: 'deploy', body: 'content' } },
    run: (base, event) => skillDetailAnswer({ event: 'runtime', session_id: 'matrix', data: event }, 'matrix'),
    check: answer => {
      assert.ok(answer, 'skill_loaded must be recognized as the owned query answer');
      assert.equal(answer.name, 'deploy');
      assert.equal(answer.skill.body, 'content');
    },
  },
};

function deepFreeze(value) {
  if (value === null || typeof value !== 'object' || Object.isFrozen(value)) return value;
  Object.freeze(value);
  for (const key of Object.keys(value)) deepFreeze(value[key]);
  return value;
}

function matrixBase() {
  const snapshot = {
    id: 'matrix',
    messages: [{ id: 'u0', role: 'user', text: 'question' }],
    task_status: 'running',
    pending_interactions: [
      { type: 'approval', request: { id: 'a1', summary: 'run' } },
      { type: 'clarification', request: { id: 'q1', question: 'choose' } },
      { type: 'definition_trust', request: { id: 'd1', identity: 'skill:x' } },
    ],
    active_tools: [{ id: 't0', name: 'read', arguments: '{}' }],
    user_shells: [{
      id: 'ush1', status: 'running', command: 'echo hi', cwd: '/repo',
      output_tail: '', output_truncated: false, exit_code: null, full_output: null,
    }],
  };
  const base = projectSnapshot(snapshot);
  assert.deepEqual(base.approvals.map(item => item.id), ['a1']);
  assert.deepEqual(base.clarifications.map(item => item.id), ['q1']);
  assert.deepEqual(base.definitionTrust.map(item => item.id), ['d1']);
  assert.equal(base.tools[0].status, 'running');
  const augmented = {
    ...base,
    streamingMessageId: 'a1',
    reasoning: 'seed',
    reasoningSeq: 1,
    btw: { question: 'why', text: '', status: 'running', error: null, tools: [{ id: 'call-1', tool: 'read', status: 'running' }] },
    reviews: [{ id: 'r1', summary: { id: 'r1', status: 'running' }, report: null, live: null, seq: 0 }],
  };
  return deepFreeze(augmented);
}

test('replay matrix covers every transcript-owned event with a scenario (drift guard)', () => {
  const expected = Object.entries(RUNTIME_EVENT_REGISTRY)
    .filter(([, entry]) => TRANSCRIPT_OWNERS.has(entry.owner) || entry.owner === 'skills-settings.mjs')
    .map(([type]) => type)
    .sort();
  assert.deepEqual(Object.keys(REPLAY_CASES).sort(), expected);
  for (const [type, scenario] of Object.entries(REPLAY_CASES)) {
    assert.equal(scenario.sample.type, type, `${type}: scenario sample must carry the same type tag`);
  }
});

test('all 163 RuntimeEvents replay: transcript events change projection, every other event is a no-op', () => {
  const base = matrixBase();
  const before = structuredClone(base);
  let covered = 0;
  for (const [type, entry] of Object.entries(RUNTIME_EVENT_REGISTRY)) {
    const scenario = REPLAY_CASES[type];
    const sample = scenario?.sample ?? { type };
    if (scenario) {
      const input = scenario.input ? scenario.input() : base;
      const result = scenario.run(input, sample);
      scenario.check(result, input, type);
    } else {
      // Events owned by renderer/trajectory/mindspace or intentionally ignored
      // must not touch the transcript projection or mutate its input.
      const next = applyEvent(base, sample);
      assert.deepEqual(next, base, `${type} (${entry.owner ?? 'ignored'}) must not alter the transcript projection`);
    }
    covered += 1;
  }
  assert.equal(covered, 163);
  assert.deepEqual(base, before, 'replaying the matrix must never mutate the frozen base state');
});

test('unknown event replay is inert for the transcript and only increments its own counter', () => {
  const base = matrixBase();
  const before = structuredClone(base);
  const diagnostics = createUnknownEventDiagnostics();
  const unknown = { type: 'future_only_signal', payload: { secret: 'never-retained' } };
  const next = applyEvent(base, unknown);
  assert.deepEqual(next, base);
  diagnostics.record(unknown.type);
  assert.deepEqual(diagnostics.snapshot(), { count: 1 });
  assert.deepEqual(base, before);
  assert.equal(isKnownRuntimeEvent(unknown.type), false);
});
