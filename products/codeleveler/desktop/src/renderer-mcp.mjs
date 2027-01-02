// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: MCP page.
// Factory with explicit live-binding accessors passed through `deps`.
import { connectionUsable } from './connection-state.mjs';
import { commandEnvelope } from './state.mjs';
import { formatDateTime } from './schedules.mjs';
import { el, toast, confirmDialog } from './ui.mjs';
import {
  emptyMcpView, mcpStateView, mcpStateDetail, mcpTransportLabel, mcpAdmissionView, mcpCounts, mcpToolRequired, mcpToolSchemaText, mcpFailureCategory,
  specFromForm, formFromSpec, mcpIntentLabel, mcpAnswer, mcpRows, mcpResponseError, mcpListAnswerIsCurrent, mcpServerByName,
} from './mcp-settings.mjs';
import { mcpCatalogTitle, setMcpCatalogAccessor } from './tool-presentation.mjs';
export function createMcpModule(deps) {
/* --------------------------------------------------------------- MCP page */

// Every row, state, tool and failure here comes from one ManageMcp answer on
// the selected session. Configuration is one input; a configured server is
// never painted as connected and a stale answer never overwrites a newer one.

const MCP_QUERY_TIMEOUT_MS = 45000;

// One lifecycle counter, bound owner and recovery flag make every catalog,
// pending answer and auxiliary title belong to one session + source + connection.
let mcpLifecycle = 0;
let mcpBoundSession = null;
let mcpBoundSource = null;

function mcpSource() {
  return typeof deps.currentSource === 'string' && deps.currentSource ? deps.currentSource : null;
}

function refreshMountedToolTitles() {
  if (typeof deps.refreshMountedToolTitles === 'function') deps.refreshMountedToolTitles();
}

/** Drop the catalog and every mounted auxiliary title/aria that came from it. */
function invalidateMcpCatalog() {
  deps.mcpBoard.servers = [];
  deps.mcpBoard.sourceId = null;
  deps.mcpBoard.loaded = false;
  deps.mcpBoard.selected = null;
  deps.mcpRowsSignature = null;
  refreshMountedToolTitles();
}

// The live projection chat tool cards read for auxiliary titles. It carries
// only the current board; lookups are recomputed on every render and never
// cached by tool name. A reset board, a different session/source or an
// unconfirmed answer makes the lookup fall back to the plain server/tool label.
function mcpCatalogProjection() {
  const board = deps.mcpBoard;
  return {
    loaded: board.loaded === true,
    sessionId: board.sessionId ?? null,
    currentSessionId: deps.current?.session?.id ?? null,
    currentSource: mcpSource(),
    error: board.error ?? null,
    source: board.sourceId ?? null,
    servers: board.servers,
  };
}

setMcpCatalogAccessor(mcpCatalogProjection);

function mcpSession() {
  return deps.current?.session.id ?? null;
}

function resetMcpProjection() {
  mcpLifecycle += 1;
  const mutation = deps.mcpMutation;
  for (const pending of deps.mcpPending.values()) clearTimeout(pending.timer);
  deps.mcpPending.clear();
  deps.mcpMutation = null;
  // A session switch must not leave a caller awaiting a promise nobody owns.
  if (mutation) mutation.reject(new Error('会话已切换，MCP 操作结果未确认'));
  deps.mcpBoard = emptyMcpView();
  deps.mcpBoard.sourceId = null;
  deps.mcpRowsSignature = null;
  refreshMountedToolTitles();
}

/** Rebind the projection when the selected session or its source changed. The
 *  rows belong to that runtime, so they must not survive a switch. */
function syncMcpSession() {
  const sessionId = mcpSession();
  const sourceId = mcpSource();
  if (mcpBoundSession === sessionId && mcpBoundSource === sourceId) return false;
  resetMcpProjection();
  mcpBoundSession = sessionId;
  mcpBoundSource = sourceId;
  deps.mcpBoard.sessionId = sessionId;
  return true;
}

function resetMcpForSessionChange() {
  resetMcpProjection();
  mcpBoundSession = mcpSession();
  mcpBoundSource = mcpSource();
  deps.mcpBoard.sessionId = mcpBoundSession;
  if (deps.$('settings-dialog').open && deps.settingsSection === 'mcp') {
    paintMcp();
    if (deps.mcpBoard.sessionId) readMcp({ silent: true });
  }
}

function mcpPageOpen() {
  return deps.$('settings-dialog').open && deps.settingsSection === 'mcp';
}

function paintMcp() {
  if (mcpPageOpen()) deps.renderSettings();
}

function stopMcpPolling() {
  if (!deps.mcpPollTimer) return;
  clearInterval(deps.mcpPollTimer);
  deps.mcpPollTimer = null;
}

function openMcpPage() {
  syncMcpSession();
  if (!mcpSession()) {
    paintMcp();
    return;
  }
  if (!deps.mcpPollTimer) {
    deps.mcpPollTimer = setInterval(() => {
      if (deps.settingsSection !== 'mcp' || !deps.$('settings-dialog').open || document.hidden) return;
      if (deps.mcpBoard.busy || deps.mcpBoard.listOutstanding > 0) return;
      readMcp({ silent: deps.mcpBoard.loaded });
    }, 5000);
  }
  if (!deps.mcpBoard.loaded && deps.mcpBoard.listOutstanding === 0) readMcp({ silent: true });
}

function readMcp({ silent = false } = {}) {
  syncMcpSession();
  if (!mcpSession()) return;
  if (!silent) {
    deps.mcpBoard.loading = true;
    deps.mcpBoard.error = null;
    paintMcp();
  }
  void sendMcpRequest({ action: 'list' }, { kind: 'list' });
}

function refreshMcp() {
  if (syncMcpSession()) {
    if (deps.$('settings-dialog').open && deps.settingsSection === 'mcp' && mcpSession()) readMcp({ silent: true });
    return;
  }
  if (!mcpSession()) return;
  if (deps.mcpBoard.busy || deps.mcpBoard.listOutstanding > 0) {
    deps.mcpBoard.refreshQueued = true;
    return;
  }
  readMcp({ silent: deps.mcpBoard.loaded });
}

function mcpSendFailure(queryId, message) {
  const pending = deps.mcpPending.get(queryId);
  if (pending) {
    clearTimeout(pending.timer);
    deps.mcpPending.delete(queryId);
  }
  const mutation = deps.mcpMutation?.queryId === queryId ? deps.mcpMutation : null;
  // An unknown or rejected outcome leaves no title verified anymore.
  if (pending || mutation) invalidateMcpCatalog();
  if (mutation) {
    deps.mcpMutation = null;
    deps.mcpBoard.busy = null;
    deps.mcpBoard.actionError = new Error(message);
    mutation.reject(deps.mcpBoard.actionError);
  }
  if (pending?.kind === 'list') {
    deps.mcpBoard.listOutstanding = Math.max(0, deps.mcpBoard.listOutstanding - 1);
    deps.mcpBoard.loading = false;
    deps.mcpBoard.error = message;
  }
  paintMcp();
}

async function sendMcpRequest(request, { kind = 'list', intent = null, queryId = crypto.randomUUID() } = {}) {
  const sessionId = mcpSession();
  const sourceId = mcpSource();
  if (!sessionId) {
    deps.mcpBoard.error = '先打开一个会话：MCP 管理通过该会话所属的 Runtime 执行。';
    paintMcp();
    return null;
  }
  if (kind === 'list') {
    deps.mcpBoard.lastListQuery = queryId;
    deps.mcpBoard.listOutstanding += 1;
  }
  // Bind the answer to the source + session that exist when the request is
  // sent; bridge frames carry no source id and null is never a match.
  const pending = { kind, intent, queryId, timer: null, sessionId, sourceId, lifecycle: mcpLifecycle };
  pending.timer = setTimeout(() => {
    mcpSendFailure(queryId, 'Runtime 未回答这次 MCP 请求，结果未知；请刷新后再试。');
  }, MCP_QUERY_TIMEOUT_MS);
  deps.mcpPending.set(queryId, pending);
  const command = {
    type: 'manage_mcp',
    requester_session_id: sessionId,
    query_id: queryId,
    request,
  };
  try {
    const result = await deps.api.deliver(commandEnvelope(sessionId, command, deps.current.session.last_sequence ?? 0));
    if (!result?.ok) mcpSendFailure(queryId, result?.error?.message ?? 'Runtime 拒绝了这次 MCP 请求');
    return queryId;
  } catch (error) {
    mcpSendFailure(queryId, error?.message ?? 'MCP 请求发送失败');
    return null;
  }
}

function manageMcp(request, intent, { target = null } = {}) {
  if (deps.mcpBoard.busy) return Promise.reject(new Error('上一个 MCP 操作还在处理中。'));
  const sessionId = mcpSession();
  if (!sessionId) return Promise.reject(new Error('先打开一个会话：MCP 管理通过该会话所属的 Runtime 执行。'));
  deps.mcpBoard.busy = { intent };
  deps.mcpBoard.error = null;
  deps.mcpBoard.actionError = null;
  deps.mcpBoard.notice = null;
  paintMcp();
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    deps.mcpMutation = { queryId, intent, target, resolve, reject };
    void sendMcpRequest(request, { kind: 'mutation', intent, queryId });
  });
}

