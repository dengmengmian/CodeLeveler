const { randomUUID } = require('node:crypto');
const { closeSync, existsSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, rmSync, writeSync } = require('node:fs');
const path = require('node:path');
const { validateEnvelope } = require('./security.cjs');
const { AttachmentIngress } = require('./attachment-ingress.cjs');

const SIDE_CHAT_CHANNEL = 'desktop:side-chat';
const SIDE_CHAT_EVENT_CHANNEL = 'desktop:side-chat-event';
const ALLOWED_ACTIONS = new Set(['list', 'create', 'open', 'snapshot', 'deliver', 'close', 'chooseAttachment', 'pasteAttachment', 'discardUpload']);
const SIDE_ATTACHMENT_ACTIONS = new Set(['chooseAttachment', 'pasteAttachment', 'discardUpload']);
const MAX_UPLOAD_BASE64 = (20 * 1024 * 1024 * 4) / 3 + 8;
const SIDE_DELIVER_COMMANDS = new Set([
  'submit_message', 'steer_current_turn', 'cancel_current_turn', 'interrupt_current_turn',
  'submit_user_input', 'steer_user_input', 'select_model', 'set_thinking_level',
  'set_permission_profile', 'set_product_axes', 'approval_decision', 'answer_clarification',
  'definition_trust_decision', 'query_session_history', 'query_context', 'query_usage',
  'query_tool_output', 'query_observability', 'query_budget', 'list_skills', 'get_skill',
  'run_review', 'cancel_review', 'query_review_report', 'list_reviews', 'query_review_scopes',
  'request_diff',
]);
const MAX_ID = 4096;
const DEFAULT_SIDE_TITLE = '侧边聊天';
const LEGACY_DEFAULT_SIDE_TITLE = /^旁问 [0-9]+$/;
const MAX_TITLE_CODE_POINTS = 80;
const MAX_TITLE_UTF16_LENGTH = MAX_TITLE_CODE_POINTS * 2;
const TITLE_FORBIDDEN = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff]/;
const TITLE_BLANK = /^[\s\u00ad\u034f\u061c\u115f\u1160\u180b-\u180f\u200b-\u200f\u202a-\u202e\u2060-\u206f\u2800\u3164\ufeff\uffa0]*$/u;
// Title candidates are renderer input: a single visible line without control,
// bidi or invisible characters, bounded in UTF-16 before counting code points,
// and matched against the whitespace-folded message content before the Host
// can use it as metadata.
function normalizeWhitespace(value) {
  return value.replace(/\s+/gu, ' ').trim();
}
function validTitleCandidate(value) {
  if (typeof value !== 'string' || value.length > MAX_TITLE_UTF16_LENGTH) return false;
  if (TITLE_BLANK.test(value) || TITLE_FORBIDDEN.test(value)) return false;
  let codePoints = 0;
  for (const _ of value) {
    codePoints += 1;
    if (codePoints > MAX_TITLE_CODE_POINTS) return false;
  }
  return codePoints > 0;
}

function id(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_ID;
}
function exactKeys(value, keys) {
  return !!value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}
