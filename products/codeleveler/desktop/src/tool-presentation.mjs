// Single source of tool presentation metadata for Desktop surfaces. Pure
// functions only: labels, classification, grouping vocabulary and redacted
// approval details live here so the conversation and approval card cannot
// drift into separate rules. Permissions and protocol semantics stay in the
// runtime and state modules.
import * as shared from '../../packages/conversation-presentation/conversation.mjs';
import { safeToolText } from './tool-text.mjs';

/** @typedef {'mcp'|'command'|'read'|'edit'|'web'|'search'|'subagent'|'job'|'goal'|'todo'|'deliver'|'generic'} ToolPresentationKindValue */
/** @typedef {'commands'|'read'|'readImage'|'webSearch'|'webFetch'|'search'|'tools'} ToolActivityValue */
/**
 * @typedef {object} McpToolReference
 * @property {string} server
 * @property {string} tool
 */
/**
 * @typedef {object} ToolPresentationMetadata
 * @property {string} label
 * @property {ToolPresentationKindValue} kind
 * @property {ToolActivityValue} activity
 * @property {string} activityClass
 * @property {boolean} standalone
 * @property {boolean} clarification
 * @property {Readonly<McpToolReference>|null} mcp
 * @property {string} title
 */
/**
 * @typedef {object} ApprovalPresentation
 * @property {string} toolLabel
 * @property {string} summary
 * @property {string} command
 * @property {readonly string[]} risks
 * @property {string} scope
 * @property {string} technical
 */

const MAX_TOOL_LABEL_LENGTH = 120;
const MAX_SUMMARY_LENGTH = 600;
const MAX_COMMAND_LENGTH = 2000;
const MAX_RISK_LENGTH = 240;
const MAX_SCOPE_LENGTH = 240;

/** @type {Readonly<Record<string, string>>} */
export const toolNames = Object.freeze({
  capability: '管理能力', read_file: '查看文件', read: '查看文件', view_file: '查看文件',
  grep: '搜索文件内容', search: '搜索文件内容', glob: '查找文件',
  find_files: '查找文件', find: '查找文件', ls: '查看目录', list_files: '查看目录', list_directory: '查看目录',
  bash: '运行命令', command: '运行命令', run_command: '运行命令', shell: '运行命令', shell_command: '运行命令',
  write: '写入文件', edit: '修改文件', write_file: '写入文件', edit_file: '修改文件', delete_file: '删除文件', move_file: '移动文件', apply_patch: '修改文件',
  web_search: '网页搜索', search_web: '网页搜索', web_fetch: '网页获取', web_navigate: '浏览网页',
  browser_navigate: '浏览网页', browser_click: '操作网页',
  browser_act: '操作网页', browser_inspect: '检查网页', browser_tab: '管理浏览器标签',
  computer_observe: '查看屏幕', computer_act: '操作电脑', computer_verify: '验证屏幕状态', computer_record: '录制屏幕',
  native_capabilities: '查看系统能力', native_action: '执行系统操作', native_verify: '检查已发送邮件',
  load_skill: '使用技能', save_skill: '保存技能', delete_skill: '删除技能', update_plan: '更新计划', todo_write: '更新待办',
  request_user_input: '询问用户', ask_user: '询问用户', request_permissions: '请求权限', spawn_agent: '创建子智能体',
  create_goal: '创建目标', get_goal: '查看目标', update_goal: '更新目标', get_goal_scope: '查看目标范围',
  declare_scope: '声明任务范围', declare_intent: '声明任务意图', claim_write_scope: '申请写入范围', commit_task: '提交任务',
  get_task: '查看后台任务', kill_task: '停止后台任务', wait_task: '等待后台任务', read_project_rules: '读取项目规则',
  job_list: '查看后台任务', job_output: '查看任务输出', job_kill: '取消后台任务',
  find_references: '查找引用', find_symbol: '查找符号', read_symbol: '查看符号', view_image: '查看图片', read_image: '查看图片',
  lsp: '查询代码符号', lsp_lookup: '查询代码符号', code_search: '搜索代码',
  replace: '编辑文件', create_checkpoint: '创建检查点', restore_checkpoint: '恢复检查点', create_skill: '创建技能', task: '任务委派（不支持）',
  git_diff: '查看变更', git_status: '查看状态', diagnostics: '运行诊断', blast_radius: '分析影响面',
  secret_apply: '应用凭据', secret_inspect: '检查凭据', secret_generate: '生成凭据',
  memory_search: '检索记忆', memory_remember: '记住信息', memory_forget: '忘记信息',
  review_status: '查看审查状态', report_finding: '报告发现', adjudicate_finding: '裁决发现', report_review: '提交审查报告',
  report_investigation: '提交调查报告', session_history: '查看会话历史', foreign_session_history: '查看导入会话历史',
  schedule_manage: '管理定时任务', schedule_inspect: '查看定时任务', session_schedule: '管理会话定时任务',
  group_inspect: '查看团队', task_inspect: '查看任务', task_manage: '管理任务', worker_create: '创建子任务',
  worker_inspect: '查看子任务', worker_control: '管理子任务', worker_deliver: '交付子任务结果',
  deliver: '交付文件', deliver_files: '交付文件', present_files: '交付文件',
});

