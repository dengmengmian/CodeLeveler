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
  createScopedUnknownEventDiagnostics,
} from '../src/event-registry.mjs';
import * as stateModule from '../src/state.mjs';
import * as reviewModule from '../src/review.mjs';
import * as userShellModule from '../src/user-shell.mjs';
import * as skillsSettingsModule from '../src/skills-settings.mjs';
import * as mcpSettingsModule from '../src/mcp-settings.mjs';
import { readdirSync, statSync } from 'node:fs';
const {
  applyEvent,
  applySessionMetadata,
  applyUploadEvent,
  projectSnapshot,
  uploadDraft,
} = stateModule;
const { skillDetailAnswer, skillListAnswer } = skillsSettingsModule;
const { mcpAnswer } = mcpSettingsModule;

const here = dirname(fileURLToPath(import.meta.url));
const protocolEventSource = join(here, '..', '..', 'leveler-client-protocol', 'src', 'event.rs');
// Modules present in this slice of the Desktop source tree: their handler must
// be an actual exported function. Split renderer modules live in the full app
// tree; their entries are checked against the event source dispatch and the
// module wiring in renderer.mjs instead of trusting a hand-written handler name.
const MODULE_EXPORTS = {
  'state.mjs': stateModule,
  'review.mjs': reviewModule,
  'user-shell.mjs': userShellModule,
  'skills-settings.mjs': skillsSettingsModule,
  'mcp-settings.mjs': mcpSettingsModule,
};

// session_updated is dispatched by renderer-events.mjs and projected by
// state.mjs applySessionMetadata; its replay case covers that delegated path.
const DELEGATED_TRANSCRIPT_OWNERS = new Map([['session_updated', 'renderer-events.mjs']]);

