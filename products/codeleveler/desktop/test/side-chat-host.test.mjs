import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, writeFileSync, readdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { installSideChat } = require('../src/side-chat-host.cjs');
const { AttachmentIngress } = require('../src/attachment-ingress.cjs');
const { SNAPSHOT_VERSIONED_COMMANDS } = require('../src/command-policy.gen.cjs');

const parentId = 'main-session-1';
const sourceId = '/store/source.sqlite';
const normalSnapshot = {
  id: parentId,
  repository: '/repo/project',
  execution_workspace: undefined,
  configured_model: { provider: 'mock', model: 'm1' },
  model: { provider: 'mock', model: 'old' },
  mode: 'assisted',
  messages: [{ role: 'user', content: 'SECRET MAIN BODY' }],
};
const botSnapshot = {
  id: parentId,
  repository: undefined,
  execution_workspace: undefined,
  identity: { kind: 'bot', id: 'bot-1', name: 'Momo' },
  model: { provider: 'mock', model: 'm1' },
  mode: 'assisted',
};

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function fakeBridge(respond, close = () => Promise.resolve(), status = () => ({ event: 'connection', state: 'connected', runtime: { state: 'unverified' } })) {
  const calls = [];
  const bridge = {
    calls,
    closed: false,
    options: null,
    async request(method, params) {
      calls.push({ method, params });
      return respond(method, params, bridge);
    },
    status() { return status(bridge); },
    close() {
      bridge.closed = true;
      return close(bridge);
    },
  };
  return bridge;
}

function harness({ snapshot = normalSnapshot, sideRespond, sideStatus, main, authority, file, managedBase = '/managed/base', onClose, pickFile, createAttachmentIngress } = {}) {
  const handlers = new Map();
  const events = [];
  const bridges = [];
  let sideResponder = sideRespond || (async (method, params, bridge) => {
    if (method === 'connect') return { source_id: sourceId, runtime_info: {} };
    if (method === 'create_identified') {
      const session = { ...snapshot, id: 'side-session-1', repository: params.managed_workspace_base ? null : snapshot.repository, goal: '' };
      sideResponder.created = params;
      return { session };
    }
    if (method === 'open') return { source_id: sourceId, session: { ...snapshot, id: params.session_id } };
    if (method === 'snapshot') return { ...snapshot, id: params.session_id };
    if (method === 'deliver') return null;
    if (method === 'bots') return { type: 'chat', bot_id: 'bot-1', session_id: 'bot-side-1', created: true, bot: { sessions: [
      { session_id: parentId, source_id: sourceId, workspace_kind: 'projectless' },
      { session_id: 'bot-side-1', source_id: sourceId, workspace_kind: 'projectless' },
    ] } };
    return {};
  });
  const mainCalls = [];
  const mainBridge = main || { async request(method, params) { mainCalls.push({ method, params }); if (method === 'snapshot') return snapshot; return {}; } };
  let currentAuthority = authority || { sourceId, sessionId: parentId };
  const tmp = file || path.join(mkdtempSync(path.join(tmpdir(), 'side-chat-')), 'side-chat.json');
  const host = installSideChat({
    handle: (channel, fn) => handlers.set(channel, fn),
    getAuthority: () => currentAuthority,
    mainBridge,
    createBridge: options => {
      const bridge = fakeBridge(sideResponder, onClose, sideStatus);
      bridge.options = options;
      bridges.push(bridge);
      return bridge;
    },
    send: payload => events.push(payload),
    file: tmp,
    getManagedWorkspaceBase: () => managedBase,
    ...(pickFile ? { pickFile } : {}),
    ...(createAttachmentIngress ? { createAttachmentIngress } : {}),
    randomId: () => 'side-' + (bridges.length + 1),
  });
  const call = request => handlers.get('desktop:side-chat')(request);
  return { call, handlers, events, bridges, mainBridge, mainCalls, file: tmp, host, setAuthority: value => { currentAuthority = value; } };
}

test('every request validates kind, owner source and the really selected main session', async () => {
  const h = harness();
  await assert.rejects(h.call(null), /Invalid side chat request/);
  await assert.rejects(h.call({ action: 'list', parentId, sourceId, extra: 1 }), /Invalid side chat request/);
  await assert.rejects(h.call({ action: 'nope', parentId, sourceId }), /Invalid side chat request/);
  await assert.rejects(h.call({ action: 'list', parentId: 'other', sourceId }), /selected main session/);
  await assert.rejects(h.call({ action: 'list', parentId, sourceId: '/other' }), /selected main session/);
  h.setAuthority({ sourceId, sessionId: 'other' });
  await assert.rejects(h.call({ action: 'list', parentId, sourceId }), /selected main session/);
  assert.equal(h.bridges.length, 0, 'a rejected request never spawns a side bridge');
});

test('create uses an independent bridge, same workspace, current main model, safe permissions and persists only association', async () => {
  const h = harness();
  const created = await h.call({ action: 'create', parentId, sourceId, requestId: 'req-1' });
  assert.equal(created.sideId, 'side-1');
  assert.equal(created.sourceId, sourceId);
  assert.equal(created.sessionId, 'side-session-1');
  assert.equal(created.session.id, 'side-session-1');
  assert.ok(created.title);
  assert.equal(h.bridges.length, 1);
  const side = h.bridges[0];
  assert.deepEqual(side.calls.filter(c => c.method === 'connect')[0].params, { workspace: '/repo/project' });
  const create = side.calls.find(c => c.method === 'create_identified');
  assert.ok(typeof create.params.request_id === 'string' && create.params.request_id.length > 0);
  assert.notEqual(create.params.request_id, 'req-1');
  assert.deepEqual(create.params.model, { provider: 'mock', model: 'm1' });
  assert.equal(Object.hasOwn(create.params, 'mode'), false, 'no permission escalation');
  assert.equal(mainCalls(h).filter(c => c.method === 'create_identified').length, 0, 'main bridge never creates the side session');
  const persisted = readFileSync(h.file, 'utf8');
  assert.equal(persisted.includes('SECRET MAIN BODY'), false);
  assert.equal(persisted.includes('messages'), false);
  const listed = await h.call({ action: 'list', parentId, sourceId });
  assert.deepEqual(listed.items, [{ sideId: 'side-1', title: created.title, sessionId: 'side-session-1', sourceId }]);
  assert.deepEqual(readdirSync(path.dirname(h.file)).filter(name => name.includes('.tmp')), []);
});