function consumeMcpEvent(frame) {
  const answer = mcpAnswer(frame, mcpSession());
  if (!answer) return false;
  const pending = deps.mcpPending.get(answer.queryId);
  if (!pending) return false;
  if (!connectionUsable(deps.connectionState)) {
    // A frame that arrives after the stream became unusable cannot verify a catalog.
    mcpTransportLost();
    return true;
  }
  const currentSession = mcpSession();
  const currentSource = mcpSource();
  const sameOwner = typeof pending.sessionId === 'string' && pending.sessionId === currentSession
    && typeof pending.sourceId === 'string' && pending.sourceId !== ''
    && pending.sourceId === currentSource
    && pending.lifecycle === mcpLifecycle;
  if (!sameOwner) {
    // A reply bound to another source/session/lifecycle is never applied.
    mcpSendFailure(answer.queryId, 'MCP 回答与当前会话来源、连接或生命周期不匹配，已忽略。');
    return true;
  }
  clearTimeout(pending.timer);
  deps.mcpPending.delete(answer.queryId);
  const response = answer.response;
  const rows = mcpRows(response);
  const responseError = mcpResponseError(response);
  if (pending.kind === 'list') {
    deps.mcpBoard.listOutstanding = Math.max(0, deps.mcpBoard.listOutstanding - 1);
    if (mcpListAnswerIsCurrent(deps.mcpBoard, answer.queryId)) {
      const firstPaint = !deps.mcpBoard.loaded;
      const wasLoading = deps.mcpBoard.loading;
      const signature = JSON.stringify(rows.map(server => [
        server.name, server.state, server.enabled, server.generation,
        server.tool_count, server.last_error ?? null, server.protocol ?? null,
        (server.tools ?? []).map(tool => tool.exposed_name),
      ]));
      const rowsChanged = signature !== deps.mcpRowsSignature;
      const errorChanged = deps.mcpBoard.error !== responseError;
      deps.mcpRowsSignature = signature;
      deps.mcpBoard.servers = rows;
      deps.mcpBoard.sourceId = pending.sourceId;
      deps.mcpBoard.sessionId = pending.sessionId;
      deps.mcpBoard.loaded = true;
      deps.mcpBoard.loading = false;
      deps.mcpBoard.error = responseError;
      if (deps.mcpBoard.selected && !mcpServerByName(rows, deps.mcpBoard.selected)) deps.mcpBoard.selected = null;
      refreshMountedToolTitles();
      if (deps.mcpBoard.refreshQueued) {
        deps.mcpBoard.refreshQueued = false;
        refreshMcp();
      }
      if (firstPaint || rowsChanged || errorChanged || wasLoading) paintMcp();
      return true;
    }
    paintMcp();
    return true;
  }
  const mutation = deps.mcpMutation?.queryId === answer.queryId ? deps.mcpMutation : null;
  let invalidated = false;
  if (mutation) {
    deps.mcpMutation = null;
    deps.mcpBoard.busy = null;
    if (responseError) {
      deps.mcpBoard.actionError = new Error(responseError);
      invalidateMcpCatalog();
      invalidated = true;
      mutation.reject(deps.mcpBoard.actionError);
    } else {
      const target = mutation.intent === 'reconnect' && mutation.target
        ? mcpServerByName(rows, mutation.target)
        : null;
      deps.mcpBoard.servers = rows;
      deps.mcpBoard.sourceId = pending.sourceId;
      deps.mcpBoard.sessionId = pending.sessionId;
      deps.mcpBoard.loaded = true;
      if (target && target.state !== 'connected') {
        // The management action completed, but the connection it asked for did
        // not. The runtime's row is the fact; never toast a failure as success.
        deps.mcpBoard.actionError = new Error(target.last_error
          ? `连接测试失败：${target.last_error}`
          : '连接测试失败：Runtime 没有建立连接');
        mutation.reject(deps.mcpBoard.actionError);
      } else {
        deps.mcpBoard.actionError = null;
        deps.mcpBoard.notice = mcpIntentLabel(mutation.intent);
        mutation.resolve(response);
      }
    }
  } else if (responseError) {
    deps.mcpBoard.actionError = new Error(responseError);
    invalidateMcpCatalog();
    invalidated = true;
  } else {
    // A mutation answer whose page state was replaced is still the runtime's
    // latest authority; applying it is not an optimistic update.
    deps.mcpBoard.servers = rows;
    deps.mcpBoard.sourceId = pending.sourceId;
    deps.mcpBoard.sessionId = pending.sessionId;
    deps.mcpBoard.loaded = true;
    deps.mcpBoard.actionError = null;
  }
  if (!invalidated) refreshMountedToolTitles();
  if (deps.mcpBoard.selected && !mcpServerByName(deps.mcpBoard.servers, deps.mcpBoard.selected)) deps.mcpBoard.selected = null;
  if (deps.mcpBoard.refreshQueued) {
    deps.mcpBoard.refreshQueued = false;
    refreshMcp();
  }
  paintMcp();
  return true;
}