// Events that still have no real consuming branch after the renderer split.
// renderer-trajectory.mjs only lists them in its ignore table, which is not
// consumption. The Rust bridge consumes the two Bot events instead.
const AUDITED_UNCONSUMED = [
  'settings_loaded',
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
  'global_tasks_loaded',
  'runtime_ready',
  'project_rules_loaded',
  'session_list',
  'context_updated',
  'prompt_suggestion',
  'turn_finalizing',
  'observability_loaded',
  'child_contribution_loaded',
  'unfinished_goals_loaded',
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
      assert.match(entry.owner, /^[a-z0-9_-]+\.(?:mjs|rs)$/, `${type}: owner must name a Desktop module or the Desktop bridge source`);
      assert.notEqual(entry.owner, 'renderer.mjs', `${type}: renderer.mjs is only the split entry and has no event handler`);
      const module = MODULE_EXPORTS[entry.owner];
      if (module) {
        const handlerName = entry.handler.trim().split(/[\s(/]/)[0];
        assert.equal(typeof module[handlerName], 'function', `${type}: ${entry.owner} does not export handler ${handlerName}`);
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

const bridgeSourcePath = join(here, '..', '..', 'leveler-cli', 'src', 'desktop_bridge.rs');
const sourceDir = join(here, '..', 'src');
const readSource = file => {
  try { return readFileSync(join(sourceDir, file), 'utf8'); } catch { return null; }
};
function listSourceModules() {
  const files = [];
  const walk = dir => {
    for (const name of readdirSync(dir)) {
      const full = join(dir, name);
      if (statSync(full).isDirectory()) walk(full);
      else if (name.endsWith('.mjs')) {
        const relative = full.slice(sourceDir.length + 1).replaceAll('\\', '/');
        if (relative !== 'event-registry.mjs') files.push(relative);
      }
    }
  };
  walk(sourceDir);
  return files;
}
function stripBlockAndLineComments(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/(^|[^:\\])\/\/[^\n]*/g, '$1');
}
function withoutIgnoreTables(file, source) {
  let code = stripBlockAndLineComments(source);
  // Ignore tables (for example TRAJECTORY_IGNORED_EVENTS) document that a
  // module drops an event for one view; they are never consumption evidence.
  code = code.replace(/const\s+\w*IGNORED\w*\s*=\s*new Set\(\[[\s\S]*?\]\)\s*;?/g, '');
  return code;
}
function startsWithPrefixes(code) {
  return [...code.matchAll(/\.startsWith\(\s*['"]([a-z0-9_]+)['"]\s*\)/g)].map(match => match[1]);
}
function quoted(type) {
  return new RegExp(`['"]${type}['"]`);
}
function typeHandledBySource(file, type) {
  const source = readSource(file);
  if (source === null) return null;
  const code = withoutIgnoreTables(file, source);
  if (quoted(type).test(code)) return true;
  return startsWithPrefixes(code).some(prefix => type.startsWith(prefix));
}
function wiredSplitHandler(owner, handlerName) {
  const renderer = readSource('renderer.mjs');
  if (!renderer) return false;
  const imported = new RegExp(`import\\s*\\{\\s*(create[A-Za-z0-9]+Module)\\s*\\}\\s*from\\s*'\\./${owner.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}'`).exec(renderer);
  if (!imported) return false;
  const factory = imported[1];
  const variable = `${factory.slice('create'.length, -'Module'.length).replace(/^[A-Z]/, letter => letter.toLowerCase())}Module`;
  if (!new RegExp(`const\\s+${variable}\\s*=\\s*${factory}\\(`).test(renderer)) return false;
  const assignment = `]) moduleOwners[name] = ${variable};`;
  const end = renderer.indexOf(assignment);
  if (end < 0) return false;
  const start = renderer.lastIndexOf('for (const name of [', end);
  if (start < 0) return false;
  const names = renderer.slice(start, end);
  if (!new RegExp(`['"]${handlerName}['"]`).test(names)) return false;
  const eventsStart = renderer.indexOf('const eventsModule = createEventsModule(moduleDeps(');
  if (eventsStart < 0) return false;
  const eventsEnd = renderer.indexOf(']));', eventsStart);
  return new RegExp(`['"]${handlerName}['"]`).test(renderer.slice(eventsStart, eventsEnd));
}
function splitModulesImportedByRenderer() {
  const renderer = readSource('renderer.mjs') ?? '';
  return new Set([...renderer.matchAll(/from\s*'\.\/([a-z0-9-]+\.mjs)'/g)].map(match => match[1]));
}
function variantName(type) {
  return type.split('_').map(part => part.charAt(0).toUpperCase() + part.slice(1)).join('');
}
function bridgeHandles(type, handlerName) {
  const source = readFileSync(bridgeSourcePath, 'utf8');
  const variant = `RuntimeEvent::${variantName(type)}`;
  const start = source.search(new RegExp(`fn\\s+${handlerName}\\s*\\(`));
  if (start < 0) return false;
  const next = source.slice(start + 1).search(/\n\s*(?:async\s+)?fn\s+/);
  const body = source.slice(start, next < 0 ? undefined : start + 1 + next);
  return body.includes(variant);
}

test('audited unrefreshed events are ignored and Bot events are consumed by the bridge', () => {
  assert.equal(AUDITED_UNCONSUMED.length, 25);
  const reasons = new Set();
  for (const type of AUDITED_UNCONSUMED) {
    const entry = runtimeEventEntry(type);
    assert.ok(entry, `${type} must be registered`);
    assert.equal(Object.hasOwn(entry, 'ignored'), true, `${type} must carry an intentional-ignore reason`);
    assert.equal(Object.hasOwn(entry, 'owner'), false, `${type} has no Desktop consumer module today`);
    assert.ok(entry.ignored.trim().length >= 40, `${type}: ignore reason too vague`);
    assert.doesNotMatch(entry.ignored, /renderer-trajectory|ignore table/i, `${type}: the trajectory ignore table is not a consumer`);
    reasons.add(entry.ignored);
  }
  assert.equal(reasons.size, AUDITED_UNCONSUMED.length, 'each ignored event needs its own concrete reason');
  const ignoredTypes = Object.entries(RUNTIME_EVENT_REGISTRY)
    .filter(([, entry]) => Object.hasOwn(entry, 'ignored'))
    .map(([type]) => type)
    .sort();
  assert.deepEqual(ignoredTypes, [...AUDITED_UNCONSUMED].sort(), 'ignored registry set must match the audited list');

  for (const type of ['bot_projection_changed', 'bot_managed']) {
    const entry = runtimeEventEntry(type);
    assert.equal(Object.hasOwn(entry, 'owner'), true, `${type} is consumed by the Desktop bridge, not ignored`);
    assert.equal(Object.hasOwn(entry, 'ignored'), false, `${type} must not claim there is no Bot surface`);
    assert.equal(entry.owner, 'desktop_bridge.rs');
    const handlerName = entry.handler.trim().split(/[\s:]/)[0];
    assert.ok(bridgeHandles(type, handlerName), `${type}: desktop_bridge.rs ${handlerName} must handle ${variantName(type)}`);
  }
});

test('every registry entry matches an actual handler or ignore path in the split sources', () => {
  const modules = listSourceModules().map(file => {
    const source = readSource(file);
    return { file, code: withoutIgnoreTables(file, source) };
  });
  const prefixes = new Set(modules.flatMap(module => startsWithPrefixes(module.code)));
  const splitModules = splitModulesImportedByRenderer();

  for (const [type, entry] of Object.entries(RUNTIME_EVENT_REGISTRY)) {
    if (Object.hasOwn(entry, 'ignored')) {
      const handlers = modules.filter(module => quoted(type).test(module.code));
      assert.deepEqual(handlers.map(module => module.file), [], `${type}: ignored event is handled in ${handlers.map(module => module.file).join(', ')}`);
      assert.equal([...prefixes].some(prefix => type.startsWith(prefix)), false, `${type}: ignored event is matched by a startsWith handler`);
      continue;
    }
    const handlerName = entry.handler.trim().split(/[\s(:]/)[0];
    if (entry.owner === 'desktop_bridge.rs') {
      assert.ok(bridgeHandles(type, handlerName), `${type}: bridge handler ${handlerName} does not consume the variant`);
      continue;
    }
    if (MODULE_EXPORTS[entry.owner]) {
      assert.equal(typeof MODULE_EXPORTS[entry.owner][handlerName], 'function', `${type}: ${entry.owner} does not export ${handlerName}`);
      assert.ok(Object.hasOwn(REPLAY_CASES, type), `${type}: ${entry.owner} consumer needs a replay scenario`);
      continue;
    }
    if (entry.owner === 'mindspace-window.mjs') {
      assert.match(entry.handler, /^onEvent\b/, `${type}: MindSpace entry must name onEvent`);
      const source = readSource('mindspace-window.mjs') ?? '';
      assert.match(source, /api\.onEvent\(frame\s*=>/, `${type}: mindspace-window.mjs has no onEvent entry`);
      assert.ok(source.includes('knowledge.consumeEvent(frame)') && source.includes('workspace.consumeEvent(frame)'),
        `${type}: mindspace-window.mjs must dispatch runtime frames to knowledge/workspace`);
      continue;
    }
    const sourceHandled = typeHandledBySource(entry.owner, type);
    assert.notEqual(sourceHandled, null, `${type}: owner source ${entry.owner} is missing; handler ${handlerName} cannot be verified`);
    if (sourceHandled !== true) {
      assert.fail(`${type}: ${entry.owner} source never handles ${type} outside its ignore tables`);
    }
    if (entry.owner.startsWith('renderer-') && entry.owner !== 'renderer-events.mjs') {
      assert.ok(splitModules.has(entry.owner), `${type}: owner ${entry.owner} is not imported by the split entry`);
    }
    if (!MODULE_EXPORTS[entry.owner] && entry.owner !== 'mindspace-window.mjs' && !handlerName.startsWith('onEvent')) {
      const ownerSource = readSource(entry.owner) ?? '';
      assert.match(ownerSource, new RegExp(`\\bfunction\\s+${handlerName}\\s*\\(`),
        `${type}: ${entry.owner} does not define handler ${handlerName}`);
    }
    if (handlerName.startsWith('consume') && entry.owner !== 'renderer-events.mjs' && !MODULE_EXPORTS[entry.owner]) {
      assert.ok(wiredSplitHandler(entry.owner, handlerName), `${type}: renderer.mjs does not wire ${handlerName} from ${entry.owner} into renderer-events`);
    }
  }

  // The trajectory ignore table alone never justifies consumption.
  const trajectoryIgnoreSource = readSource('renderer-trajectory.mjs') ?? '';
  const ignoredByTrajectory = new Set([...trajectoryIgnoreSource.matchAll(/'([a-z][a-z0-9_]+)'/g)]
    .map(match => match[1])
    .filter(type => Object.hasOwn(RUNTIME_EVENT_REGISTRY, type)
      && withoutIgnoreTables('renderer-trajectory.mjs', trajectoryIgnoreSource).includes(`'${type}'`) === false));
  for (const type of ignoredByTrajectory) {
    const entry = runtimeEventEntry(type);
    if (entry.owner === 'renderer-trajectory.mjs') {
      assert.ok(withoutIgnoreTables('renderer-trajectory.mjs', trajectoryIgnoreSource).includes(`'${type}'`),
        `${type}: trajectory ignore list cannot be the only consumer`);
    }
  }
});

test('mcp_managed owner mcp-settings.mjs is wired through consumeMcpEvent into renderer-events', () => {
  const entry = runtimeEventEntry('mcp_managed');
  assert.equal(entry.owner, 'mcp-settings.mjs');
  assert.equal(entry.handler.trim().split(/[\s(]/)[0], 'mcpAnswer');
  const settingsSource = readSource('mcp-settings.mjs');
  assert.ok(settingsSource, 'mcp-settings.mjs must exist');
  assert.match(settingsSource, /export function mcpAnswer\(frame, sessionId\) \{\s*if \(frame\?\.event !== 'runtime' \|\| frame\?\.data\?\.type !== 'mcp_managed'\) return null;/);
  const mcpSource = readSource('renderer-mcp.mjs');
  assert.ok(mcpSource, 'renderer-mcp.mjs must exist');
  assert.match(mcpSource, /import\s*\{[^}]*\bmcpAnswer\b[^}]*\}\s*from\s*'\.\/mcp-settings\.mjs'/);
  assert.match(mcpSource, /function consumeMcpEvent\(frame\) \{\s*const answer = mcpAnswer\(frame, mcpSession\(\)\);/);
  const eventsSource = readSource('renderer-events.mjs');
  assert.ok(eventsSource, 'renderer-events.mjs must exist');
  assert.match(eventsSource, /if \(deps\.consumeMcpEvent\(frame\)\) return;/);
  assert.ok(wiredSplitHandler('renderer-mcp.mjs', 'consumeMcpEvent'), 'renderer.mjs must wire consumeMcpEvent from renderer-mcp.mjs into renderer-events');
  const matching = {
    event: 'runtime', session_id: 'matrix',
    data: { type: 'mcp_managed', requester_session_id: 'matrix', query_id: 'q9', response: { servers: [] } },
  };
  assert.deepEqual(mcpAnswer(matching, 'matrix'), { queryId: 'q9', response: { servers: [] } });
  assert.equal(mcpAnswer(matching, 'other-session'), null);
  assert.equal(mcpAnswer({ ...matching, data: { ...matching.data, type: 'other_event' } }, 'matrix'), null);
});

test('session_updated owner renderer-events.mjs delegates projection to state.mjs applySessionMetadata', () => {
  const entry = runtimeEventEntry('session_updated');
  assert.equal(entry.owner, 'renderer-events.mjs');
  assert.match(entry.handler, /applySessionMetadata/);
  const eventsSource = readSource('renderer-events.mjs');
  assert.ok(eventsSource, 'renderer-events.mjs must exist');
  assert.match(eventsSource, /import\s*\{[^}]*\bapplySessionMetadata\b[^}]*\}\s*from\s*'\.\/state\.mjs'/);
  assert.match(eventsSource, /if \(event\.type === 'session_updated'\) \{/);
  assert.match(eventsSource, /applySessionMetadata\(deps\.current, event\.session\)/);
  assert.equal(typeof stateModule.applySessionMetadata, 'function');
});

test('renderer-events records unknown runtime frames per session and exposes the count in diagnostics', () => {
  const events = readSource('renderer-events.mjs') ?? '';
  assert.ok(events.includes('createScopedUnknownEventDiagnostics'), 'renderer-events must create scoped unknown diagnostics');
  assert.match(events, /if \(frame\?\.event === 'runtime'\) unknownEvents\.record\(frame\.session_id, frame\.data\?\.type\)/);
  assert.match(events, /unknownRuntimeEventCount\(api, sessionId\)/);
  assert.ok(!/console\.(?:warn|error|log)\([^\n]*unknown/i.test(events), 'unknown events must not be logged');
  assert.ok(!/toast\([^\n]*unknown/i.test(events), 'unknown events must not raise a toast');
  const appState = readSource('renderer-app-state.mjs') ?? '';
  assert.match(appState, /unknownRuntimeEventCount\(deps\.api, deps\.current\?\.session\?\.id\)/);
  assert.ok(appState.includes('未知 Runtime 事件'), 'diagnostics view must expose the safe unknown count');
  const mainSource = readSource('main.cjs') ?? '';
  assert.ok(mainSource.includes("'event-registry.mjs'"), 'main.cjs must serve the newly imported event-registry module');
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

test('scoped unknown diagnostics isolate windows and sessions and store only counts', () => {
  const windowA = createScopedUnknownEventDiagnostics();
  const windowB = createScopedUnknownEventDiagnostics();
  const secretType = 'future_event_token_sk-secret123456';
  windowA.record('session-a', secretType);
  windowA.record('session-a', 'another_unknown');
  windowA.record('session-b', secretType);
  windowA.record('session-a', 'turn_answered');
  windowA.record('session-a', 'settings_loaded');
  windowA.record('session-a', '');
  windowA.record('session-a', null);
  windowA.record({ session_id: 'x' }, secretType);

  assert.deepEqual(windowA.snapshot('session-a'), { count: 2 });
  assert.deepEqual(windowA.snapshot('session-b'), { count: 1 });
  assert.deepEqual(windowA.snapshot(), { count: 4 });
  assert.deepEqual(windowA.snapshot(''), { count: 1 });
  assert.deepEqual(windowA.snapshot('missing'), { count: 0 });
  assert.deepEqual(windowB.snapshot(), { count: 0 });
  assert.deepEqual(windowB.snapshot('session-a'), { count: 0 });
  assert.deepEqual(Object.keys(windowA.snapshot('session-a')), ['count']);
  assert.equal(JSON.stringify(windowA.snapshot()).includes('future_event'), false);
  assert.equal(JSON.stringify(windowA.snapshot('session-a')).includes('session-a'), false);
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
  // mcp-settings.mjs owns this query answer; renderer-mcp.mjs consumes it.
  mcp_managed: {
    sample: {
      type: 'mcp_managed', query_id: 'q1', requester_session_id: 'matrix', response: { servers: [] },
    },
    run: (base, event) => mcpAnswer({ event: 'runtime', session_id: 'matrix', data: event }, 'matrix'),
    check: answer => {
      assert.ok(answer, 'mcp_managed must be recognized as the owned query answer');
      assert.equal(answer.queryId, 'q1');
      assert.deepEqual(answer.response, { servers: [] });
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
    .filter(([type, entry]) => TRANSCRIPT_OWNERS.has(entry.owner)
      || entry.owner === 'skills-settings.mjs'
      || entry.owner === 'mcp-settings.mjs'
      || (DELEGATED_TRANSCRIPT_OWNERS.has(type) && DELEGATED_TRANSCRIPT_OWNERS.get(type) === entry.owner))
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