function mainCalls(h) { return h.mainCalls || []; }

test('side events reach only onSideChat payloads and never the main event sink', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'req-1' });
  h.bridges[0].options.onEvent({ event: 'runtime', session_id: 'side-session-1', data: { type: 'session_updated' } });
  assert.equal(h.events.length, 1);
  assert.equal(h.events[0].sideId, 'side-1');
  assert.equal(h.events[0].parentId, parentId);
  assert.equal(h.events[0].sourceId, sourceId);
  assert.equal(h.events[0].frame.event, 'runtime');
});

test('a failed side creation releases its bridge and persists nothing', async () => {
  const h = harness({ sideRespond: async method => { if (method === 'create_identified') throw new Error('boom'); return { source_id: sourceId }; } });
  await assert.rejects(h.call({ action: 'create', parentId, sourceId, requestId: 'req-1' }), /boom/);
  assert.equal(h.bridges[0].closed, true);
  assert.deepEqual((await h.call({ action: 'list', parentId, sourceId })).items, []);
});

test('concurrent create with the same requestId shares one side session', async () => {
  const gate = deferred();
  let created = 0;
  const h = harness({ sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') { created += 1; await gate.promise; return { session: { ...normalSnapshot, id: 'side-session-1' } }; }
    return {};
  } });
  const first = h.call({ action: 'create', parentId, sourceId, requestId: 'same' });
  const second = h.call({ action: 'create', parentId, sourceId, requestId: 'same' });
  gate.resolve();
  const [a, b] = await Promise.all([first, second]);
  assert.equal(created, 1);
  assert.equal(a.sideId, b.sideId);
  assert.equal(h.bridges.length, 1);
});

test('bot side uses open_chat new_session with the same bot identity and workspace, never normal fork', async () => {
  const h = harness({ snapshot: botSnapshot, sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'bots') {
      assert.equal(params.request.type, 'open_chat');
      assert.equal(params.request.bot_ref, 'bot-1');
      assert.equal(params.request.new_session, true);
      assert.deepEqual(params.request.placement, { kind: 'projectless' });
      return { type: 'chat', bot_id: 'bot-1', session_id: 'bot-side-1', created: true, bot: { sessions: [
        { session_id: parentId, source_id: sourceId, workspace_kind: 'projectless' },
        { session_id: 'bot-side-1', source_id: sourceId, workspace_kind: 'projectless' },
      ] } };
    }
    if (method === 'open') return { source_id: sourceId, session: { ...botSnapshot, id: 'bot-side-1' } };
    return {};
  } });
  const created = await h.call({ action: 'create', parentId, sourceId, requestId: 'req-b', botId: 'bot-1' });
  assert.equal(created.sessionId, 'bot-side-1');
  const side = h.bridges[0];
  assert.equal(side.calls.some(c => ['create_identified', 'create', 'fork_session'].includes(c.method)), false);
  assert.equal(side.calls.find(c => c.method === 'open').params.session_id, 'bot-side-1');
  assert.equal(side.calls.find(c => c.method === 'open').params.source_id, sourceId);
});

test('bot ownership and cross-store session are rejected', async () => {
  const wrongBot = harness({ snapshot: botSnapshot });
  await assert.rejects(wrongBot.call({ action: 'create', parentId, sourceId, requestId: 'r', botId: 'other-bot' }), /bot|identity/i);
  const wrongStore = harness({ snapshot: botSnapshot, sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'bots') return { type: 'chat', bot_id: 'bot-1', session_id: 'bot-side-1', created: true, bot: { sessions: [
      { session_id: parentId, source_id: sourceId, workspace_kind: 'projectless' },
      { session_id: 'bot-side-1', source_id: '/other/source', workspace_kind: 'projectless' },
    ] } };
    return {};
  } });
  await assert.rejects(wrongStore.call({ action: 'create', parentId, sourceId, requestId: 'r', botId: 'bot-1' }), /source|store|归属|会话/i);
  const normalWithBot = harness();
  await assert.rejects(normalWithBot.call({ action: 'create', parentId, sourceId, requestId: 'r', botId: 'bot-1' }), /bot|identity/i);
});

test('deliver restricts commands and session, rejects attachments, and preserves desktop deliver results', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const envelope = {
    command_id: 'c1', session_id: 'side-session-1', expected_version: null, issued_at: new Date().toISOString(),
    command: { type: 'submit_message', session_id: 'side-session-1', content: 'follow up' },
  };
  const ok = await h.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope });
  assert.deepEqual(ok, { ok: true });
  const side = h.bridges[0];
  assert.deepEqual(side.calls.find(c => c.method === 'deliver').params, { envelope });

  await assert.rejects(h.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope: { ...envelope, session_id: parentId, command: { ...envelope.command, session_id: parentId } } }), /session/i);
  await assert.rejects(h.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope: { ...envelope, command: { type: 'run_user_shell', session_id: 'side-session-1', command: 'ls' } } }), /Unsupported|side chat/i);
  await assert.rejects(h.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope: { ...envelope, command: { ...envelope.command, attachments: [{ id: 'x', kind: 'image' }] } } }), /attachment/i);

  const failing = harness({ sideRespond: async (method) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') return { session: { ...normalSnapshot, id: 'side-session-1' } };
    if (method === 'deliver') throw Object.assign(new Error('not accepted'), { kind: 'rejected' });
    return {};
  } });
  await failing.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const delivered = await failing.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope });
  assert.deepEqual(delivered, { ok: false, error: { message: 'not accepted', kind: 'rejected' } });
});