/** A transport loss makes every in-flight MCP request outcome-unknown and
 *  every loaded catalog unverified. Never leave a mutation latched as busy,
 *  a list as loading, or an old connected title painted. */
function mcpTransportLost() {
  const hadWork = deps.mcpPending.size > 0 || Boolean(deps.mcpMutation);
  const hadCatalog = deps.mcpBoard.loaded === true || (deps.mcpBoard.servers?.length ?? 0) > 0;
  for (const pending of deps.mcpPending.values()) clearTimeout(pending.timer);
  deps.mcpPending.clear();
  const mutation = deps.mcpMutation;
  deps.mcpMutation = null;
  mcpLifecycle += 1;
  deps.mcpBoard.busy = null;
  deps.mcpBoard.loading = false;
  deps.mcpBoard.listOutstanding = 0;
  deps.mcpBoard.refreshQueued = false;
  invalidateMcpCatalog();
  if (mutation) {
    deps.mcpBoard.actionError = new Error('Runtime 连接中断；MCP 操作结果未确认。重新连接后会重新读取。');
    mutation.reject(deps.mcpBoard.actionError);
  }
  if (hadWork || hadCatalog) {
    deps.mcpBoard.notice = null;
    deps.mcpBoard.error = mutation ? null : 'Runtime 连接中断；MCP 状态未确认。重新连接后会重新读取。';
    paintMcp();
  }
}

