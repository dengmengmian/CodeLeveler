// Self-contained rules for addressing the main conversation from the side
// chat composer. This module has no DOM or bridge dependencies so its behavior
// can be tested directly.

export const MAIN_DESTINATION_LABEL = '将发送给主对话';
export const FOLLOW_MAIN_STATUS = '跟随主对话 · 独立执行';
export const MAIN_ADDRESS_GUIDE = '/main <正文> 发送给主对话';
export const FORWARD_RECEIPT_TEXT = '主对话已接收 · 等待执行结果';
export const EMPTY_ADDRESS_ERROR = '请补充要发送给主对话的正文';
export const ATTACHMENT_BLOCKED_ERROR = '发送给主对话不支持附件，请先移除附件后再发送';
export const FORWARD_FAILED_MESSAGE = '发送给主对话失败';
export const FORWARD_UNKNOWN_MESSAGE = '发送结果未知，草稿已保留；请先确认主对话是否已收到，不要重复发送';

export const PARENT_STATUS_LABELS = Object.freeze({
  idle: '就绪',
  running: '运行中',
  waiting_user: '等待你处理',
  answered: '已回答',
  completed: '已完成',
  failed: '失败',
  cancelled: '已取消',
  interrupted: '已中断',
  blocked: '受阻',
  incomplete: '未完成',
  unknown: '未知',
});

const DESTINATION_FORMS = Object.freeze({
  '主对话': 'main',
  '主线程': 'thread',
  '主会话': 'session',
});

function destinationForm(prefix, destination) {
  return `${prefix}-${DESTINATION_FORMS[destination]}`;
}

const UNKNOWN_STATUSES = new Set(['unknown', 'unconfirmed', 'timeout', 'pending', 'outcome_unknown']);

function text(value) {
  return typeof value === 'string' && value.trim() ? value.trim() : '';
}

function makeAddress(form, rawBody) {
  const body = String(rawBody ?? '').trim();
  if (!body) return { kind: 'empty', form };
  return { kind: 'valid', form, body };
}