const MCP_TOOL_NAME = /^mcp__([\p{L}\p{N}_.-]+?)__([\p{L}\p{N}_.-]+)$/u;

/** @param {unknown} value @returns {Record<string, unknown> | null} */
function asRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? /** @type {Record<string, unknown>} */ (value)
    : null;
}

/**
 * Preserve the historical compact target shape (newline marker, collapsed
 * spaces, bounded length) for labels and rows.
 * @param {unknown} value
 * @param {number} [maxLength]
 * @returns {string}
 */
export function compactToolText(value, maxLength = 120) {
  if (typeof value !== 'string') return '';
  const line = safeToolText(value).replace(/\n/g, ' ↵ ').replace(/[ \t]+/g, ' ').trim();
  const limit = Number.isFinite(maxLength) && maxLength > 0 ? Math.floor(maxLength) : 120;
  if (line.length <= limit) return line;
  return line.slice(0, limit - 1).replace(/[\ud800-\udbff]$/, '') + '…';
}

/**
 * @param {unknown} value
 * @param {number} maxLength
 * @returns {string}
 */
function boundedDisplayText(value, maxLength) {
  if (typeof value !== 'string') return '';
  const text = safeToolText(value).trim();
  if (!text) return '';
  const chars = Array.from(text);
  return chars.length > maxLength ? chars.slice(0, maxLength - 1).join('') + '…' : text;
}

/** @param {unknown} input @returns {string} */
function toolNameOf(input) {
  if (typeof input === 'string') return input;
  const record = asRecord(input);
  return record && typeof record.name === 'string' ? record.name : '';
}

/**
 * @param {unknown} name
 * @returns {Readonly<McpToolReference> | null}
 */
export function parseMcpToolName(name) {
  if (typeof name !== 'string') return null;
  const match = MCP_TOOL_NAME.exec(name);
  if (!match) return null;
  return Object.freeze({ server: match[1] ?? '', tool: match[2] ?? '' });
}

// The MCP page module owns the one live catalog projection for this window.
// Lookups read it fresh on every call; nothing here caches a title by name.
/** @type {(() => unknown) | null} */
let mcpCatalogAccessor = null;

/** Register the live catalog accessor used for MCP auxiliary titles.
 * @param {(() => unknown) | null} accessor */
export function setMcpCatalogAccessor(accessor) {
  mcpCatalogAccessor = typeof accessor === 'function' ? accessor : null;
}

const MAX_MCP_TITLE_LENGTH = 48;
// Control characters, line/paragraph separators, bidi controls, zero-width
// marks and BOM never belong in a display title.
const MCP_TITLE_FORBIDDEN = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028\u2029\u202a-\u202e\u2060-\u2069\ufeff]/u;

/** Validate an MCP tool's `input_schema.title` for use as an auxiliary label.
 *  It is display data only: never an identifier and never an HTML fragment.
 * @param {unknown} schema
 * @returns {string}
 */
export function mcpSchemaTitle(schema) {
  const record = asRecord(schema);
  if (!record || record['x-leveler-truncated'] === true) return '';
  if (typeof record.title !== 'string') return '';
  const text = record.title.trim();
  if (!text) return '';
  if (Array.from(text).length > MAX_MCP_TITLE_LENGTH) return '';
  if (MCP_TITLE_FORBIDDEN.test(text)) return '';
  // If the credential masker would rewrite any part, show nothing rather than
  // a partially masked title; the server/tool fallback stays authoritative.
  if (safeToolText(text) !== text) return '';
  return text;
}