function mcpMetaLine() {
  const counts = mcpCounts(deps.mcpBoard.servers);
  const source = deps.mcpBoard.servers.find(server => server.source)?.source;
  const meta = el('div', 'provider-config-meta');
  meta.append(el('span', 'provider-config-path', `配置：${source || '全局 config.toml（与 CLI/TUI 共享）'}`));
  meta.append(el('span', 'provider-runtime', `${counts.configured} 个服务 · ${counts.connected} 个已连接 · ${counts.tools} 个工具`));
  if (!connectionUsable(deps.connectionState)) {
    meta.append(el('span', 'mcp-runtime-state warn', 'Runtime 未连接：连接状态暂不可确认'));
  }
  return meta;
}

function renderMcpSettings(content) {
  const changed = syncMcpSession();
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, 'MCP 服务'));
  const tools = el('div', 'settings-toolbar');
  const add = el('button', 'button primary small', '添加服务');
  add.type = 'button';
  add.disabled = !mcpSession();
  add.addEventListener('click', () => openMcpEditor(null));
  const refresh = el('button', 'button ghost small', '刷新');
  refresh.type = 'button';
  refresh.disabled = !mcpSession() || Boolean(deps.mcpBoard.busy);
  refresh.addEventListener('click', () => readMcp());
  const reload = el('button', 'button ghost small', '重新加载配置');
  reload.type = 'button';
  reload.disabled = !mcpSession() || Boolean(deps.mcpBoard.busy);
  reload.addEventListener('click', () => {
    manageMcp({ action: 'reload' }, 'reload')
      .then(() => mcpSuccessToast('已请求 Runtime 重新加载 MCP 配置'))
      .catch(error => mcpActionToast('重新加载失败', error));
  });
  tools.append(add, refresh, reload);
  head.append(tools);
  content.append(head, el('p', 'settings-lead', '服务由当前会话的 Runtime 连接。这里只改全局配置，不会另建会话，也不会安装程序。'));

  if (!mcpSession()) {
    const empty = el('div', 'settings-card');
    empty.append(
      el('h3', undefined, '先打开一个会话'),
      el('p', undefined, '连接状态和工具目录只来自这个会话的 Runtime。'),
    );
    const actions = el('div', 'settings-actions');
    const back = el('button', 'button primary small', '返回主页');
    back.type = 'button';
    back.addEventListener('click', () => deps.closeSettings());
    actions.append(back);
    empty.append(actions);
    content.append(empty);
    return;
  }

  if (!deps.current?.session.repository) {
    content.append(el('div', 'settings-note', '当前会话没有工作区：可以查看和编辑全局 MCP 配置，但 Runtime 无法在这个会话启动 stdio Server，连接测试会如实失败。'));
  }

  if (changed && !deps.mcpBoard.loading && deps.mcpBoard.listOutstanding === 0) {
    // A tab switch onto this page after the selection changed: read once the
    // render completes instead of mutating while settings are being painted.
    setTimeout(() => {
      if (deps.$('settings-dialog').open && deps.settingsSection === 'mcp' && mcpSession()) readMcp({ silent: true });
    }, 0);
  }

  content.append(mcpMetaLine());
  if (deps.mcpBoard.error) {
    const error = el('div', 'schedule-banner error');
    error.setAttribute('role', 'alert');
    error.textContent = deps.mcpBoard.error;
    content.append(error);
  }
  if (deps.mcpBoard.actionError) {
    const error = el('div', 'schedule-banner error');
    error.setAttribute('role', 'alert');
    error.textContent = deps.mcpBoard.actionError.message;
    content.append(error);
  }
  if (deps.mcpBoard.notice) content.append(el('div', 'schedule-banner notice', deps.mcpBoard.notice));
  if (!deps.mcpBoard.loaded && deps.mcpBoard.loading) {
    content.append(el('div', 'settings-note', '正在从 Runtime 读取 MCP 服务…'));
    return;
  }
  if (deps.mcpBoard.loaded && deps.mcpBoard.servers.length === 0) {
    const empty = el('div', 'settings-card');
    empty.append(
      el('h3', undefined, '还没有 MCP 服务'),
      el('p', undefined, '添加后由 Runtime 连接和发现工具。配置只写入全局 config.toml；不会自动安装任何程序。'),
    );
    content.append(empty);
    return;
  }
  for (const server of deps.mcpBoard.servers) content.append(mcpServerCard(server, mcpCatalogProjection()));
  content.append(el('p', 'settings-lead', '启用和连接由 Runtime 决定。工具是否进入会话还取决于该会话的 external_tools。'));
}