function looksLikeCodeOrQuote(raw, trimmed) {
  if (/^(?:```|~~~)/.test(trimmed)) return true;
  if (trimmed.startsWith('`')) return true;
  if (/^(?: {4}|\t)/.test(raw)) return true;
  if (/^[“”"'‘’「」『』《》>]/.test(trimmed)) return true;
  return false;
}

function isQuestionOrConsultation(trimmed) {
  return /[?？]$/.test(trimmed)
    || /(?:吗|呢|吧)$/.test(trimmed)
    || /(?:好不好|行不行|可不可以|能不能|要不要|是不是|有没有|行吗|好吗|对吗)$/.test(trimmed)
    || /是什么意思|是什么|为什么|怎么|怎样|如何|有哪些|有什么|的风险/.test(trimmed);
}

function isDirectNotifyBody(body) {
  if (!body.trim()) return false;
  // A standalone particle means the recipient itself was described, not
  // addressed with a command; keep verbs such as 了解 intact.
  if (/^(?:了|的|吗|呢|吧|啊|呀|哦|嘛)(?:[\s，,。.!！?？:：；;]|$)/.test(body)) return false;
  if (/^[，,。.!！?？:：；;、]/.test(body)) return false;
  // A one-character clause before punctuation is a noun completion such as
  // 主对话框， not an unseparated command body.
  if (/^[^，,。.!！?？:：；;、\s][，,。.!！?？:：；;、]/.test(body)) return false;
  return true;
}

/**
 * Parse a side-chat composer draft that explicitly addresses the main
 * conversation. Returns null for ordinary text, which stays in the side chat.
 * A recognized directive with an empty body returns kind:'empty' so callers
 * can refuse it instead of forwarding it to the side-chat model.
 */
export function parseMainAddress(raw) {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (looksLikeCodeOrQuote(raw, trimmed)) return null;

  if (trimmed === '/main') return { kind: 'empty', form: 'slash-main' };
  if (trimmed.startsWith('/main')) {
    const rest = trimmed.slice('/main'.length);
    if (/^\s/.test(rest)) return makeAddress('slash-main', rest);
    return null;
  }

  if (trimmed === '@主对话') return { kind: 'empty', form: 'at-main' };
  if (trimmed.startsWith('@主对话')) {
    const rest = trimmed.slice('@主对话'.length);
    if (/^\s/.test(rest)) return makeAddress('at-main', rest);
    return null;
  }

  // Explicit notify grammar: optional lead-in + 通知 + recipient + separator + body.
  const notify = /^(?:那你|请你|请|你)?通知(主对话|主线程|主会话)[\s，,：:]+([\s\S]*)$/.exec(trimmed);
  if (notify) return makeAddress(destinationForm('notify', notify[1]), notify[2]);
  // Without a separator, accept only a non-empty command body that is not a
  // question about the notice itself; no verb allowlist is required.
  const directNotify = /^(?:那你|请你|请|你)?通知(主对话|主线程|主会话)([\s\S]+)$/.exec(trimmed);
  if (directNotify && !isQuestionOrConsultation(trimmed) && isDirectNotifyBody(directNotify[2])) {
    return makeAddress(destinationForm('notify', directNotify[1]), directNotify[2]);
  }

  // Shorthand 让 + recipient; keep it out of ordinary questions and inquiries.
  const letMatch = /^让(主对话|主线程|主会话)[\s，,：:]*([\s\S]*)$/.exec(trimmed);
  if (letMatch && !isQuestionOrConsultation(trimmed)) {
    return makeAddress(destinationForm('let', letMatch[1]), letMatch[2]);
  }

  return null;
}

/** Decide what submitComposer should do for a side-chat draft. */
export function planMainForward(raw, options = {}) {
  const parsed = parseMainAddress(raw);
  if (!parsed) return null;
  if (parsed.kind === 'empty') {
    return { action: 'reject', code: 'empty', message: EMPTY_ADDRESS_ERROR };
  }
  const attachments = Array.isArray(options.attachments)
    ? options.attachments.length
    : Math.max(0, Number(options.attachments) || 0);
  if (attachments > 0 || options.uploadPending === true) {
    return { action: 'reject', code: 'attachments', message: ATTACHMENT_BLOCKED_ERROR };
  }
  return { action: 'forward', body: parsed.body };
}

/** Live status-line state derived from the current composer text. */
export function composerAddressState(raw) {
  const parsed = parseMainAddress(raw);
  if (!parsed) {
    return {
      addressed: false,
      ready: false,
      empty: false,
      destination: null,
      status: FOLLOW_MAIN_STATUS,
      guide: MAIN_ADDRESS_GUIDE,
      body: '',
    };
  }
  const ready = parsed.kind === 'valid';
  return {
    addressed: true,
    ready,
    empty: !ready,
    destination: MAIN_DESTINATION_LABEL,
    status: MAIN_DESTINATION_LABEL,
    guide: ready ? '按 Enter 直接发送给主对话' : '请补充要发送给主对话的正文',
    body: ready ? parsed.body : '',
  };
}

export function parentStatusLabel(status) {
  const key = typeof status === 'string' ? status.trim().toLowerCase() : '';
  return PARENT_STATUS_LABELS[key] ?? '未知';
}

export function formatParentStatus(status) {
  return `主对话：${parentStatusLabel(status)}`;
}

export function previewForwardBody(body, limit = 48) {
  const normalized = String(body ?? '').replace(/\s+/g, ' ').trim();
  if (!normalized) return '';
  const max = Number.isFinite(limit) && limit > 0 ? Math.floor(limit) : 48;
  const chars = Array.from(normalized);
  return chars.length <= max ? normalized : `${chars.slice(0, max).join('')}…`;
}

export function formatForwardReceipt(body) {
  return { text: FORWARD_RECEIPT_TEXT, preview: previewForwardBody(body) };
}

function unknownMessage(detail) {
  const suffix = text(detail);
  return suffix ? `${FORWARD_UNKNOWN_MESSAGE}（${suffix}）` : FORWARD_UNKNOWN_MESSAGE;
}

export function forwardErrorMessage(error) {
  const code = text(error?.code).toLowerCase()
    || text(error?.kind).toLowerCase()
    || text(error?.status).toLowerCase()
    || text(error?.outcome).toLowerCase();
  const detail = text(error?.message);
  if (UNKNOWN_STATUSES.has(code)) return unknownMessage(detail);
  return detail || FORWARD_FAILED_MESSAGE;
}

export function sameDraftOwner(a, b) {
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
  return (a.draftKey ?? null) === (b.draftKey ?? null)
    && (a.sessionId ?? null) === (b.sessionId ?? null)
    && (a.sourceId ?? null) === (b.sourceId ?? null)
    && (a.workspaceId ?? null) === (b.workspaceId ?? null);
}

export function shouldClearForwardedDraft(currentValue, submittedValue) {
  return typeof currentValue === 'string'
    && typeof submittedValue === 'string'
    && currentValue === submittedValue;
}

export function canClearAfterForward(snapshot, current) {
  if (!snapshot || !current) return false;
  return sameDraftOwner(snapshot.owner, current.owner)
    && shouldClearForwardedDraft(current.value, snapshot.value);
}

/**
 * Build the side-chat notice UI. DOM helpers, composer actions, and the host
 * bridge are injected so this module owns the notice state without importing
 * renderer globals.
 */
export function createSideParentUi({
  sideMode,
  $,
  el,
  draftKey,
  sessionId,
  sourceId,
  workspaceId,
  composerError,
  controls,
  setSubmitting,
  forwardToParent,
  clearDraft,
  resizeComposer,
}) {
  let parentStatus = null;
  let unsubscribe = null;
  let receiptState = null;
  let elements = null;

  function currentOwner() {
    return {
      draftKey: draftKey(),
      sessionId: sessionId(),
      sourceId: sourceId(),
      workspaceId: workspaceId(),
    };
  }

  function setup() {
    if (!sideMode) return;
    const line = $('side-parent-line');
    if (!line) return;
    const state = el('span', 'side-parent-state');
    const status = el('span', 'side-parent-status');
    const guide = el('span', 'side-parent-guide');
    const receipt = el('span', 'side-parent-receipt');
    receipt.hidden = true;
    line.replaceChildren(state, status, guide, receipt);
    line.hidden = false;
    elements = { line, state, status, guide, receipt };
    paint();
  }

  function paint() {
    if (!sideMode || !elements) return;
    const { state, status, guide, receipt } = elements;
    const input = $('message');
    const address = composerAddressState(input?.value ?? '');
    if (receiptState && !sameDraftOwner(receiptState.owner, currentOwner())) {
      receiptState = null;
    }
    state.textContent = formatParentStatus(parentStatus);
    status.textContent = address.status;
    status.classList.toggle('is-destination', address.addressed);
    guide.textContent = address.guide;
    guide.hidden = address.addressed && address.ready;
    if (receiptState) {
      receipt.hidden = false;
      receipt.replaceChildren(
        el('span', 'side-parent-receipt-text', receiptState.text),
        el('span', 'side-parent-receipt-preview', receiptState.preview),
      );
    } else {
      receipt.hidden = true;
      receipt.replaceChildren();
    }
    const card = $('composer-card');
    if (card) {
      if (address.addressed) card.dataset.sideDestination = 'main';
      else delete card.dataset.sideDestination;
    }
  }

  function clearReceipt() {
    if (sideMode && receiptState) receiptState = null;
  }

  function hasDestination(raw) {
    return sideMode && Boolean(parseMainAddress(raw));
  }

  function subscribeParentStatus(register) {
    const stop = register(status => {
      if (!sideMode) return;
      parentStatus = typeof status === 'string' ? status : null;
      paint();
    });
    unsubscribe = typeof stop === 'function' ? stop : null;
  }

  function dispose() {
    unsubscribe?.();
    unsubscribe = null;
  }

  async function submit(plan, rawValue) {
    const body = plan.body;
    const snapshot = { value: rawValue, owner: currentOwner() };
    receiptState = null;
    composerError('');
    setSubmitting(true);
    controls();
    paint();
    try {
      // The host resolves only after it verified the parent accepted the body.
      await forwardToParent(body);
      const currentSnapshot = { value: $('message').value, owner: currentOwner() };
      if (sameDraftOwner(snapshot.owner, currentSnapshot.owner)) {
        if (canClearAfterForward(snapshot, currentSnapshot)) {
          $('message').value = '';
          clearDraft();
          resizeComposer();
        }
        receiptState = { ...formatForwardReceipt(body), owner: currentSnapshot.owner };
      }
      paint();
    } catch (error) {
      composerError(forwardErrorMessage(error));
    } finally {
      setSubmitting(false);
      controls();
    }
  }

  return { setup, paint, clearReceipt, hasDestination, subscribeParentStatus, dispose, submit };
}
