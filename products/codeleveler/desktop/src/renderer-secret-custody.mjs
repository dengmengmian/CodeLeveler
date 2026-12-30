// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: secret custody.
// Factory with explicit live-binding accessors passed through `deps`.
import { el, iconButton, toast, openDialog } from './ui.mjs';
import { captureDraft } from './secret-review.mjs';
export function createSecretCustodyModule(deps) {
/* ---------------------------------------------------------- secret custody */

const SECRET_LEVEL_LABELS = { high_confidence: '高置信', ambiguous: '疑似' };

function secretFindingLabel(finding) {
  const key = finding?.key ? String(finding.key) : String(finding?.kind ?? '凭据');
  return `${SECRET_LEVEL_LABELS[finding?.level] ?? '疑似'} · ${key}`;
}

async function submitSecretCommand(command, { original, refs = [], steer }) {
  await deps.deliver(command);
  const key = deps.draftKey();
  if (deps.$('message').value.trim() === original) { deps.$('message').value = ''; deps.resizeComposer(); }
  deps.drafts.delete(key);
  deps.cleanDrafts.delete(key);
  deps.draftScan = { key: null, text: '', status: 'idle', findings: [], useTargets: [], useFields: [], error: null };
  deps.saveDrafts();
  const sent = new Set(refs.map(ref => ref.id));
  if (sent.size) {
    deps.attachmentDrafts.set(key, deps.attachments().filter(item => !sent.has(item.attachment?.id)));
    deps.renderAttachments();
  }
  if (steer) toast('已插话：将在当前回合的下一次模型调用中送达', { tone: 'info', holdMs: 2800 });
  else deps.pendingSubmit = true;
  deps.controls();
  await deps.refreshMetadata();
}

function openSecretReview({ original, refs = [], scan, complement = false }) {
  if (document.querySelector('.secret-review-modal')) return;
  const dialog = el('dialog', 'modal secret-review-modal');
  const card = el('div', 'secret-review-card');
  card.setAttribute('aria-label', '凭据审查');
  const head = el('div', 'secret-review-head');
  head.append(el('h2', undefined, '检测到疑似凭据'));
  const close = iconButton('close', '关闭凭据审查', { size: 16, tooltip: '关闭' });
  head.append(close);
  const findings = el('div', 'secret-review-findings');
  for (const finding of scan.findings) {
    findings.append(el('div', 'secret-review-finding', `${secretFindingLabel(finding)} ${finding.masked ?? ''}`.trim()));
  }
  const scope = [];
  if (scan.useTargets?.length) scope.push(`目标：${scan.useTargets.join(', ')}`);
  if (scan.useFields?.length) scope.push(`字段：${scan.useFields.join(', ')}`);
  const copy = el('div', 'secret-review-copy');
  copy.append(
    el('p', undefined, '发送前请选择如何处理这段内容。'),
    findings,
    el('p', 'secret-review-scope', scope.length ? scope.join(' · ') : '消息没有声明 dotenv 目标或字段。'),
    el('p', 'secret-review-note', '安全接管：值交给 Runtime 保管，消息里只出现引用，模型与 Provider 不会收到明文。'),
    el('p', 'secret-review-warning', '明文发送：模型与 Provider 会看到这些字节，并可能被其保存。只有你明确选择时才会这样发送。'),
  );
  const error = el('p', 'secret-review-error', '');
  error.hidden = true;
  const actions = el('div', 'secret-review-actions');
  const capture = el('button', 'button primary', '安全接管并发送');
  const plaintext = el('button', 'button secondary', '明文发送（模型与 Provider 可见）');
  const back = el('button', 'button secondary', '返回');
  const buttons = [capture, plaintext, back];
  for (const button of buttons) button.type = 'button';
  back.addEventListener('click', () => dialog.close());
  const send = async plaintextAck => {
    for (const button of buttons) button.disabled = true;
    error.hidden = true;
    try {
      if (!deps.current) await deps.createTask();
      const sessionId = deps.current.session.id;
      const running = ['running', 'waiting_user'].includes(deps.current.status);
      const steer = running && (complement ? deps.settings.busySend !== 'steer' : deps.settings.busySend === 'steer');
      // A client-side queued message would later be delivered through a path
      // that cannot carry captures; blocking is the honest outcome.
      if (running && !steer) throw new Error('回合仍在运行：排队发送不支持凭据接管；请选择插话发送或等待回合结束');
      let content = original;
      let secret_captures = [];
      if (!plaintextAck) {
        const captured = captureDraft(original, scan.findings, () => crypto.randomUUID());
        content = captured.content;
        secret_captures = captured.captures;
      }
      const command = steer
        ? { type: 'steer_user_input', session_id: sessionId, content, attachments: refs, secret_captures, plaintext_secret_ack: plaintextAck }
        : { type: 'submit_user_input', session_id: sessionId, content, attachments: refs, secret_captures, plaintext_secret_ack: plaintextAck };
      await submitSecretCommand(command, { original, refs, steer });
      dialog.close();
    } catch (sendError) {
      error.textContent = sendError?.message ?? '发送失败';
      error.hidden = false;
      for (const button of buttons) button.disabled = false;
    }
  };
  capture.addEventListener('click', () => void send(false));
  plaintext.addEventListener('click', () => void send(true));
  actions.append(capture, plaintext, back);
  card.append(head, copy, error, actions);
  dialog.append(card);
  close.addEventListener('click', () => dialog.close());
  openDialog(dialog, { initialFocus: capture, removeOnClose: true });
}

function openSecretPaste() {
  if (!deps.current) { deps.composerError('请先选择或新建会话，再粘贴凭据'); return; }
  if (document.querySelector('.secret-paste-modal')) return;
  const sessionId = deps.current.session.id;
  const dialog = el('dialog', 'modal secret-paste-modal');
  const card = el('div', 'secret-paste-card');
  card.setAttribute('aria-label', '安全粘贴凭据');
  const head = el('div', 'secret-review-head');
  head.append(el('h2', undefined, '安全粘贴凭据'));
  const close = iconButton('close', '关闭安全粘贴', { size: 16, tooltip: '关闭' });
  head.append(close);
  const input = el('input', 'secret-paste-input');
  input.type = 'password';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.setAttribute('aria-label', '凭据值');
  input.placeholder = '粘贴凭据';
  const status = el('p', 'secret-paste-status', '值只会交给 Runtime 保管；消息与日志中只出现引用。');
  const actions = el('div', 'secret-review-actions');
  const submit = el('button', 'button primary', '接管并插入');
  const cancel = el('button', 'button secondary', '取消');
  submit.type = 'button'; cancel.type = 'button';
  cancel.addEventListener('click', () => dialog.close());
  submit.addEventListener('click', () => {
    const value = input.value;
    if (!value) { status.textContent = '请输入凭据'; return; }
    submit.disabled = true;
    input.disabled = true;
    const requestId = crypto.randomUUID();
    deps.pendingSecretPaste.set(requestId, { sessionId, dialog, input, status, submit });
    // The plaintext leaves the DOM field immediately; the command object is
    // the only copy in this renderer.
    input.value = '';
    status.textContent = '正在接管…';
    deps.deliver({ type: 'capture_secret', session_id: sessionId, request_id: requestId, value })
      .catch(error => {
        deps.pendingSecretPaste.delete(requestId);
        status.textContent = error?.message ?? '接管失败';
        submit.disabled = false;
        input.disabled = false;
      });
    setTimeout(() => {
      const pending = deps.pendingSecretPaste.get(requestId);
      if (!pending) return;
      deps.pendingSecretPaste.delete(requestId);
      // A command receipt is not custody. Without the structured event the
      // outcome is unknown; do not insert a reference that may not exist.
      pending.status.textContent = '接管结果未知：未收到 Runtime 确认，未插入引用';
      pending.submit.disabled = false;
      pending.input.disabled = false;
    }, 20000);
  });
  actions.append(submit, cancel);
  card.append(head, input, status, actions);
  dialog.append(card);
  close.addEventListener('click', () => dialog.close());
  openDialog(dialog, {
    initialFocus: input,
    removeOnClose: true,
    onClose: () => {
      // A closed dialog cannot receive its own capture answer; dropping the
      // pending entry keeps the late event from writing into the composer.
      for (const [id, pending] of deps.pendingSecretPaste) if (pending.dialog === dialog) deps.pendingSecretPaste.delete(id);
    },
  });
}

function applySecretCaptureEvent(event) {
  const pending = deps.pendingSecretPaste.get(event.request_id);
  if (!pending || pending.sessionId !== event.session_id) return;
  deps.pendingSecretPaste.delete(event.request_id);
  if (event.type === 'secret_captured') {
    const input = deps.$('message');
    const token = `[secret:${event.secret_ref}]`;
    const prefix = input.value && !input.value.endsWith('\n') ? ' ' : '';
    input.value += prefix + token;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    pending.dialog.close();
    toast(`已安全接管：${event.masked ?? ''}`, { tone: 'success', holdMs: 3200 });
    return;
  }
  pending.status.textContent = event.error || '接管失败';
  pending.submit.disabled = false;
  pending.input.disabled = false;
}
  return {
    openSecretReview,
    openSecretPaste,
    applySecretCaptureEvent,
  };
}