function mcpFact(label, value, code = false) {
  const field = el('div', 'schedule-field');
  field.append(el('div', 'schedule-field-label', label));
  field.append(el('div', `schedule-field-value${code ? ' provider-fact' : ''}`, value || '—'));
  return field;
}

function mcpServerCard(server, projection = null) {
  const card = el('div', 'settings-card mcp-card');
  card.dataset.server = server.name;
  const view = mcpStateView(server);
  const head = el('div', 'mcp-card-head');
  const stateDot = el('span', `mcp-state ${view.tone}`);
  stateDot.setAttribute('aria-hidden', 'true');
  head.append(stateDot, el('span', 'mcp-name', server.name), el('span', 'provider-tag', mcpTransportLabel(server.transport)));
  head.append(el('span', 'provider-tag', server.enabled ? '已启用' : '已停用'));
  if (Number.isInteger(server.tool_count) && server.state === 'connected') {
    head.append(el('span', 'provider-tag', `${server.tool_count} 个工具`));
  }
  head.append(el('span', `mcp-state-label ${view.tone}`, view.label));
  const toggle = deps.switchControl(server.enabled, value => void toggleMcpServer(server, value), { disabled: Boolean(deps.mcpBoard.busy) });
  toggle.querySelector('input')?.setAttribute('aria-label', `${server.name} 启用`);
  head.append(toggle);
  card.append(head);
  const detail = el('div', 'mcp-state-detail', mcpStateDetail(server));
  card.append(detail);
  const endpoint = el('div', 'provider-fact mcp-endpoint', server.endpoint || '未设置端点');
  endpoint.title = server.endpoint || '';
  card.append(endpoint);
  if (server.last_error) {
    const category = mcpFailureCategory(server.last_error);
    const error = el('div', 'schedule-banner error mcp-error');
    error.append(el('strong', undefined, category ?? '连接失败'), document.createTextNode(` ${server.last_error}`));
    card.append(error);
  }

  const actions = el('div', 'settings-actions provider-actions');
  const connectLabel = server.state === 'connected' ? '重新连接' : '连接测试';
  const connect = el('button', 'button secondary small', deps.mcpBoard.busy ? '处理中…' : connectLabel);
  connect.type = 'button';
  connect.disabled = !server.enabled || Boolean(deps.mcpBoard.busy) || server.state === 'connecting';
  connect.addEventListener('click', () => void reconnectMcp(server));
  const selected = deps.mcpBoard.selected === server.name;
  const tools = el('button', 'button ghost small', selected ? '收起工具' : `工具${Number.isInteger(server.tool_count) ? `（${server.tool_count}）` : ''}`);
  tools.type = 'button';
  tools.addEventListener('click', () => {
    deps.mcpBoard.selected = selected ? null : server.name;
    paintMcp();
  });
  const edit = el('button', 'button ghost small', '编辑');
  edit.type = 'button';
  edit.disabled = Boolean(deps.mcpBoard.busy);
  edit.addEventListener('click', () => openMcpEditor(server));
  const remove = el('button', 'button ghost small provider-danger', '删除');
  remove.type = 'button';
  remove.disabled = Boolean(deps.mcpBoard.busy);
  remove.addEventListener('click', () => void removeMcpServer(server));
  actions.append(connect, tools, edit, remove);
  card.append(actions);
  if (selected) card.append(mcpServerDetail(server, projection));
  return card;
}