function assertRequest(request) {
  if (!request || typeof request !== 'object' || Array.isArray(request) || !ALLOWED_ACTIONS.has(request.action)) {
    throw new Error('Invalid side chat request');
  }
  if (SIDE_ATTACHMENT_ACTIONS.has(request.action)) {
    const keys = request.action === 'chooseAttachment'
      ? ['action', 'parentId', 'sourceId', 'sideId']
      : request.action === 'pasteAttachment'
        ? ['action', 'parentId', 'sourceId', 'sideId', 'name', 'data_base64']
        : ['action', 'parentId', 'sourceId', 'sideId', 'importId'];
    if (!exactKeys(request, keys)) throw new Error('Invalid side chat request');
    if (!id(request.parentId) || !id(request.sourceId) || !id(request.sideId)) throw new Error('Invalid side chat request');
    if (request.action === 'pasteAttachment') {
      if (typeof request.name !== 'string' || !request.name || request.name.length > 1024) throw new Error('Invalid pasted attachment');
      if (typeof request.data_base64 !== 'string' || !request.data_base64 || request.data_base64.length > MAX_UPLOAD_BASE64) throw new Error('Invalid pasted attachment');
    }
    if (request.action === 'discardUpload' && !id(request.importId)) throw new Error('Invalid upload discard');
    return request;
  }
  const required = ['action', 'parentId', 'sourceId'];
  const optional = [];
  if (request.action === 'create') optional.push('requestId', 'botId');
  if (request.action === 'open' || request.action === 'close' || request.action === 'snapshot') optional.push('sideId');
  if (request.action === 'deliver') optional.push('sideId', 'envelope', 'titleCandidate');
  const keys = Object.keys(request);
  const needed = request.action === 'create' ? ['action', 'parentId', 'sourceId', 'requestId']
    : request.action === 'list' ? required
      : request.action === 'deliver' ? ['action', 'parentId', 'sourceId', 'sideId', 'envelope']
        : ['action', 'parentId', 'sourceId', 'sideId'];
  if (keys.length < needed.length || keys.some(key => !required.includes(key) && !optional.includes(key)) || needed.some(key => !Object.hasOwn(request, key))) {
    throw new Error('Invalid side chat request');
  }
  if (!id(request.parentId) || !id(request.sourceId)) throw new Error('Invalid side chat request');
  if (request.action === 'create' && !id(request.requestId)) throw new Error('Invalid side chat request');
  if (request.botId !== undefined && !id(request.botId)) throw new Error('Invalid side chat request');
  if (['open', 'close', 'deliver', 'snapshot'].includes(request.action) && !id(request.sideId)) throw new Error('Invalid side chat request');
  return request;
}

// The association file is metadata only: it binds one side session to its
// main owner (source + session), never stores message content, and is replaced
// atomically so a crash leaves either the previous or the next complete file.
class AssociationStore {
  constructor(file) {
    this.file = file;
    this.associations = this.read();
  }
  read() {
    try {
      const data = JSON.parse(readFileSync(this.file, 'utf8'));
      if (!data || data.version !== 1 || !Array.isArray(data.associations)) return [];
      return data.associations.filter(item => item && typeof item === 'object' && !Array.isArray(item)
        && id(item.sideId) && id(item.parentId) && id(item.sourceId) && id(item.sessionId)
        && item.sessionId !== item.parentId
        && typeof item.title === 'string' && item.title.length > 0 && item.title.length <= 512
        && (item.titleFinal === undefined || typeof item.titleFinal === 'boolean')
        && (item.requestId === undefined || id(item.requestId))
        && (item.botId === undefined || id(item.botId)))
        .map(item => {
          const legacyDefault = item.titleFinal === undefined && LEGACY_DEFAULT_SIDE_TITLE.test(item.title);
          const title = legacyDefault ? DEFAULT_SIDE_TITLE : item.title;
          const titleFinal = item.titleFinal !== undefined
            ? item.titleFinal
            : (legacyDefault || title === DEFAULT_SIDE_TITLE ? undefined : true);
          return {
            sideId: item.sideId, parentId: item.parentId, sourceId: item.sourceId,
            sessionId: item.sessionId,
            title,
            ...(titleFinal === undefined ? {} : { titleFinal }),
            ...(item.requestId === undefined ? {} : { requestId: item.requestId }),
            ...(item.botId === undefined ? {} : { botId: item.botId }),
          };
        });
    } catch { return []; }
  }
  write() {
    mkdirSync(path.dirname(this.file), { recursive: true });
    const temp = `${this.file}.${process.pid}.${randomUUID()}.tmp`;
    const body = JSON.stringify({ version: 1, associations: this.associations });
    let fd;
    try {
      fd = openSync(temp, 'wx', 0o600);
      writeSync(fd, body);
      fsyncSync(fd);
      closeSync(fd); fd = undefined;
      renameSync(temp, this.file);
    } finally {
      if (fd !== undefined) { try { closeSync(fd); } catch { /* already closed */ } }
      rmSync(temp, { force: true });
    }
  }
  owned(parentId, sourceId) {
    return this.associations.filter(item => item.parentId === parentId && item.sourceId === sourceId);
  }
  findOwner(sideId, parentId, sourceId) {
    return this.associations.find(item => item.sideId === sideId && item.parentId === parentId && item.sourceId === sourceId) ?? null;
  }
  findByRequest(parentId, sourceId, requestId) {
    return this.associations.find(item => item.parentId === parentId && item.sourceId === sourceId && item.requestId === requestId) ?? null;
  }
  add(item) {
    this.associations.push(item);
    try { this.write(); }
    catch (error) { this.associations.pop(); throw error; }
  }
  finalizeTitle(item, title) {
    // The in-process title is accepted before persistence; a failed disk write
    // must not let a later question take ownership of the accepted title.
    item.title = title;
    item.titleFinal = true;
    this.write();
  }
}