test('snapshot returns the bound side session and source from the side bridge only', async () => {
  const h = harness();
  const created = await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const result = await h.call({ action: 'snapshot', parentId, sourceId, sideId: created.sideId });
  assert.equal(result.source_id, sourceId);
  assert.equal(result.session.id, created.sessionId);
  const side = h.bridges[0];
  assert.deepEqual(side.calls.find(c => c.method === 'snapshot').params, { session_id: created.sessionId });
  assert.equal(mainCalls(h).filter(c => c.method === 'snapshot').every(c => c.params.session_id === parentId), true,
    'main bridge only verifies the selected main session');

  await assert.rejects(h.call({ action: 'snapshot', parentId, sourceId, sideId: 'unknown' }), /not associated|not connected/i);
  await assert.rejects(h.call({ action: 'snapshot', parentId: 'other', sourceId, sideId: created.sideId }), /selected main session/i);
  await assert.rejects(h.call({ action: 'snapshot', parentId, sourceId: '/other', sideId: created.sideId }), /selected main session/i);
  await assert.rejects(h.call({ action: 'snapshot', parentId, sourceId, sideId: created.sideId, extra: true }), /Invalid side chat request/);
});

test('snapshot accepts the wrapped bridge session shape and rejects a mismatched source or session', async () => {
  const wrapped = harness({ sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') return { session: { ...normalSnapshot, id: 'side-session-1' } };
    if (method === 'snapshot') return { source_id: sourceId, session: { ...normalSnapshot, id: params.session_id } };
    return {};
  } });
  const created = await wrapped.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const result = await wrapped.call({ action: 'snapshot', parentId, sourceId, sideId: created.sideId });
  assert.equal(result.source_id, sourceId);
  assert.equal(result.session.id, 'side-session-1');

  for (const response of [
    { source_id: '/other/source', session: { ...normalSnapshot, id: 'side-session-1' } },
    { source_id: sourceId, session: { ...normalSnapshot, id: 'other-session' } },
    { source_id: sourceId, session: null },
  ]) {
    const bad = harness({ sideRespond: async (method, params) => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') return { session: { ...normalSnapshot, id: 'side-session-1' } };
      if (method === 'snapshot') return response;
      return {};
    } });
    await bad.call({ action: 'create', parentId, sourceId, requestId: 'r' });
    await assert.rejects(bad.call({ action: 'snapshot', parentId, sourceId, sideId: 'side-1' }), /source|session|来源|会话|不一致/i);
  }
});

test('snapshot revalidates current main authority and connection binding across concurrent work', async () => {
  const gate = deferred();
  const h = harness({ sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') return { session: { ...normalSnapshot, id: 'side-session-1' } };
    if (method === 'snapshot') { await gate.promise; return { ...normalSnapshot, id: params.session_id }; }
    return {};
  } });
  const created = await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const pending = h.call({ action: 'snapshot', parentId, sourceId, sideId: created.sideId });
  h.setAuthority({ sourceId, sessionId: 'other-main' });
  gate.resolve();
  await assert.rejects(pending, /selected main session|binding|association/i);
  assert.equal(h.bridges[0].calls.filter(c => c.method === 'snapshot').length, 1);

  const closed = harness({ sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') return { session: { ...normalSnapshot, id: 'side-session-1' } };
    if (method === 'open') return { source_id: sourceId, session: { ...normalSnapshot, id: params.session_id } };
    return {};
  } });
  await closed.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  await closed.call({ action: 'close', parentId, sourceId, sideId: 'side-1' });
  await assert.rejects(closed.call({ action: 'snapshot', parentId, sourceId, sideId: 'side-1' }), /not connected/i);
  assert.equal(closed.bridges[0].calls.some(c => c.method === 'snapshot'), false);
});

test('deliver allows empty attachments, rejects foreign attachments and follows validateEnvelope session conventions', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const command = (type, extra = {}) => ({
    command_id: `c-${type}`, session_id: 'side-session-1', expected_version: null, issued_at: new Date().toISOString(),
    command: { type, session_id: 'side-session-1', ...extra },
  });
  const deliver = envelope => h.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope });

  assert.deepEqual(await deliver(command('submit_message', { content: 'hi', attachments: [] })), { ok: true });
  assert.deepEqual(await deliver(command('steer_current_turn', { content: 'steer', attachments: [] })), { ok: true });
  assert.deepEqual(await deliver(command('submit_user_input', { content: 'secret', attachments: [], secret_captures: [], plaintext_secret_ack: false })), { ok: true });
  assert.deepEqual(await deliver(command('steer_user_input', { content: 'secret', attachments: [], secret_captures: [], plaintext_secret_ack: false })), { ok: true });
  assert.deepEqual(await deliver({ ...command('answer_clarification', { request_id: 'q1', answer: 'yes' }), command: { type: 'answer_clarification', request_id: 'q1', answer: 'yes' } }), { ok: true });

  const foreign = { id: 'att-1', kind: 'image', name: 'a.png', mime_type: 'image/png', size_bytes: 3, sha256: 'a'.repeat(64), width: null, height: null };
  await assert.rejects(deliver(command('submit_message', { content: 'hi', attachments: [foreign] })), /attachment|附件/i);
  await assert.rejects(deliver(command('steer_current_turn', { content: 'steer', attachments: [foreign] })), /attachment|附件/i);
  await assert.rejects(deliver(command('submit_user_input', { content: 'secret', attachments: [foreign], secret_captures: [], plaintext_secret_ack: false })), /attachment|附件/i);
  await assert.rejects(deliver(command('answer_clarification', { request_id: 'q1', answer: 'yes', attachments: [foreign] })), /attachment|附件/i);

  const mismatch = command('submit_message', { content: 'hi' });
  mismatch.command.session_id = parentId;
  await assert.rejects(deliver(mismatch), /session/i);
  const badEnvelope = command('submit_message', { content: 'hi' });
  badEnvelope.session_id = parentId;
  badEnvelope.command.session_id = parentId;
  await assert.rejects(deliver(badEnvelope), /session/i);
  assert.equal(h.bridges[0].calls.filter(c => c.method === 'deliver').length, 5);
});