function mcpNameRefs(label, refs, emptyText) {
  const wrap = el('div', 'mcp-name-refs');
  wrap.append(el('div', 'schedule-field-label', label));
  if (!refs?.length) {
    wrap.append(el('div', 'schedule-field-value', emptyText));
    return wrap;
  }
  for (const reference of refs) {
    // Only names. The runtime resolves the value at launch; it never travels
    // to a client.
    wrap.append(el('code', 'mcp-ref', reference.key === reference.source ? reference.key : `${reference.key} ← ${reference.source}`));
  }
  return wrap;
}

function mcpServerDetail(server, projection = null) {
  const wrap = el('div', 'mcp-detail');
  const fields = el('div', 'schedule-fields mcp-fields');
  fields.append(
    mcpFact('传输', mcpTransportLabel(server.transport)),
    mcpFact('端点', server.endpoint, true),
    mcpFact('配置来源', server.source || '全局配置', true),
    mcpFact('连接代次', String(server.generation ?? 0)),
    mcpFact('最近尝试', server.last_attempt_at ? formatDateTime(server.last_attempt_at) : '—'),
    mcpFact('连接时间', server.connected_at ? formatDateTime(server.connected_at) : '—'),
  );
  wrap.append(fields);
  if (server.transport === 'stdio') {
    if (server.spec?.args?.length) {
      wrap.append(el('div', 'schedule-field-label', '启动参数'));
      const args = el('pre', 'mcp-schema mcp-args');
      args.textContent = server.spec.args.join('\n');
      wrap.append(args);
    }
    wrap.append(mcpNameRefs('环境变量（名称引用）', server.spec?.env ?? [], '未配置环境变量'));
  } else {
    wrap.append(mcpNameRefs('请求 Header（名称引用）', server.spec?.headers ?? [], '未配置请求 Header'));
    wrap.append(mcpNameRefs('Bearer Token', server.spec?.bearer_token_env ? [{ key: 'bearer_token_env', source: server.spec.bearer_token_env }] : [], '未配置 Bearer Token'));
  }

  const toolHead = el('div', 'mcp-tools-head');
  const known = Number.isInteger(server.tool_count) ? server.tool_count : 0;
  toolHead.append(el('h3', undefined, `工具（${server.state === 'connected' ? known : '未连接'}）`));
  if (server.tools_truncated) toolHead.append(el('span', 'provider-tag', '目录已截断'));
  wrap.append(toolHead);
  if (server.state !== 'connected') {
    wrap.append(el('div', 'settings-note', '连接成功后显示 Runtime 通过 tools/list 实际发现的工具；配置里的名称不代表工具存在。'));
  } else if (!server.tools?.length) {
    wrap.append(el('div', 'settings-note', '已连接，但 Server 没有声明任何工具。'));
  } else {
    for (const tool of server.tools) wrap.append(mcpToolRow(server, tool, projection));
    if (server.tools_truncated) {
      wrap.append(el('div', 'settings-note', `Runtime 对单个服务的工具目录做了截断；总数以 ${known} 为准。`));
    }
  }
  return wrap;
}