function sessionKey(sourceId, sessionId) {
  return JSON.stringify([sourceId, sessionId]);
}
function projectTaskIndex(index, associations) {
  if (!index || typeof index !== 'object' || !Array.isArray(index.tasks)) return index;
  const hidden = new Set();
  for (const item of associations) {
    if (item && id(item.sourceId) && id(item.sessionId)) hidden.add(sessionKey(item.sourceId, item.sessionId));
  }
  if (!hidden.size) return index;
  const tasks = index.tasks.filter(task => !(task && typeof task.source_id === 'string'
    && typeof task.id === 'string' && hidden.has(sessionKey(task.source_id, task.id))));
  if (tasks.length === index.tasks.length) return index;
  return { ...index, tasks };
}
function summary(item, snapshot, connection) {
  return {
    sideId: item.sideId,
    title: item.title,
    sessionId: item.sessionId,
    sourceId: item.sourceId,
    session: snapshot,
    ...(connection ? { connection } : {}),
  };
}
function workspacePlan(snapshot) {
  if (typeof snapshot?.repository === 'string' && snapshot.repository) {
    return { kind: 'project', workspace: snapshot.repository };
  }
  if (typeof snapshot?.execution_workspace === 'string' && snapshot.execution_workspace) {
    return { kind: 'managed', workspace: null };
  }
  return { kind: 'projectless', workspace: null };
}