test('deliver permits existing bound side chat commands without bypassing envelope validation', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const deliver = command => h.call({
    action: 'deliver', parentId, sourceId, sideId: 'side-1',
    envelope: {
      command_id: `c-${command.type}`, session_id: 'side-session-1',
      expected_version: SNAPSHOT_VERSIONED_COMMANDS.includes(command.type) ? 0 : null,
      issued_at: new Date().toISOString(), command,
    },
  });
  const commands = [
    { type: 'select_model', session_id: 'side-session-1', model: { provider: 'mock', model: 'm2' } },
    { type: 'set_thinking_level', session_id: 'side-session-1', level: 'high' },
    { type: 'set_permission_profile', session_id: 'side-session-1', mode: 'assisted' },
    { type: 'set_product_axes', session_id: 'side-session-1', work_profile: 'coding', collaboration: 'chat' },
    { type: 'approval_decision', request_id: 'a1', decision: 'approve_once', session_id: 'side-session-1' },
    { type: 'query_session_history', session_id: 'side-session-1' },
    { type: 'query_context', session_id: 'side-session-1', query_id: 'q1' },
    { type: 'query_usage', session_id: 'side-session-1', query_id: 'q2', scope: 'session', utc_offset_minutes: 0 },
    { type: 'query_tool_output', session_id: 'side-session-1', query_id: 'q3', call_id: 'call-1', offset: 0, max_bytes: 128 },
    { type: 'query_observability', session_id: 'side-session-1', query_id: 'q4', center_seq: null, before: 0, after: 0 },
    { type: 'query_budget', session_id: 'side-session-1', query_id: 'q5' },
    { type: 'list_skills', session_id: 'side-session-1', query_id: 'q6' },
    { type: 'run_review', session_id: 'side-session-1', focus: 'review', scope: { kind: 'auto' } },
  ];
  for (const command of commands) assert.deepEqual(await deliver(command), { ok: true }, command.type);
  await assert.rejects(deliver({ type: 'run_user_shell', session_id: 'side-session-1', command: 'ls' }), /Unsupported|side chat/i);
  await assert.rejects(deliver({ type: 'rename_session', session_id: 'side-session-1', name: 'x' }), /Unsupported|side chat/i);
  await assert.rejects(deliver({ type: 'submit_message', session_id: 'side-session-1', content: '' }), /Invalid message/i);
  assert.equal(h.bridges[0].calls.filter(c => c.method === 'deliver').length, commands.length);
});

test('close releases only the side connection, keeps the association, and open restores by owner', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const side = h.bridges[0];
  assert.equal(typeof side.options.onEvent, 'function');
  assert.deepEqual(await h.call({ action: 'close', parentId, sourceId, sideId: 'side-1' }), { ok: true });
  assert.equal(side.closed, true);
  assert.equal(side.calls.some(c => /cancel|delete/.test(c.method)), false, 'close does not cancel the runtime session');
  assert.equal((await h.call({ action: 'list', parentId, sourceId })).items.length, 1);

  await assert.rejects(h.call({ action: 'open', parentId: 'someone-else', sourceId, sideId: 'side-1' }), /selected main session/);
  const h2 = harness({ file: h.file });
  await assert.rejects(h2.call({ action: 'open', parentId, sourceId: '/other/source', sideId: 'side-1' }), /selected main session/);
  const reopened = await h2.call({ action: 'open', parentId, sourceId, sideId: 'side-1' });
  assert.equal(reopened.sessionId, 'side-session-1');
  assert.equal(reopened.sideId, 'side-1');
  assert.equal(reopened.session.id, 'side-session-1');
  assert.equal(h2.bridges.length, 1);
  assert.deepEqual(h2.bridges[0].calls.find(c => c.method === 'connect').params, { workspace: '/repo/project' });
  assert.deepEqual(h2.bridges[0].calls.find(c => c.method === 'open').params, { source_id: sourceId, session_id: 'side-session-1' });
});

test('app exit closes every side connection while leaving the main bridge to main cleanup', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r1' });
  await Promise.resolve();
  await h.call({ action: 'list', parentId, sourceId });
  await h.host.closeAll();
  assert.equal(h.bridges[0].closed, true);
});

test('create accepts the real bootstrap without source_id but still rejects an explicit source conflict', async () => {
  const ok = harness();
  const created = await ok.call({ action: 'create', parentId, sourceId, requestId: 'req-bootstrap' });
  assert.equal(created.sideId, 'side-1');
  assert.equal(created.sourceId, sourceId);
  assert.equal(created.sessionId, 'side-session-1');

  const conflict = harness({ sideRespond: async method => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') return {
      source_id: '/other/source',
      session: { ...normalSnapshot, id: 'side-session-1' },
    };
    return {};
  } });
  await assert.rejects(conflict.call({ action: 'create', parentId, sourceId, requestId: 'req-conflict' }), /来源|source|不一致/i);
  assert.equal(conflict.bridges[0].closed, true);
  assert.deepEqual((await conflict.call({ action: 'list', parentId, sourceId })).items, []);
});