function mcpToolRow(server, tool, projection = null) {
  const details = el('details', 'mcp-tool');
  const summary = el('summary', 'mcp-tool-summary');
  summary.append(el('code', 'mcp-tool-name', tool.exposed_name));
  // Auxiliary label only: the catalog's validated schema title never replaces
  // the exposed name, admission or risk facts beside it.
  const auxTitle = projection ? mcpCatalogTitle(projection, tool.exposed_name) : '';
  if (auxTitle) {
    const title = el('span', 'mcp-tool-title');
    title.textContent = auxTitle;
    summary.append(title);
  }
  summary.append(el('span', 'provider-tag', `远程名 ${tool.remote_name}`));
  const admission = mcpAdmissionView(tool.admission);
  summary.append(el('span', `schedule-chip tone-${admission.tone}`, admission.label));
  if (tool.risk) summary.append(el('span', 'provider-tag', `风险 ${tool.risk}`));
  const required = mcpToolRequired(tool);
  if (required.length) summary.append(el('span', 'provider-tag', `必填 ${required.join(', ')}`));
  details.append(summary);
  const body = el('div', 'mcp-tool-body');
  body.append(el('div', 'schedule-field-label', `所属服务：${server.name}`));
  if (tool.description) body.append(el('p', 'mcp-tool-desc', tool.description));
  body.append(el('div', 'schedule-field-label', '输入 Schema'));
  const schema = el('pre', 'mcp-schema');
  schema.textContent = mcpToolSchemaText(tool);
  body.append(schema);
  if (tool.truncated) body.append(el('div', 'settings-note', 'Runtime 截断了这个工具的元数据；完整定义不可用。'));
  details.append(body);
  return details;
}

// The mounted MCP page already renders the authoritative mutation receipt.
// Keep a transient result if the user left the page while it was in flight.
function mcpSuccessToast(message) {
  if (!mcpPageOpen()) toast(message, { tone: 'success', holdMs: 2600 });
}

function mcpActionToast(prefix, error) {
  if (mcpPageOpen() && deps.mcpBoard.actionError === error) return;
  toast(`${prefix}：${error.message}`, { tone: 'error', holdMs: 5200 });
}

function reconnectMcp(server) {
  manageMcp({ action: 'reconnect', server: server.name }, 'reconnect', { target: server.name })
    .then(() => mcpSuccessToast(`${server.name}：${mcpIntentLabel('reconnect')}`))
    .catch(error => mcpActionToast(`连接 ${server.name} 失败`, error));
}

function toggleMcpServer(server, enabled) {
  manageMcp({ action: 'set_enabled', server: server.name, enabled }, 'set_enabled')
    .then(() => mcpSuccessToast(`${server.name} 已${enabled ? '启用' : '停用'}`))
    .catch(error => mcpActionToast(`${enabled ? '启用' : '停用'} ${server.name} 失败`, error));
}

async function removeMcpServer(server) {
  const ok = await confirmDialog({
    title: `删除 MCP 服务 ${server.name}？`,
    body: '只删除全局配置中的这条声明：不会卸载任何程序，也不会删除 Server 自己的数据。正在使用的连接会被关闭。',
    confirm: '删除',
    danger: true,
  });
  if (!ok) return;
  try {
    await manageMcp({ action: 'remove', server: server.name }, 'remove');
    if (deps.mcpBoard.selected === server.name) deps.mcpBoard.selected = null;
    mcpSuccessToast(`${server.name}：${mcpIntentLabel('remove')}`);
    paintMcp();
  } catch (error) {
    mcpActionToast(`删除 ${server.name} 失败`, error);
  }
}

function mcpEditorInput(value, { placeholder = '', maxLength = 4096 } = {}) {
  const input = el('input', 'provider-editor-input');
  input.value = value ?? '';
  input.placeholder = placeholder;
  input.maxLength = maxLength;
  input.autocomplete = 'off';
  input.spellcheck = false;
  return input;
}

function mcpEditorTextarea(value, { placeholder = '', rows = 3, maxLength = 65536 } = {}) {
  const area = el('textarea', 'provider-editor-input mcp-editor-textarea');
  area.value = value ?? '';
  area.placeholder = placeholder;
  area.rows = rows;
  area.maxLength = maxLength;
  area.spellcheck = false;
  return area;
}