/**
 * Resolve one MCP tool's auxiliary title from a catalog projection. The
 * projection must be loaded for the current session and fresh; the entry must
 * come from a connected server of the same name, match the exposed name
 * exactly, be non-truncated and unambiguous across the catalog.
 * @param {unknown} projection
 * @param {unknown} exposedName
 * @param {string|null} [source]
 * @returns {string}
 */
export function mcpCatalogTitle(projection, exposedName, source = null) {
  const view = asRecord(projection);
  if (!view || view.loaded !== true || view.error) return '';
  if (typeof exposedName !== 'string') return '';
  const mcp = parseMcpToolName(exposedName);
  if (!mcp) return '';
  const sessionId = typeof view.sessionId === 'string' && view.sessionId ? view.sessionId : '';
  const currentSessionId = typeof view.currentSessionId === 'string' && view.currentSessionId ? view.currentSessionId : '';
  if (!sessionId || sessionId !== currentSessionId) return '';
  // A catalog needs one bound source and the same live source; a missing source
  // (null) is never treated as a match and falls back to the plain label.
  const sourceId = typeof view.source === 'string' && view.source ? view.source : '';
  const currentSource = typeof view.currentSource === 'string' && view.currentSource ? view.currentSource : '';
  if (!sourceId || !currentSource || sourceId !== currentSource) return '';
  if (source != null && source !== '' && (typeof source !== 'string' || sourceId !== source)) return '';
  if (!Array.isArray(view.servers)) return '';
  /** @type {Record<string, unknown>[]} */
  const entries = [];
  for (const item of view.servers) {
    const server = asRecord(item);
    if (!server || server.name !== mcp.server) continue;
    if (server.enabled === false || server.state !== 'connected') continue;
    if (!Array.isArray(server.tools)) continue;
    for (const candidate of server.tools) {
      const tool = asRecord(candidate);
      if (!tool || tool.exposed_name !== exposedName) continue;
      entries.push(tool);
    }
  }
  if (entries.length !== 1) return '';
  const entry = entries[0];
  if (!entry || entry.truncated === true) return '';
  return mcpSchemaTitle(entry.input_schema);
}

/** Auxiliary title for a chat tool card, read from the live catalog.
 *  Returns '' whenever the projection is absent, stale or ambiguous.
 * @param {unknown} exposedName
 * @param {string|null} [source]
 * @returns {string}
 */
export function mcpToolAuxTitle(exposedName, source = null) {
  if (!mcpCatalogAccessor) return '';
  return mcpCatalogTitle(mcpCatalogAccessor(), exposedName, source);
}

/**
 * Chinese display name for a tool. Dynamic MCP tools use the protocol's
 * bounded server / tool fallback; no unsourced title field is trusted.
 * Unknown tools stay a bounded fixed label.
 * @param {unknown} tool
 * @returns {string}
 */
export function toolLabel(tool) {
  const name = toolNameOf(tool);
  const mcp = parseMcpToolName(name);
  if (mcp) return compactToolText(`MCP · ${mcp.server} / ${mcp.tool}`, MAX_TOOL_LABEL_LENGTH);
  if (Object.hasOwn(toolNames, name)) {
    const label = toolNames[name];
    if (label) return label;
  }
  return name.startsWith('browser_') ? '浏览器操作' : '工具调用';
}

/** @param {unknown} name @returns {ToolPresentationKindValue} */
export function toolPresentationKind(name) {
  const tool = typeof name === 'string' ? name : '';
  if (parseMcpToolName(tool)) return 'mcp';
  if (shared.isCommandTool(tool)) return 'command';
  switch (tool) {
    case 'read': case 'read_file': return 'read';
    case 'write': case 'edit': case 'write_file': case 'edit_file':
    case 'replace': case 'apply_patch': case 'delete_file': case 'move_file': return 'edit';
    case 'web_search': case 'web_fetch': return 'web';
    case 'grep': case 'search': case 'glob': case 'find': case 'find_files':
    case 'ls': case 'list_files': case 'list_directory': return 'search';
    case 'spawn_agent': return 'subagent';
    case 'get_task': case 'wait_task': case 'kill_task': case 'job_list': case 'job_output': case 'job_kill': return 'job';
    case 'create_goal': case 'get_goal': case 'update_goal': return 'goal';
    case 'update_plan': case 'todo_write': return 'todo';
    case 'deliver': case 'deliver_files': case 'present_files': return 'deliver';
    default: return 'generic';
  }
}