test('bot side rejects a bots response whose returned session is not in the requested projectless source', async () => {
  const h = harness({ snapshot: botSnapshot, sideRespond: async method => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'bots') return {
      type: 'chat', bot_id: 'bot-1', session_id: 'bot-side-1', created: true,
      bot: { sessions: [
        { session_id: parentId, source_id: sourceId, workspace_kind: 'projectless' },
        { session_id: 'bot-side-1', source_id: sourceId, workspace_kind: 'project' },
      ] },
    };
    if (method === 'open') return { source_id: sourceId, session: { ...botSnapshot, id: 'bot-side-1' } };
    return {};
  } });
  await assert.rejects(h.call({ action: 'create', parentId, sourceId, requestId: 'req-bot-placement', botId: 'bot-1' }), /工作区|workspace|不一致|projectless/i);
  assert.equal(h.bridges[0].closed, true);
});

test('close releases by the bound triple even after the selected main session switched', async () => {
  const h = harness();
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const side = h.bridges[0];
  h.setAuthority({ sourceId, sessionId: 'other-main' });
  await assert.rejects(h.call({ action: 'close', parentId: 'other-main', sourceId, sideId: 'side-1' }), /not associated|selected main/i);
  assert.equal(side.closed, false);
  assert.deepEqual(await h.call({ action: 'close', parentId, sourceId, sideId: 'side-1' }), { ok: true });
  assert.equal(side.closed, true);
  h.setAuthority({ sourceId, sessionId: parentId });
  assert.equal((await h.call({ action: 'list', parentId, sourceId })).items.length, 1, 'close keeps the association');
});

test('close and failed creation tolerate Bridge.close returning nothing or throwing', async () => {
  const h = harness({ onClose: () => undefined });
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  assert.deepEqual(await h.call({ action: 'close', parentId, sourceId, sideId: 'side-1' }), { ok: true });
  assert.equal(h.bridges[0].closed, true);

  const failing = harness({
    onClose: () => undefined,
    sideRespond: async method => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') throw new Error('boom');
      return {};
    },
  });
  await assert.rejects(failing.call({ action: 'create', parentId, sourceId, requestId: 'r' }), /boom/);
  assert.equal(failing.bridges[0].closed, true);

  const throwing = harness({ onClose: () => { throw new Error('close exploded'); } });
  await throwing.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  assert.deepEqual(await throwing.call({ action: 'close', parentId, sourceId, sideId: 'side-1' }), { ok: true });
  assert.equal(throwing.bridges[0].closed, true);
});

test('a creation failing after the main session switched still releases its bridge and persists nothing', async () => {
  const gate = deferred();
  const h = harness({ sideRespond: async method => {
    if (method === 'connect') { await gate.promise; return { source_id: sourceId }; }
    if (method === 'create_identified') throw new Error('boom');
    return {};
  } });
  const pending = h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  h.setAuthority({ sourceId, sessionId: 'other-main' });
  gate.resolve();
  await assert.rejects(pending, /boom/);
  assert.equal(h.bridges[0].closed, true);
  h.setAuthority({ sourceId, sessionId: parentId });
  assert.deepEqual((await h.call({ action: 'list', parentId, sourceId })).items, []);
});

test('side titles are a persistent per-owner short sequence and never copy snapshot content', async () => {
  let created = 0;
  const h = harness({
    snapshot: { ...normalSnapshot, title: 'LEAKED MAIN TITLE', goal: 'LEAKED MAIN GOAL' },
    sideRespond: async (method, params) => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') {
        created += 1;
        return { session: { ...normalSnapshot, id: `side-session-${created}`, title: '引用上下文消息', goal: '用户提问内容' } };
      }
      if (method === 'open') return { source_id: sourceId, session: { ...normalSnapshot, id: params.session_id } };
      return {};
    },
  });
  const first = await h.call({ action: 'create', parentId, sourceId, requestId: 'req-1' });
  const second = await h.call({ action: 'create', parentId, sourceId, requestId: 'req-2' });
  assert.equal(first.title, '旁问 1');
  assert.equal(second.title, '旁问 2');
  assert.equal(/LEAKED|引用上下文|用户提问/.test(`${first.title}${second.title}`), false);
  const h2 = harness({
    file: h.file,
    sideRespond: async (method, params) => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') return { session: { ...normalSnapshot, id: 'side-session-3' } };
      if (method === 'open') return { source_id: sourceId, session: { ...normalSnapshot, id: params.session_id } };
      return {};
    },
  });
  const third = await h2.call({ action: 'create', parentId, sourceId, requestId: 'req-3' });
  assert.equal(third.title, '旁问 3');
  const listed = await h2.call({ action: 'list', parentId, sourceId });
  assert.deepEqual(listed.items.map(item => item.title), ['旁问 1', '旁问 2', '旁问 3']);
  assert.equal(new Set(listed.items.map(item => item.title)).size, 3);
});

test('create rejects the removed title and quote fields without spawning a bridge', async () => {
  const h = harness();
  await assert.rejects(h.call({ action: 'create', parentId, sourceId, requestId: 'r', title: 'x' }), /Invalid side chat request/);
  await assert.rejects(h.call({ action: 'create', parentId, sourceId, requestId: 'r', quote: 'x' }), /Invalid side chat request/);
  assert.equal(h.bridges.length, 0);
});