function openMcpEditor(server) {
  const editing = Boolean(server);
  const form = server ? formFromSpec(server.spec ?? {}) : {
    name: '', transport: 'stdio', command: '', argsText: '', envText: '',
    url: '', headersText: '', bearerTokenEnv: '', enabled: true,
  };
  const body = el('div', 'provider-editor-body');
  const name = mcpEditorInput(form.name, { placeholder: '例如 filesystem', maxLength: 64 });
  name.disabled = false;
  const transport = deps.editorSelect([['stdio', 'stdio（本地进程）'], ['streamable_http', 'Streamable HTTP（远程）']], form.transport);
  const enabled = deps.switchControl(form.enabled, () => {});
  const command = mcpEditorInput(form.command, { placeholder: '例如 npx 或 /usr/local/bin/my-mcp-server' });
  const args = mcpEditorTextarea(form.argsText, { placeholder: '每行一个参数', rows: 3 });
  const env = mcpEditorTextarea(form.envText, { placeholder: '每行一个 KEY=ENV_VAR；只写名称，不写密钥', rows: 3 });
  const url = mcpEditorInput(form.url, { placeholder: 'https://example.com/mcp', maxLength: 2048 });
  const headers = mcpEditorTextarea(form.headersText, { placeholder: '每行一个 Header=ENV_VAR；只写名称', rows: 3 });
  const bearer = mcpEditorInput(form.bearerTokenEnv, { placeholder: '例如 SERVICE_TOKEN', maxLength: 256 });
  const stdioGroup = el('div', 'mcp-editor-group');
  stdioGroup.append(
    deps.editorField('启动命令', command, '按原样执行，不经过 shell；用户参数不会被拼接成命令。'),
    deps.editorField('参数', args, '每行一个参数。'),
    deps.editorField('环境变量', env, '格式 KEY=环境变量名。CodeLeveler 只保存名称引用，启动时从进程环境解析；不保存密钥值。'),
  );
  const httpGroup = el('div', 'mcp-editor-group');
  httpGroup.append(
    deps.editorField('URL', url, '只支持 http(s)；不要带用户信息或查询参数。'),
    deps.editorField('Headers', headers, '格式 Header=环境变量名；Authorization 请使用下面的 Bearer Token。'),
    deps.editorField('Bearer Token 环境变量', bearer, '只填写环境变量名，不填写 Token 本身。'),
  );
  const showTransport = () => {
    stdioGroup.hidden = transport.value !== 'stdio';
    httpGroup.hidden = transport.value !== 'streamable_http';
  };
  transport.addEventListener('change', showTransport);
  showTransport();
  body.append(
    deps.editorField('服务名', name, editing ? '改名会替换旧声明，并关闭旧连接。' : '用于模型侧的 mcp__<服务名>__<工具名> 前缀。'),
    deps.editorField('传输', transport, '只列出 Runtime 实际支持的传输方式。'),
    deps.editorField('启用', enabled),
    stdioGroup,
    httpGroup,
  );
  deps.providerEditorDialog({
    title: editing ? `编辑 MCP 服务 ${server.name}` : '添加 MCP 服务',
    body,
    saveLabel: editing ? '保存' : '添加',
    onSave: async ({ error, save, close }) => {
      error.hidden = true;
      const built = specFromForm({
        name: name.value,
        transport: transport.value,
        command: command.value,
        argsText: args.value,
        envText: env.value,
        url: url.value,
        headersText: headers.value,
        bearerTokenEnv: bearer.value,
        enabled: enabled.querySelector('input')?.checked !== false,
      });
      if (built.error) {
        error.textContent = built.error;
        error.hidden = false;
        return;
      }
      save.disabled = true;
      const previousSelection = deps.mcpBoard.selected;
      try {
        await manageMcp(
          editing
            ? { action: 'update', original_name: server.name, spec: built.spec }
            : { action: 'add', spec: built.spec },
          editing ? 'update' : 'add',
        );
        deps.mcpBoard.selected = previousSelection === server?.name || !editing ? built.spec.name : previousSelection;
        close();
        mcpSuccessToast(`${built.spec.name}：${mcpIntentLabel(editing ? 'update' : 'add')}`);
        paintMcp();
      } catch (failure) {
        if (deps.mcpBoard.actionError === failure) {
          deps.mcpBoard.actionError = null;
          paintMcp();
        }
        error.textContent = failure.message;
        error.hidden = false;
        save.disabled = false;
      }
    },
  });
}
  return {
    resetMcpForSessionChange,
    stopMcpPolling,
    openMcpPage,
    refreshMcp,
    consumeMcpEvent,
    mcpTransportLost,
    renderMcpSettings,
  };
}