/**
 * Legacy round boundary class. Kept verbatim so existing grouping of live
 * rows into rounds does not change when metadata moves into this module.
 * @param {unknown} name
 * @returns {string}
 */
export function activityClass(name) {
  const n = (typeof name === 'string' ? name : '').toLowerCase();
  if (/apply_patch|edit|write|patch/.test(n)) return 'edit';
  if (/read|cat|open|view/.test(n)) return 'read';
  if (/search|grep|find|glob|list/.test(n)) return 'search';
  if (/bash|shell|exec|command|run|terminal|cargo|npm|git_(?!diff)/.test(n)) return 'command';
  return 'other';
}

/** @param {unknown} name @returns {ToolActivityValue} */
export function toolActivity(name) {
  const tool = typeof name === 'string' ? name : '';
  if (shared.isCommandTool(tool)) return 'commands';
  if (['read_file', 'read', 'view_file', 'read_symbol'].includes(tool)) return 'read';
  if (['view_image', 'read_image'].includes(tool)) return 'readImage';
  if (['web_search', 'search_web'].includes(tool)) return 'webSearch';
  if (['web_fetch', 'web_navigate', 'browser_navigate'].includes(tool)) return 'webFetch';
  if (shared.isExplorationTool(tool)) return 'search';
  return 'tools';
}

/** @type {Readonly<Record<string, string>>} */
export const activityLabels = Object.freeze({
  read: '已读取文件', readImage: '已读取图片', search: '已搜索代码',
  commands: '执行了命令', webSearch: '已搜索网页', webFetch: '已访问网页',
  tools: '已调用工具', thinking: '已完成分析',
});

/** @param {unknown} activity @returns {string} */
export function activityLabel(activity) {
  const key = typeof activity === 'string' ? activity : '';
  if (Object.hasOwn(activityLabels, key)) {
    const label = activityLabels[key];
    if (label) return label;
  }
  return activityLabels['tools'] ?? '已调用工具';
}

// These calls own a separate user interaction, plan or task result. Keep
// them addressable even when they share a model step with other operations.
/** @type {ReadonlySet<string>} */
export const standaloneTools = new Set([
  'request_permissions', 'update_plan', 'todo_write', 'update_goal', 'create_goal', 'commit_task',
  'report_review', 'review_status', 'report_finding', 'adjudicate_finding',
  'spawn_agent', 'get_task', 'wait_task', 'kill_task', 'task_inspect', 'task_manage',
  'worker_create', 'worker_inspect', 'worker_control', 'worker_deliver',
]);

/** @param {unknown} name @returns {boolean} */
export function isClarificationTool(name) {
  return name === 'request_user_input' || name === 'ask_user';
}

/** @param {unknown} name @returns {boolean} */
export function isStandaloneTool(name) {
  const tool = typeof name === 'string' ? name : '';
  return standaloneTools.has(tool) || isClarificationTool(tool);
}

/**
 * Deterministic metadata for one tool name or projection. The result is frozen
 * and never includes unbounded user-controlled text.
 * @param {unknown} tool
 * @returns {Readonly<ToolPresentationMetadata>}
 */
export function toolPresentation(tool) {
  const name = toolNameOf(tool);
  const mcp = parseMcpToolName(name);
  return Object.freeze({
    label: toolLabel(tool),
    kind: toolPresentationKind(name),
    activity: toolActivity(name),
    activityClass: activityClass(name),
    standalone: isStandaloneTool(name),
    clarification: isClarificationTool(name),
    mcp,
    // Auxiliary label only: a validated catalog schema title when the live
    // projection proves one, otherwise ''. The label above stays the identity.
    title: mcp ? mcpToolAuxTitle(name) : '',
  });
}

/**
 * @param {unknown[]} values
 * @param {number} maxLength
 * @returns {string}
 */
function firstDisplayString(values, maxLength) {
  for (const value of values) {
    const text = boundedDisplayText(value, maxLength);
    if (text) return text;
  }
  return '';
}

/** Trusted scope is only the human-readable scope carried on the request.
 * Grant projection data (project_identity, bindings) never becomes main copy.
 * @param {Record<string, unknown>} request @returns {string} */