test('runtime creation gets a fresh random request id and only Host records are reused', async () => {
  const runtimeSessions = new Map([['normal-request-id', 'existing-normal-session']]);
  const runtimeRequests = [];
  let created = 0;
  const h = harness({ sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') {
      runtimeRequests.push(params.request_id);
      created += 1;
      if (runtimeSessions.has(params.request_id)) return { session: { ...normalSnapshot, id: runtimeSessions.get(params.request_id) } };
      return { session: { ...normalSnapshot, id: `side-session-${created}` } };
    }
    if (method === 'open') return { source_id: sourceId, session: { ...normalSnapshot, id: params.session_id } };
    return {};
  } });
  const createdSide = await h.call({ action: 'create', parentId, sourceId, requestId: 'normal-request-id' });
  assert.notEqual(runtimeRequests[0], 'normal-request-id');
  assert.notEqual(createdSide.sessionId, 'existing-normal-session');
  assert.equal(createdSide.sessionId, 'side-session-1');
  const replay = await h.call({ action: 'create', parentId, sourceId, requestId: 'normal-request-id' });
  assert.equal(runtimeRequests.length, 1, 'Host reuses its own recorded association');
  assert.equal(replay.sideId, createdSide.sideId);
  assert.equal(replay.sessionId, createdSide.sessionId);
  const other = await h.call({ action: 'create', parentId, sourceId, requestId: 'second-request-id' });
  assert.notEqual(runtimeRequests[1], 'second-request-id');
  assert.notEqual(runtimeRequests[1], runtimeRequests[0]);
  assert.notEqual(other.sessionId, createdSide.sessionId);
});

test('create rejects a runtime session that is the main session itself for normal and bot sides', async () => {
  const normal = harness({ sideRespond: async method => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') return { session: { ...normalSnapshot, id: parentId } };
    return {};
  } });
  await assert.rejects(normal.call({ action: 'create', parentId, sourceId, requestId: 'r' }), /主会话|parent|相同/i);
  assert.equal(normal.bridges[0].closed, true);
  assert.deepEqual((await normal.call({ action: 'list', parentId, sourceId })).items, []);

  const bot = harness({ snapshot: botSnapshot, sideRespond: async method => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'bots') return { type: 'chat', bot_id: 'bot-1', session_id: parentId, created: true, bot: { sessions: [
      { session_id: parentId, source_id: sourceId, workspace_kind: 'projectless' },
    ] } };
    return {};
  } });
  await assert.rejects(bot.call({ action: 'create', parentId, sourceId, requestId: 'r', botId: 'bot-1' }), /主会话|parent|相同/i);
  assert.equal(bot.bridges[0].closed, true);
  assert.deepEqual((await bot.call({ action: 'list', parentId, sourceId })).items, []);
});

test('task index projection hides only associated side sessions by source_id and sessionId', async () => {
  const h = harness();
  const created = await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const index = {
    tasks: [
      { id: created.sessionId, source_id: sourceId, title: '旁问泄露标题' },
      { id: created.sessionId, source_id: '/other/source', title: '其他来源同 id' },
      { id: 'main-session-1', source_id: sourceId, title: '主会话' },
    ],
    source_errors: [{ source_id: '/broken/source', kind: 'storage', message: 'bad' }],
  };
  const projected = h.host.projectTaskIndex(index);
  assert.deepEqual(projected.tasks, [index.tasks[1], index.tasks[2]]);
  assert.equal(projected.tasks.some(task => task.id === created.sessionId && task.source_id === sourceId), false);
  assert.deepEqual(projected.source_errors, index.source_errors);
  assert.equal(index.tasks.length, 3, 'projection never mutates the runtime index');
  assert.equal((await h.call({ action: 'list', parentId, sourceId })).items.length, 1, 'side history stays reopenable');
});

test('create and open return that side bridge status snapshot without inventing success and keep seq monotonic', async () => {
  let state = 'reconnecting';
  let statusCalls = 0;
  const h = harness({ sideStatus: () => {
    statusCalls += 1;
    return { event: 'connection', state, attempt: 1, runtime: { state: 'handshaking' } };
  } });
  const created = await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  assert.equal(statusCalls, 1, 'status comes from the side bridge');
  assert.equal(created.connection.event, 'connection');
  assert.equal(created.connection.state, 'reconnecting', 'non-connected state is preserved');
  assert.equal(created.connection.attempt, 1);
  assert.deepEqual(created.connection.runtime, { state: 'handshaking' });
  assert.equal(typeof created.connection.seq, 'number');

  const bridge = h.bridges[0];
  bridge.options.onState({ event: 'connection', state: 'connected', runtime: { state: 'ready' } });
  const event = h.events.at(-1);
  assert.equal(event.frame.event, 'connection');
  assert.equal(event.frame.state, 'connected');
  assert.equal(typeof event.frame.seq, 'number');
  assert.equal(event.frame.seq, created.connection.seq + 1);

  state = 'connected';
  const reopened = await h.call({ action: 'open', parentId, sourceId, sideId: created.sideId });
  assert.equal(statusCalls, 2);
  assert.equal(reopened.connection.state, 'connected');
  assert.equal(reopened.connection.seq, event.frame.seq, 'snapshot aligns with the latest emitted state');
});