function installSideChat({
  handle, getAuthority, mainBridge, createBridge, send, file,
  getManagedWorkspaceBase = () => null, randomId = () => randomUUID(),
  pickFile, createAttachmentIngress = options => new AttachmentIngress(options),
}) {
  const store = new AssociationStore(file);
  const active = new Map();
  const pendingCreates = new Map();
  const locks = new Map();

  function withLock(key, action) {
    const previous = locks.get(key) ?? Promise.resolve();
    const next = previous.catch(() => {}).then(action);
    const tail = next.catch(() => {});
    locks.set(key, tail);
    tail.finally(() => { if (locks.get(key) === tail) locks.delete(key); });
    return next;
  }

  async function verifyMain(request) {
    const authority = getAuthority();
    if (!authority || request.sourceId !== authority.sourceId || request.parentId !== authority.sessionId) {
      throw new Error('Side chat request does not match the selected main session');
    }
    const snapshot = await mainBridge.request('snapshot', { session_id: request.parentId });
    if (!snapshot || snapshot.id !== request.parentId) throw new Error('Main session is not selected');
    return snapshot;
  }

  function settleClose(bridge) {
    try { return Promise.resolve(bridge.close()); }
    catch (error) { return Promise.reject(error); }
  }

  function release(sideId, expected = {}) {
    const connection = active.get(sideId);
    if (!connection) return false;
    if (expected.bridge && connection.bridge !== expected.bridge) return false;
    if (expected.parentId !== undefined && connection.parentId !== expected.parentId) return false;
    if (expected.sourceId !== undefined && connection.sourceId !== expected.sourceId) return false;
    active.delete(sideId);
    connection.attachments?.activate(null);
    settleClose(connection.bridge).catch(() => {});
    return true;
  }

  function bindAttachments(connection, session) {
    if (!id(connection.sourceId) || !id(session?.id) || !id(connection.sideId)) return;
    if (!connection.attachments) {
      connection.attachments = createAttachmentIngress({
        pickFile,
        deliver: envelope => {
          if (active.get(connection.sideId) !== connection) throw new Error('Side chat is not connected');
          return connection.bridge.request('deliver', { envelope });
        },
      });
    }
    connection.attachments.activate({
      sourceId: connection.sourceId,
      sessionId: session.id,
      vision: session.vision === true,
    });
  }

  function connectionSnapshot(connection) {
    let status = null;
    try { status = typeof connection.bridge.status === 'function' ? connection.bridge.status() : null; }
    catch { status = null; }
    const base = status && typeof status === 'object' && !Array.isArray(status) ? status : {};
    return {
      ...base,
      event: 'connection',
      state: typeof base.state === 'string' && base.state ? base.state : 'connecting',
      runtime: base.runtime && typeof base.runtime === 'object' && !Array.isArray(base.runtime)
        ? base.runtime : { state: 'unverified' },
      seq: connection.stateSeq,
    };
  }

  function spawnSide({ item, plan }) {
    let bridge;
    const owned = () => {
      const connection = active.get(item.sideId);
      if (!connection || connection.bridge !== bridge) return null;
      if (connection.parentId !== item.parentId || connection.sourceId !== item.sourceId) return null;
      return connection;
    };
    const payload = frame => ({ sideId: item.sideId, parentId: item.parentId, sourceId: item.sourceId, frame });
    bridge = createBridge({
      onEvent: frame => {
        const connection = owned();
        if (!connection) return;
        connection.attachments?.observe(frame);
        send(payload(frame));
      },
      onState: state => {
        const connection = owned();
        if (!connection || !state || typeof state !== 'object') return;
        connection.stateSeq += 1;
        send(payload({ ...state, event: 'connection', seq: connection.stateSeq }));
        if (state.state === 'failed') release(item.sideId, { bridge, parentId: item.parentId, sourceId: item.sourceId });
      },
    });
    const connection = { ...item, bridge, plan, stateSeq: 0, attachments: null };
    active.set(item.sideId, connection);
    return connection;
  }

  async function attach(item, snapshot, existingConnection) {
    const plan = workspacePlan(snapshot);
    if (existingConnection) {
      try {
        const session = await existingConnection.bridge.request('snapshot', { session_id: item.sessionId });
        if (session?.id === item.sessionId) {
          bindAttachments(existingConnection, session);
          return summary(item, session, connectionSnapshot(existingConnection));
        }
      } catch { /* a stale side connection is replaced below */ }
      release(item.sideId, { bridge: existingConnection.bridge });
    }
    const connection = spawnSide({ item, plan });
    try {
      const connected = await connection.bridge.request('connect', { workspace: plan.workspace });
      if (connected?.source_id !== item.sourceId) throw new Error('旁问连接来源与主会话不一致，已拒绝打开以免串库');
      const opened = await connection.bridge.request('open', { source_id: item.sourceId, session_id: item.sessionId });
      if (opened?.source_id !== item.sourceId || opened?.session?.id !== item.sessionId) throw new Error('旁问会话与关联记录不一致');
      bindAttachments(connection, opened.session);
      return summary(item, opened.session, connectionSnapshot(connection));
    } catch (error) {
      release(item.sideId, { bridge: connection.bridge });
      throw error;
    }
  }

  async function openOwned(request, snapshot, existingConnection) {
    const item = store.findOwner(request.sideId, request.parentId, request.sourceId);
    if (!item) throw new Error('Side chat is not associated with this session');
    return attach(item, snapshot, existingConnection);
  }

  async function createSide(request, mainSnapshot) {
    const identity = mainSnapshot.identity;
    const isBot = identity?.kind === 'bot' && id(identity?.id);
    if (request.botId !== undefined) {
      if (!isBot || identity.id !== request.botId) throw new Error('Invalid bot identity for side chat');
    }
    if (isBot && !id(request.botId)) throw new Error('Bot session requires its bot identity');
    if (request.botId !== undefined && !isBot) throw new Error('Invalid bot identity for side chat');

    const existing = store.findByRequest(request.parentId, request.sourceId, request.requestId);
    if (existing) {
      if ((existing.botId ?? undefined) !== (request.botId ?? undefined)) throw new Error('Side chat request identity conflicts with the recorded session');
      return openOwned({ ...request, sideId: existing.sideId }, mainSnapshot);
    }

    const plan = workspacePlan(mainSnapshot);
    const sideId = randomId();
    const runtimeRequestId = randomUUID();
    const pendingItem = { sideId, parentId: request.parentId, sourceId: request.sourceId, sessionId: '', title: '' };
    const connection = spawnSide({ item: pendingItem, plan });
    const { bridge } = connection;
    const rejectMainSession = sessionId => {
      if (sessionId === request.parentId) throw new Error('旁问会话不能与主会话相同（parent session reuse）');
    };
    const persist = (item, session) => {
      item.title = DEFAULT_SIDE_TITLE;
      store.add(item);
      connection.sessionId = item.sessionId;
      connection.title = item.title;
      bindAttachments(connection, session);
      return summary(item, session, connectionSnapshot(connection));
    };
    try {
      const connected = await bridge.request('connect', { workspace: plan.workspace });
      if (connected?.source_id !== request.sourceId) throw new Error('旁问连接来源与主会话不一致，已拒绝创建以免串库');
      let item;
      if (isBot) {
        const placement = plan.kind === 'project' ? { kind: 'project', path: plan.workspace }
          : plan.kind === 'managed' ? { kind: 'session_workspace', base: getManagedWorkspaceBase() }
            : { kind: 'projectless' };
        if (placement.kind === 'session_workspace' && !id(placement.base)) throw new Error('无法解析旁问工作区');
        const expectedKind = plan.kind === 'project' ? 'project' : plan.kind === 'managed' ? 'managed' : 'projectless';
        const response = await bridge.request('bots', {
          request: {
            type: 'open_chat', bot_ref: identity.id, new_session: true,
            placement, request_id: runtimeRequestId,
          },
          query_id: randomUUID(),
        });
        if (response?.type !== 'chat' || response?.bot_id !== identity.id || !id(response?.session_id)) {
          throw new Error('Bot 旁问返回了无效的会话身份');
        }
        rejectMainSession(response.session_id);
        const sessions = Array.isArray(response.bot?.sessions) ? response.bot.sessions : [];
        const parent = sessions.find(session => session.session_id === request.parentId);
        const created = sessions.find(session => session.session_id === response.session_id);
        if (!parent || parent.source_id !== request.sourceId || !created || created.source_id !== request.sourceId) {
          throw new Error('Bot 旁问会话归属或来源不一致，已拒绝以免串库');
        }
        if (parent.workspace_kind !== expectedKind || created.workspace_kind !== expectedKind) {
          throw new Error('Bot 旁问会话工作区类型与所选 placement 不一致，已拒绝以免串库');
        }
        const opened = await bridge.request('open', { source_id: request.sourceId, session_id: response.session_id });
        if (opened?.source_id !== request.sourceId || opened?.session?.id !== response.session_id) {
          throw new Error('Bot 旁问会话与来源不一致');
        }
        rejectMainSession(opened.session.id);
        item = {
          sideId, parentId: request.parentId, sourceId: request.sourceId,
          sessionId: response.session_id, title: '',
          requestId: request.requestId, botId: identity.id,
        };
        return persist(item, opened.session);
      }
      const model = mainSnapshot.configured_model ?? mainSnapshot.model ?? null;
      const params = { goal: '', request_id: runtimeRequestId, model };
      if (plan.kind !== 'project') {
        const base = getManagedWorkspaceBase();
        if (!id(base)) throw new Error('无法解析旁问工作区');
        params.managed_workspace_base = base;
      }
      if (mainSnapshot.mode === 'request_approval') params.mode = 'request_approval';
      const created = await bridge.request('create_identified', params);
      if (created?.source_id !== undefined && created.source_id !== request.sourceId) {
        throw new Error('旁问会话与主来源不一致，已拒绝以免串库');
      }
      if (!id(created?.session?.id)) throw new Error('旁问会话创建结果无效');
      rejectMainSession(created.session.id);
      if (created.session.identity?.kind === 'bot') throw new Error('普通旁问会话不能绑定 Bot 身份');
      item = {
        sideId, parentId: request.parentId, sourceId: request.sourceId,
        sessionId: created.session.id, title: '', requestId: request.requestId,
      };
      return persist(item, created.session);
    } catch (error) {
      release(sideId, { bridge });
      throw error;
    }
  }

  async function snapshotSide(request) {
    return withLock(request.sideId, async () => {
      const item = store.findOwner(request.sideId, request.parentId, request.sourceId);
      if (!item) throw new Error('Side chat is not associated with this session');
      const connection = active.get(request.sideId);
      if (!connection) throw new Error('Side chat is not connected');
      if (connection.parentId !== item.parentId || connection.sourceId !== item.sourceId
        || connection.sessionId !== item.sessionId) {
        throw new Error('Side chat is not associated with this session');
      }
      const result = await connection.bridge.request('snapshot', { session_id: item.sessionId });
      let session;
      if (result && typeof result === 'object' && !Array.isArray(result) && Object.hasOwn(result, 'session')) {
        session = result.session;
        if (!session || typeof session !== 'object' || Array.isArray(session) || session.id !== item.sessionId) {
          throw new Error('旁问会话与关联记录不一致');
        }
        if (result.source_id !== item.sourceId) throw new Error('旁问快照来源与主会话不一致');
      } else if (result && typeof result === 'object' && !Array.isArray(result) && id(result.id)) {
        session = result;
        if (session.id !== item.sessionId) throw new Error('旁问会话与关联记录不一致');
      } else {
        throw new Error('旁问会话快照无效');
      }
      if (active.get(request.sideId) !== connection) throw new Error('Side chat binding changed');
      const authority = getAuthority();
      if (!authority || request.sourceId !== authority.sourceId || request.parentId !== authority.sessionId) {
        throw new Error('Side chat request does not match the selected main session');
      }
      if (!store.findOwner(request.sideId, request.parentId, request.sourceId)) {
        throw new Error('Side chat is not associated with this session');
      }
      return { session, source_id: item.sourceId };
    });
  }

  async function deliverSide(request) {
    const connection = active.get(request.sideId);
    if (!connection) throw new Error('Side chat is not connected');
    if (connection.parentId !== request.parentId || connection.sourceId !== request.sourceId) {
      throw new Error('Side chat is not associated with this session');
    }
    const envelope = request.envelope;
    if (!envelope || typeof envelope !== 'object' || Array.isArray(envelope)) throw new Error('Invalid command envelope');
    if (envelope.session_id !== connection.sessionId) {
      throw new Error('Side chat command session does not match');
    }
    if (!SIDE_DELIVER_COMMANDS.has(envelope.command?.type)) throw new Error('Unsupported side chat command');
    if (envelope.command && typeof envelope.command === 'object'
      && envelope.command.session_id !== undefined
      && envelope.command.session_id !== connection.sessionId) {
      throw new Error('Side chat command session does not match');
    }
    validateEnvelope(envelope, (sessionId, ref) => connection.attachments?.authorize(sessionId, ref) ?? false);
    if (['submit_message', 'submit_user_input'].includes(envelope.command.type)
      && envelope.command.attachments?.length
      && connection.attachments?.selected?.vision !== true) {
      throw new Error('当前模型不支持图片，请切换到视觉模型或移除附件');
    }
    const command = envelope.command;
    const hasCandidate = request.titleCandidate !== undefined;
    if (hasCandidate) {
      if (command.type !== 'submit_message' && command.type !== 'submit_user_input') {
        throw new Error('titleCandidate is only supported for question submissions');
      }
      if (!validTitleCandidate(request.titleCandidate)) throw new Error('Invalid title candidate');
      const normalizedContent = normalizeWhitespace(typeof command.content === 'string' ? command.content : '');
      if (!normalizedContent.includes(request.titleCandidate)) {
        throw new Error('Invalid title candidate: not part of the normalized message');
      }
    }
    const delivered = await connection.bridge.request('deliver', { envelope }).then(
      () => ({ ok: true }),
      error => ({ ok: false, error: { message: error.message, kind: error.kind ?? 'outcome_unknown' } }),
    );
    if (!delivered.ok) return delivered;
    if (command.type !== 'submit_message' && command.type !== 'submit_user_input') return delivered;
    const plaintextAck = command.type === 'submit_user_input' && command.plaintext_secret_ack === true;
    try {
      return await withLock(`title:${request.sideId}`, () => {
        const item = store.findOwner(request.sideId, request.parentId, request.sourceId);
        if (!item) throw new Error('Side chat is not associated with this session');
        if (item.titleFinal === true) {
          return hasCandidate ? { ok: true, title: item.title } : { ok: true };
        }
        const title = !plaintextAck && hasCandidate ? request.titleCandidate : item.title;
        const current = active.get(request.sideId);
        if (current && current.parentId === item.parentId && current.sourceId === item.sourceId
          && current.sessionId === item.sessionId) current.title = title;
        store.finalizeTitle(item, title);
        return hasCandidate ? { ok: true, title } : { ok: true };
      });
    } catch (error) {
      // Persistence errors can carry local paths; only a stable hint crosses IPC.
      return { ok: true, titleError: '标题保存失败' };
    }
  }

  handle(SIDE_CHAT_CHANNEL, async raw => {
    const request = assertRequest(raw);
    if (request.action === 'close') {
      return withLock(request.sideId, () => {
        const item = store.findOwner(request.sideId, request.parentId, request.sourceId);
        if (!item) throw new Error('Side chat is not associated with this session');
        release(request.sideId, { parentId: item.parentId, sourceId: item.sourceId });
        return { ok: true };
      });
    }
    const mainSnapshot = await verifyMain(request);
    switch (request.action) {
      case 'list':
        return { items: store.owned(request.parentId, request.sourceId).map(item => ({
          sideId: item.sideId, title: item.title, sessionId: item.sessionId, sourceId: item.sourceId,
        })) };
      case 'create': {
        const key = `${request.sourceId}\n${request.parentId}\n${request.requestId}\n${request.botId ?? ''}`;
        if (pendingCreates.has(key)) return pendingCreates.get(key);
        const pending = createSide(request, mainSnapshot).finally(() => pendingCreates.delete(key));
        pendingCreates.set(key, pending);
        return pending;
      }
      case 'open':
        return withLock(request.sideId, () => openOwned(request, mainSnapshot, active.get(request.sideId)));
      case 'snapshot':
        return snapshotSide(request);
      case 'deliver':
        return deliverSide(request);
      case 'chooseAttachment':
      case 'pasteAttachment':
      case 'discardUpload': {
        const connection = active.get(request.sideId);
        if (!connection) throw new Error('Side chat is not connected');
        if (connection.parentId !== request.parentId || connection.sourceId !== request.sourceId
          || !store.findOwner(request.sideId, request.parentId, request.sourceId)) {
          throw new Error('Side chat is not associated with this session');
        }
        if (!connection.attachments || !id(connection.sessionId)) throw new Error('Side chat is not associated with this session');
        if (request.action === 'chooseAttachment') return connection.attachments.choose(connection.sessionId);
        if (request.action === 'pasteAttachment') {
          return connection.attachments.importData(connection.sessionId, {
            name: request.name, data_base64: request.data_base64,
          });
        }
        return connection.attachments.discard(connection.sessionId, request.importId);
      }
    }
    throw new Error('Invalid side chat request');
  });

  return {
    projectTaskIndex: index => projectTaskIndex(index, store.associations),
    closeAll: async () => {
      const connections = [...active.values()];
      active.clear();
      connections.forEach(connection => connection.attachments?.activate(null));
      await Promise.allSettled(connections.map(connection => settleClose(connection.bridge)));
    },
  };
}

module.exports = { installSideChat, SIDE_CHAT_CHANNEL, SIDE_CHAT_EVENT_CHANNEL };