function approvalScope(request) {
  const direct = firstDisplayString([request.scope], MAX_SCOPE_LENGTH);
  if (direct) return direct;
  if (Array.isArray(request.scopes)) {
    const items = request.scopes
      .map(item => boundedDisplayText(item, 120))
      .filter(item => item !== '')
      .slice(0, 10);
    if (items.length) return boundedDisplayText(items.join('、'), MAX_SCOPE_LENGTH);
  }
  return '';
}

/** Full human-readable scope for the expandable technical details.
 * @param {Record<string, unknown>} request @returns {string} */
function fullScopeText(request) {
  if (typeof request.scope === 'string') return request.scope;
  if (Array.isArray(request.scopes)) {
    return request.scopes
      .filter(item => typeof item === 'string' && item !== '')
      .join('、');
  }
  return '';
}

/** @param {unknown} value @returns {string} */
function redactedText(value) {
  return typeof value === 'string' && value !== '' ? safeToolText(value) : '';
}

/** @param {Record<string, unknown>} request @returns {string[]} */
function redactedRisks(request) {
  /** @type {string[]} */
  const out = [];
  if (!Array.isArray(request.risks)) return out;
  for (const risk of request.risks) {
    if (typeof risk !== 'string') continue;
    const text = safeToolText(risk);
    if (text.trim() !== '') out.push(text);
  }
  return out;
}

/**
 * Complete redacted technical payload for the expandable details view. The
 * main card stays bounded; every redacted long tail (command, summary, risks,
 * explicit scope, reason_code and grant bindings) remains inspectable here.
 * @param {Record<string, unknown>} request
 * @param {string} rawTool
 * @returns {string}
 */
function approvalTechnical(request, rawTool) {
  /** @type {Record<string, unknown>} */
  const payload = {};
  if (typeof request.id === 'string' || typeof request.id === 'number') payload.request_id = request.id;
  if (rawTool) payload.tool = rawTool;
  if (typeof request.call_id === 'string') payload.call_id = request.call_id;
  const summary = redactedText(request.summary);
  if (summary) payload.summary = summary;
  const command = redactedText(request.command);
  if (command) payload.command = command;
  const risks = redactedRisks(request);
  if (risks.length) payload.risks = risks;
  const scope = redactedText(fullScopeText(request));
  if (scope) payload.scope = scope;
  const reasonCode = redactedText(request.reason_code);
  if (reasonCode) payload.reason_code = reasonCode;
  if (request.grant !== undefined && request.grant !== null) payload.grant = request.grant;
  /** @type {string} */
  let json = '';
  try {
    json = JSON.stringify(payload, null, 2) ?? '';
  } catch {
    // A malformed external payload still exposes its bounded scalar facts.
    /** @type {string[]} */
    const fallback = [];
    if (payload.request_id !== undefined) fallback.push(`request_id: ${String(payload.request_id)}`);
    if (rawTool) fallback.push(`tool: ${rawTool}`);
    if (summary) fallback.push(`summary: ${summary}`);
    if (command) fallback.push(`command: ${command}`);
    if (risks.length) fallback.push(`risks: ${risks.join('\n')}`);
    if (scope) fallback.push(`scope: ${scope}`);
    if (reasonCode) fallback.push(`reason_code: ${reasonCode}`);
    json = fallback.join('\n');
  }
  return safeToolText(json);
}

/**
 * Presentation facts for an approval card: a Chinese tool name, the runtime's
 * own risks and scope, and the complete redacted technical payload. Main card
 * fields stay bounded; the request id and decision semantics are untouched.
 * @param {unknown} requestInput
 * @returns {Readonly<ApprovalPresentation>}
 */
export function approvalPresentation(requestInput) {
  /** @type {Record<string, unknown>} */
  const request = asRecord(requestInput) ?? {};
  const rawTool = boundedDisplayText(request.tool, 240);
  /** @type {string[]} */
  const risks = [];
  if (Array.isArray(request.risks)) {
    for (const risk of request.risks) {
      const text = boundedDisplayText(risk, MAX_RISK_LENGTH);
      if (text) risks.push(text);
    }
  }
  return Object.freeze({
    toolLabel: rawTool ? toolLabel({ name: rawTool }) : '',
    summary: boundedDisplayText(request.summary, MAX_SUMMARY_LENGTH),
    command: boundedDisplayText(request.command, MAX_COMMAND_LENGTH),
    risks: Object.freeze(risks),
    scope: approvalScope(request),
    technical: approvalTechnical(request, rawTool),
  });
}