test('automatic reconnect failure reaches only its side owner as visible connection state', async () => {
  let first = 0;
  const h = harness({ sideRespond: async (method, params) => {
    if (method === 'connect') return { source_id: sourceId };
    if (method === 'create_identified') { first += 1; return { session: { ...normalSnapshot, id: `side-session-${first}` } }; }
    if (method === 'open') return { source_id: sourceId, session: { ...normalSnapshot, id: params.session_id } };
    return {};
  } });
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r1' });
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r2' });
  const [bridgeA, bridgeB] = h.bridges;
  bridgeA.options.onState({ event: 'connection', state: 'reconnecting', attempt: 2, retry_in_ms: 1000 });
  assert.equal(h.events.length, 1);
  assert.deepEqual({ sideId: h.events[0].sideId, parentId: h.events[0].parentId, sourceId: h.events[0].sourceId },
    { sideId: 'side-1', parentId, sourceId });
  assert.equal(h.events[0].frame.event, 'connection');
  assert.equal(h.events[0].frame.state, 'reconnecting');
  bridgeA.options.onEvent({ event: 'runtime', session_id: 'side-session-1', data: { type: 'notice' } });
  assert.equal(h.events.length, 2);
  assert.equal(h.events[1].sideId, 'side-1');
  bridgeB.options.onEvent({ event: 'runtime', session_id: 'side-session-2', data: { type: 'notice' } });
  assert.equal(h.events.length, 3);
  assert.equal(h.events[2].sideId, 'side-2');
  bridgeA.options.onState({ event: 'connection', state: 'failed', message: '无法连接 Runtime，请重试' });
  const failure = h.events.at(-1);
  assert.equal(failure.sideId, 'side-1');
  assert.equal(failure.frame.event, 'connection');
  assert.equal(failure.frame.state, 'failed');
  assert.match(failure.frame.message, /无法连接 Runtime|请重试/);
  assert.equal(bridgeA.closed, true);
  assert.equal(bridgeB.closed, false, 'another side stays untouched');
  const countAfterFailure = h.events.length;
  assert.equal(countAfterFailure, 4);
  bridgeA.options.onEvent({ event: 'runtime', session_id: 'side-session-1', data: { type: 'late' } });
  bridgeA.options.onState({ event: 'connection', state: 'failed', message: 'late failure' });
  assert.equal(h.events.length, countAfterFailure, 'released side emits nothing further');
});

test('side attachment actions validate exact request shapes and require an owned connected side', async () => {
  const h = harness({ pickFile: async () => '/tmp/picked.png' });
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const base = { parentId, sourceId, sideId: 'side-1' };
  for (const request of [
    { action: 'chooseAttachment', ...base, extra: true },
    { action: 'pasteAttachment', ...base, name: 'a.png' },
    { action: 'pasteAttachment', ...base, name: 'a.png', data_base64: 'aGVsbG8=', extra: true },
    { action: 'pasteAttachment', ...base, name: '', data_base64: 'aGVsbG8=' },
    { action: 'pasteAttachment', ...base, name: 'a.png', data_base64: '' },
    { action: 'discardUpload', ...base },
    { action: 'discardUpload', ...base, importId: 'x', extra: true },
    { action: 'discardUpload', ...base, importId: '' },
  ]) await assert.rejects(h.call(request), /Invalid side chat request|Invalid pasted attachment|Invalid upload discard/);
  await assert.rejects(h.call({ action: 'chooseAttachment', parentId, sourceId, sideId: 'unknown' }), /not connected|not associated/i);
  await assert.rejects(h.call({ action: 'chooseAttachment', parentId: 'other', sourceId, sideId: 'side-1' }), /selected main session/i);
  await assert.rejects(h.call({ action: 'chooseAttachment', parentId, sourceId: '/other', sideId: 'side-1' }), /selected main session/i);
  await h.call({ action: 'close', ...base });
  await assert.rejects(h.call({ action: 'chooseAttachment', ...base }), /not connected/i);
});

test('each side connection owns an isolated attachment ingress and never routes through main', async () => {
  const fileText = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
  const h = harness({
    snapshot: { ...normalSnapshot, vision: true },
    pickFile: async () => `/picked/side.png`,
    createAttachmentIngress: options => new AttachmentIngress({
      ...options, readFile: async picked => ({ name: picked.split('/').pop(), data_base64: fileText }),
    }),
    sideRespond: async (method, params, bridge) => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') {
        const index = h.bridges.length;
        return { session: { ...normalSnapshot, vision: true, id: `side-session-${index}` } };
      }
      if (method === 'deliver') {
        const envelope = params.envelope;
        if (envelope.command.type === 'add_attachment_data') {
          globalThis.queueMicrotask(() => bridge.options.onEvent({
            event: 'runtime', session_id: envelope.session_id,
            data: { type: 'attachment_added', command_id: envelope.command_id, attachment: {
              id: `att-${envelope.session_id}`, kind: 'image', name: envelope.command.name,
              mime_type: 'image/png', size_bytes: 3, sha256: 'a'.repeat(64), width: null, height: null,
            } },
          }));
        }
        return null;
      }
      return {};
    },
  });
  const first = await h.call({ action: 'create', parentId, sourceId, requestId: 'r1' });
  const second = await h.call({ action: 'create', parentId, sourceId, requestId: 'r2' });
  const picked = await h.call({ action: 'chooseAttachment', parentId, sourceId, sideId: first.sideId });
  assert.equal(picked.ok, true);
  assert.equal(picked.status, 'ready');
  assert.equal(picked.attachment.id, `att-${first.sessionId}`);
  const sideDeliveries = h.bridges.map(bridge => bridge.calls.filter(call => call.method === 'deliver'));
  assert.equal(sideDeliveries[0].length, 1);
  assert.equal(sideDeliveries[0][0].params.envelope.command.type, 'add_attachment_data');
  assert.equal(sideDeliveries[1].length, 0);
  assert.equal(mainCalls(h).filter(call => call.method === 'deliver').length, 0, 'side upload never reaches main');

  const ref = picked.attachment;
  const envelope = (sessionId, extra = {}) => ({
    command_id: 'c1', session_id: sessionId, expected_version: null, issued_at: new Date().toISOString(),
    command: { type: 'submit_message', session_id: sessionId, content: 'hi', attachments: [ref] },
  });
  assert.deepEqual(await h.call({ action: 'deliver', parentId, sourceId, sideId: first.sideId, envelope: envelope(first.sessionId) }), { ok: true });
  await assert.rejects(
    h.call({ action: 'deliver', parentId, sourceId, sideId: second.sideId, envelope: envelope(second.sessionId) }),
    /attachment|附件/i,
    'attachment from one side is rejected by another side',
  );
  await assert.rejects(
    h.call({ action: 'deliver', parentId, sourceId, sideId: second.sideId, envelope: envelope(first.sessionId) }),
    /session/i,
  );
  assert.equal(h.bridges[0].calls.filter(call => call.method === 'deliver').length, 2);
  assert.equal(h.bridges[1].calls.filter(call => call.method === 'deliver').length, 0);

  const pasted = await h.call({ action: 'pasteAttachment', parentId, sourceId, sideId: second.sideId, name: 'pasted.png', data_base64: fileText });
  assert.equal(pasted.ok, true);
  assert.equal(pasted.status, 'ready');
  assert.equal(pasted.attachment.id, `att-${second.sessionId}`);
  const badPaste = await h.call({ action: 'pasteAttachment', parentId, sourceId, sideId: second.sideId, name: 'pasted.png', data_base64: 'aGVsbG8=' }).catch(error => error);
  assert.match(badPaste.message, /仅支持|图片/);
});

test('side deliver applies its own vision capability and attachment errors do not leak', async () => {
  const fakeRead = { readFile: async picked => ({ name: picked.split('/').pop(), data_base64: 'iVBORw0KGgo=' }) };
  const h = harness({
    snapshot: { ...normalSnapshot, vision: false },
    pickFile: async () => '/picked/a.png',
    createAttachmentIngress: options => new AttachmentIngress({ ...options, ...fakeRead }),
    sideRespond: async (method, params, bridge) => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') return { session: { ...normalSnapshot, vision: params.vision === true, id: 'side-session-1' } };
      if (method === 'deliver') {
        const envelope = params.envelope;
        if (envelope.command.type === 'add_attachment_data') {
          globalThis.queueMicrotask(() => bridge.options.onEvent({
            event: 'runtime', session_id: envelope.session_id,
            data: { type: 'attachment_added', command_id: envelope.command_id, attachment: {
              id: 'att-1', kind: 'image', name: envelope.command.name, mime_type: 'image/png',
              size_bytes: 3, sha256: 'b'.repeat(64), width: null, height: null,
            } },
          }));
        }
        return null;
      }
      return {};
    },
  });
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const picked = await h.call({ action: 'chooseAttachment', parentId, sourceId, sideId: 'side-1' });
  assert.equal(picked.ok, true);
  const envelope = {
    command_id: 'c1', session_id: 'side-session-1', expected_version: null, issued_at: new Date().toISOString(),
    command: { type: 'submit_message', session_id: 'side-session-1', content: 'hi', attachments: [picked.attachment] },
  };
  await assert.rejects(h.call({ action: 'deliver', parentId, sourceId, sideId: 'side-1', envelope }), /视觉|图片|vision/i);

  const vision = harness({
    snapshot: { ...normalSnapshot, vision: true },
    pickFile: async () => '/picked/a.png',
    createAttachmentIngress: options => new AttachmentIngress({ ...options, ...fakeRead }),
    sideRespond: async (method, params, bridge) => {
      if (method === 'connect') return { source_id: sourceId };
      if (method === 'create_identified') return { session: { ...normalSnapshot, vision: true, id: 'side-session-1' } };
      if (method === 'deliver') {
        const current = params.envelope;
        if (current.command.type === 'add_attachment_data') {
          globalThis.queueMicrotask(() => bridge.options.onEvent({
            event: 'runtime', session_id: current.session_id,
            data: { type: 'attachment_added', command_id: current.command_id, attachment: {
              id: 'att-v', kind: 'image', name: current.command.name, mime_type: 'image/png',
              size_bytes: 3, sha256: 'c'.repeat(64), width: null, height: null,
            } },
          }));
        }
        return null;
      }
      return {};
    },
  });
  await vision.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const allowed = await vision.call({ action: 'chooseAttachment', parentId, sourceId, sideId: 'side-1' });
  assert.equal(await vision.call({
    action: 'deliver', parentId, sourceId, sideId: 'side-1',
    envelope: {
      command_id: 'c1', session_id: 'side-session-1', expected_version: null, issued_at: new Date().toISOString(),
      command: { type: 'submit_message', session_id: 'side-session-1', content: 'hi', attachments: [allowed.attachment] },
    },
  }).then(result => result.ok), true);
});

test('discardUpload releases only its own side unknown wait', async () => {
  const fileText = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
  const { AttachmentIngress } = require('../src/attachment-ingress.cjs');
  const h = harness({
    pickFile: async () => '/picked/a.png',
    createAttachmentIngress: options => new AttachmentIngress({ ...options, deadlineMs: 5 }),
  });
  await h.call({ action: 'create', parentId, sourceId, requestId: 'r' });
  const pending = await h.call({ action: 'pasteAttachment', parentId, sourceId, sideId: 'side-1', name: 'a.png', data_base64: fileText });
  assert.equal(pending.status, 'unknown');
  assert.ok(pending.import_id);
  await assert.rejects(h.call({ action: 'discardUpload', parentId, sourceId, sideId: 'side-1', importId: 'wrong' }), /放弃|unknown/i);
  assert.deepEqual(await h.call({ action: 'discardUpload', parentId, sourceId, sideId: 'side-1', importId: pending.import_id }), { ok: true });
  await assert.rejects(h.call({ action: 'discardUpload', parentId, sourceId, sideId: 'side-1', importId: pending.import_id }), /放弃|unknown/i);
});
