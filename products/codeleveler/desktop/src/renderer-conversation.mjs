// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: conversation.
// Factory with explicit live-binding accessors passed through `deps`.
import { botMessageText, botNotice, botSessionTitle } from './bots.mjs';
import { displaySideMessage } from './side-chat.mjs';
import { renderMarkdown } from './markdown.mjs';
import { cacheHitReading, formatTokenCount, telemetryProjection } from './telemetry.mjs';
import {
  toolLabel, toolTarget, toolSummary, toolPresentationKind, safeToolText, safeToolPatch, safeToolArguments, messageKind, composerCommandSpan,
  contractToolStatus, displayPreview, commandProgressToolId, confirmedDiffOf, diffCounts, messageTime, conversationItems, executionStatusParts,
  elapsedLabel, conversationPlan, recapDetail, outputMayBeTruncated, canViewFullOutput, turnDelivery, receiptMarker, failureCardIsCurrent,
  failureRetryDraft, turnProcesses,
} from './presentation.mjs';
import { TranscriptWindowStore, transcriptOwnerKey, anchorScrollDelta, centerScrollDelta, visibleRectBounds } from './transcript-window.mjs';
import { mcpToolAuxTitle } from './tool-presentation.mjs';
import { terminalEvents, sessionModelState, sameModel } from './state.mjs';
import { fileIcon } from './icons.mjs';
import { triggerLabel } from './schedules.mjs';
import { el, iconNode, iconButton, toast, openMenu, confirmDialog, copyText, openDialog, closeDialog, wireTabs } from './ui.mjs';
import { secretReferences } from './secret-review.mjs';
export function createConversationModule(deps) {
/* ---------------------------------------------------------- conversation */

// Stored images are content-addressed: a message or tool card names a hash,
// and the Runtime returns the bytes. Caching is per client and bounded; the
// image itself is never persisted in a tab record or localStorage.
const imageDataCache = new Map();
const IMAGE_DATA_CACHE_MAX = 48;
const LIGHTBOX_MIME = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp']);

function storedImageData(ref) {
  const sha256 = String(ref?.sha256 ?? '');
  if (!/^[a-f0-9]{64}$/.test(sha256)) return Promise.reject(new Error('图片引用无效'));
  const cached = imageDataCache.get(sha256);
  if (cached) return Promise.resolve(cached);
  return deps.api.fetchImage(sha256).then(result => {
    const mime = String(result?.mime_type ?? '');
    const data = result?.data_base64;
    // A raster image is the only thing this surface renders; an HTML or SVG
    // payload would be active content, so it is refused rather than embedded.
    if (!LIGHTBOX_MIME.has(mime) || typeof data !== 'string' || !data) throw new Error('图片数据无效');
    const url = `data:${mime};base64,${data}`;
    if (imageDataCache.size >= IMAGE_DATA_CACHE_MAX) imageDataCache.delete(imageDataCache.keys().next().value);
    imageDataCache.set(sha256, url);
    return url;
  });
}

function imageCaption(ref, index, total) {
  const name = typeof ref?.name === 'string' && ref.name ? ref.name : `图片 ${index + 1}`;
  const size = ref?.width && ref?.height ? `${ref.width}×${ref.height}` : '';
  const suffix = total > 1 ? ` · ${index + 1}/${total}` : '';
  return size ? `${name} · ${size}${suffix}` : `${name}${suffix}`;
}

/** A small clickable thumbnail; the real bytes load lazily and a failure says
 *  so instead of drawing a tile that pretends to be the picture. */
function storedImageTile(ref, refs, index) {
  const tile = el('button', 'message-image-tile');
  tile.type = 'button';
  tile.dataset.sha256 = String(ref?.sha256 ?? '');
  tile.dataset.imageIndex = String(index);
  tile.setAttribute('aria-label', imageCaption(ref, index, refs.length));
  tile.title = imageCaption(ref, index, refs.length);
  const placeholder = el('span', 'message-image-loading', '…');
  tile.append(placeholder);
  storedImageData(ref).then(url => {
    const image = el('img', 'message-image-thumb');
    image.src = url;
    image.alt = imageCaption(ref, index, refs.length);
    image.draggable = false;
    tile.replaceChildren(image);
    tile.classList.add('ready');
  }).catch(error => {
    tile.classList.add('unavailable');
    tile.replaceChildren(iconNode('image', { size: 18 }), el('span', 'message-image-unavailable', '图片不可用'));
    tile.title = `图片不可用：${error?.message ?? '文件缺失'}`;
  });
  return tile;
}

/** A bounded strip (at most four tiles plus a +N remainder). */
function storedImageStrip(refs, className = 'message-images') {
  const row = el('div', className);
  row.classList.toggle('single', refs.length === 1);
  for (let index = 0; index < Math.min(refs.length, 4); index += 1) {
    row.append(storedImageTile(refs[index], refs, index));
  }
  if (refs.length > 4) row.append(el('span', 'message-image-more', `+${refs.length - 4}`));
  return row;
}

/** A lightbox for one stored image or a set. It lives only while open and is
 *  never written to the persisted rightbar state. */
function openImageLightbox(refs, start = 0) {
  document.querySelector('#image-lightbox')?.remove();
  let index = Math.max(0, Math.min(start, refs.length - 1));
  const dialog = el('dialog', 'modal image-lightbox');
  dialog.id = 'image-lightbox';
  const card = el('div', 'modal-card image-lightbox-card');
  const head = el('div', 'modal-head');
  const title = el('strong', undefined, '图片');
  const close = iconButton('close', '关闭图片查看器');
  close.classList.add('modal-close');
  head.append(title, close);
  const body = el('div', 'image-lightbox-body');
  const image = el('img', 'image-lightbox-image');
  image.alt = '';
  const loading = el('div', 'image-lightbox-state', '正在读取图片…');
  body.append(loading, image);
  const meta = el('div', 'image-lightbox-meta');
  const actions = el('div', 'modal-actions');
  const prev = el('button', 'button secondary small', '上一张');
  prev.type = 'button';
  const next = el('button', 'button secondary small', '下一张');
  next.type = 'button';
  const done = el('button', 'button primary small', '关闭');
  done.type = 'button';
  actions.append(prev, next, done);
  card.append(head, body, meta, actions);
  dialog.append(card);
  document.body.append(dialog);
  const render = () => {
    const ref = refs[index];
    title.textContent = imageCaption(ref, index, refs.length);
    meta.textContent = ref?.mime_type ? `${ref.mime_type}${ref?.sha256 ? ` · ${String(ref.sha256).slice(0, 12)}…` : ''}` : '';
    prev.disabled = refs.length < 2;
    next.disabled = refs.length < 2;
    loading.hidden = false;
    loading.textContent = '正在读取图片…';
    image.removeAttribute('src');
    image.hidden = true;
    storedImageData(ref).then(url => {
      image.src = url;
      image.hidden = false;
      loading.hidden = true;
    }).catch(error => {
      loading.hidden = false;
      loading.textContent = `图片不可用：${error?.message ?? '文件缺失'}`;
    });
  };
  const step = delta => { index = (index + delta + refs.length) % refs.length; render(); };
  prev.addEventListener('click', () => step(-1));
  next.addEventListener('click', () => step(1));
  close.addEventListener('click', () => dialog.close());
  done.addEventListener('click', () => dialog.close());
  dialog.addEventListener('keydown', event => {
    if (event.key === 'ArrowLeft') { event.preventDefault(); step(-1); }
    if (event.key === 'ArrowRight') { event.preventDefault(); step(1); }
  });
  render();
  openDialog(dialog, { initialFocus: done, removeOnClose: true });
}

function clarificationAnswerNode(existing, item) {
  const key = `clarification:${item.toolId}`;
  let row = existing.get(key);
  if (!row) {
    row = el('article', 'message user flow-turn clarification-answer');
    row.dataset.key = key;
    row.dataset.toolId = item.toolId;
    const bubble = el('div', 'bubble clarification-answer-bubble');
    bubble.append(el('div', 'clarification-answer-question'), el('div', 'clarification-answer-reply'));
    row.append(bubble);
  }
  const signature = JSON.stringify([item.question, item.answer]);
  if (row.dataset.signature !== signature) {
    row.dataset.signature = signature;
    row.querySelector('.clarification-answer-question').textContent = item.question;
    row.querySelector('.clarification-answer-reply').textContent = item.answer;
  }
  return row;
}

function userMessageNode(existing, message) {
  const key = `message:${message.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('article', 'message user');
    row.dataset.key = key;
    row.dataset.messageId = message.id;
    row.append(el('div', 'bubble'), el('div', 'message-actions'));
  }
  const bubble = row.querySelector('.bubble');
  const displayText = deps.sideMode ? displaySideMessage(message.text) : message.text;
  const span = composerCommandSpan(message.text, deps.commandCatalog());
  const inBot = !span && message.text.startsWith('[') && deps.botNav.isBotSession(deps.current.session.id);
  const source = span ? `${message.text}\0${span.token}\0${span.enabled}`
    : inBot ? deps.botLocale() + '\0' + message.text : `${displayText}\0${message.text}`;
  if (deps.renderedSources.get(bubble) !== source) {
    deps.renderedSources.set(bubble, source);
    bubble.classList.toggle('markdown', !span);
    // Typed line breaks are kept: a user's single newline is a line break.
    if (!span) {
      const notice = botNotice(message.text, inBot);
      const display = inBot ? botMessageText(message.text, deps.botLocale()) : displayText;
      if (notice) bubble.replaceChildren();
      else renderMarkdown(bubble, display, { onLink: deps.openMessageLink, breaks: true, ...deps.codeWrapOptions(`message:${message.id}`) });
      if (notice || (!deps.sideMode && display !== message.text)) {
        const details = el('details', 'bot-notice');
        const detailKey = `details:${message.id}`;
        const detailSet = deps.openDetails;
        details.open = detailSet.has(detailKey);
        details.addEventListener('toggle', () => deps.rememberDisclosure(detailSet, detailKey, details.open));
        const title = notice ? deps.botText('Worker 协作记录', 'Worker coordination') : deps.botText('查看原文', 'Original message');
        details.append(el('summary', '', title), el('pre', '', message.text));
        bubble.append(details);
      }
    } else {
      bubble.replaceChildren();
      if (span.before) bubble.append(span.before);
      bubble.append(el('span', 'slash-token', span.token));
      if (span.after) bubble.append(span.after);
    }
  }
  decorateMessageActions(row, message);
  const images = Number(message.images ?? 0);
  const refs = Array.isArray(message.image_refs) ? message.image_refs : [];
  const signature = `${images}:${refs.map(ref => String(ref?.sha256 ?? '')).join(',')}`;
  let imageRow = row.querySelector('.message-images');
  if (images > 0 && !imageRow) {
    imageRow = el('div', 'message-images');
    row.querySelector('.bubble').after(imageRow);
  }
  if (imageRow && imageRow.dataset.signature !== signature) {
    imageRow.dataset.signature = signature;
    imageRow.replaceChildren();
    if (refs.length > 0) {
      // The runtime persisted the stored image for this message, so the
      // thumbnail is the real picture and opens at full size.
      const strip = storedImageStrip(refs);
      strip.dataset.signature = signature;
      imageRow.replaceWith(strip);
      imageRow = strip;
    } else {
      // A legacy row carries only a count: the bytes were never stored in a
      // form this client can read, and pretending otherwise would fake the
      // person's own history.
      imageRow.classList.toggle('single', images === 1);
      for (let index = 0; index < Math.min(images, 4); index += 1) {
        const tile = el('span', 'message-image-tile unavailable');
        tile.setAttribute('aria-label', `图片 ${index + 1}：历史消息只保存了数量，原始图片不可用`);
        tile.title = '历史消息只保存了数量，原始图片不可用';
        tile.append(iconNode('image', { size: images === 1 ? 28 : 18 }), el('span', 'message-image-unavailable', '图片不可用'));
        imageRow.append(tile);
      }
      if (images > 4) imageRow.append(el('span', 'message-image-more', `+${images - 4}`));
    }
  }
  if (images <= 0 && imageRow) imageRow.remove();
  renderUserExtras(row, message);
  return row;
}

/** One assistant message: interim narration and the committed answer share the
 * same node so a completed turn changes its weight without re-creating a row.
 * The classification itself comes from `conversationItems`, never from prose. */
function assistantTextNode(existing, item, processTime = false) {
  const message = item.message;
  const key = `message:${message.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('article', 'message assistant');
    row.dataset.key = key;
    row.dataset.messageId = message.id;
    row.append(el('div', 'markdown'), el('div', 'message-actions'));
  }
  row.classList.toggle('narration', item.kind === 'narration');
  row.classList.toggle('final', item.kind === 'final');
  row.classList.toggle('streaming', !!item.streaming);
  const body = row.querySelector('.markdown');
  const filePaths = new Set(item.filePaths ?? []);
  const source = JSON.stringify([item.text, [...filePaths]]);
  if (deps.renderedSources.get(body) !== source) {
    deps.renderedSources.set(body, source);
    const savedSelection = body.isConnected ? deps.captureVisibleSelection(body) : null;
    renderMarkdown(body, item.text, { onLink: deps.openMessageLink, filePaths, ...deps.codeWrapOptions(`message:${message.id}`) });
    for (const reference of body.querySelectorAll('.markdown-file-link')) reference.prepend(fileIcon(reference.title.split('#')[0]));
    if (savedSelection) deps.restoreVisibleSelection(body, savedSelection);
  }
  decorateMessageActions(row, message, item.terminal, processTime);
  return row;
}

/** Runtime-authored rows sit on the transcript but never look like the person
 * speaking, and a compaction summary is never the model's answer. */
function runtimeNoticeNode(existing, item) {
  const key = `message:${item.message.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('section', 'message notice');
    row.dataset.key = key;
    row.dataset.messageId = item.message.id;
    row.append(el('span', 'notice-pill'), el('span', 'notice-text'));
  }
  row.classList.toggle('summary-notice', item.kind === 'summary');
  row.querySelector('.notice-pill').textContent = item.kind === 'summary' ? '上下文摘要' : item.label;
  row.querySelector('.notice-text').textContent = item.text;
  renderRecapDetail(row, item);
  return row;
}

/**
 * The runtime's own recap facts beyond display_summary: the plan steps the
 * model declared complete and why the window stopped. Older runtimes omit
 * both fields; the row then stays the plain summary it always was.
 */
function renderRecapDetail(row, item) {
  const recap = item.message.noticeKind === 'goal_recap' ? item.message.recap : null;
  const detail = recapDetail(recap);
  let toggle = row.querySelector('.recap-toggle');
  let body = row.querySelector('.recap-detail');
  if (!detail.steps.length && !detail.stop) {
    toggle?.remove();
    body?.remove();
    return;
  }
  const recapKey = `recap:${item.message.id}`;
  const expanded = deps.openRecaps.has(recapKey);
  if (!toggle) {
    toggle = el('button', 'recap-toggle', expanded ? '收起' : '详情');
    toggle.type = 'button';
    row.append(toggle);
  }
  if (!body) {
    body = el('div', 'recap-detail');
    row.append(body);
  }
  body.hidden = !expanded;
  toggle.setAttribute('aria-expanded', String(expanded));
  toggle.textContent = expanded ? '收起' : '详情';
  body.replaceChildren();
  if (detail.steps.length) {
    body.append(el('div', 'recap-section', '已完成步骤（模型声明）'));
    for (const step of detail.steps) body.append(el('div', 'recap-step', `✓ ${step}`));
  }
  if (detail.stop) {
    body.append(el('div', 'recap-section', '停止原因'));
    body.append(el('div', 'recap-stop-text', detail.stop));
  }
}

function renderUserExtras(row, message) {
  const files = Array.isArray(message.files) ? message.files : [];
  const references = Array.isArray(message.references) ? message.references : [];
  const secretTokens = secretReferences(String(message.text ?? ''));
  const signature = JSON.stringify([files, references, secretTokens]);
  let extras = row.querySelector('.user-extras');
  if (!extras) {
    extras = el('div', 'user-extras');
    row.append(extras);
  }
  if (extras.dataset.signature === signature) return;
  extras.dataset.signature = signature;
  extras.replaceChildren();
  for (const file of files) {
    const card = el('div', 'message-file-card');
    const name = String(file?.name ?? file?.path ?? '附件');
    const extension = name.includes('.') ? name.split('.').pop().slice(0, 8).toUpperCase() : '';
    const size = Number(file?.size_bytes ?? 0);
    card.title = name;
    card.append(
      iconNode('fileText', { size: 22 }),
      el('span', 'message-file-body', `${name}`),
      el('span', 'message-file-meta', [extension, size ? `${Math.max(1, Math.round(size / 1024))} KB` : ''].filter(Boolean).join(' · ')),
    );
    extras.append(card);
  }
  if (references.length) {
    const chips = el('div', 'message-refs');
    for (const reference of references) {
      const label = String(reference?.label ?? reference?.path ?? reference?.name ?? '引用');
      chips.append(el('span', 'message-ref-chip', label));
    }
    extras.append(chips);
  }
  if (secretTokens.length) {
    const row = el('div', 'secret-revoke-row');
    for (const reference of secretTokens) {
      const stateKey = `${message.id ?? ''}:${reference}`;
      const already = deps.requestedRevokes.has(stateKey);
      const button = el('button', 'secret-revoke', already ? '已请求撤销' : `撤销凭据 ${reference.slice(0, 12)}…`);
      button.type = 'button';
      button.disabled = already;
      button.title = '撤销后该引用立即失效；已写入 .env 的内容不受影响';
      button.addEventListener('click', () => deps.action(async () => {
        const ok = await confirmDialog({
          title: '撤销凭据？',
          body: '撤销后，该引用立即失效；已写入 .env 的内容不受影响。',
          confirm: '撤销',
          danger: true,
        });
        if (!ok) return;
        await deps.deliver({ type: 'revoke_secret', session_id: deps.current.session.id, secret_ref: reference });
        deps.requestedRevokes.add(stateKey);
        // The Runtime's own notification reports whether anything was revoked;
        // this row only records that the request was sent.
        renderConversation();
      }));
      row.append(button);
    }
    extras.append(row);
  }
}

function decorateMessageActions(row, message, terminal = null, processTime = false) {
  let actions = row.querySelector('.message-actions');
  if (!actions) { actions = el('div', 'message-actions'); row.append(actions); }
  const time = messageTime(message);
  const signature = JSON.stringify([message.id, message.text, time, terminal?.usage, terminal?.elapsedMs, processTime]);
  if (actions.dataset.for === signature) return;
  actions.dataset.for = signature;
  const copy = el('button', 'message-copy');
  copy.type = 'button';
  copy.setAttribute('aria-label', '复制消息');
  copy.dataset.tooltip = '复制';
  copy.dataset.messageAction = 'copy';
  copy.append(iconNode('copy', { size: 15 }));
  const branch = el('button', 'message-copy branch-action');
  branch.type = 'button';
  branch.setAttribute('aria-label', '从当前会话分叉');
  branch.dataset.tooltip = '从当前会话分叉（Runtime 为会话级）';
  branch.dataset.messageAction = 'branch';
  branch.append(iconNode('fork', { size: 15 }));
  const discuss = el('button', 'message-copy message-side-question');
  discuss.type = 'button';
  discuss.setAttribute('aria-label', '在侧边聊天中讨论');
  discuss.dataset.tooltip = '在侧边聊天中讨论';
  discuss.dataset.messageAction = 'discuss';
  discuss.append(iconNode('chat', { size: 15 }));
  const childContext = !!deps.agentDrilldown;
  actions.replaceChildren(copy, ...(deps.sideMode || childContext ? [] : [discuss]), ...(childContext ? [] : [branch]));
  if (messageKind(message) === 'assistant') {
    const good = el('button', 'message-copy');
    good.type = 'button';
    good.setAttribute('aria-label', '好的回答');
    good.dataset.tooltip = '好的回答';
    good.dataset.messageAction = 'good';
    good.append(iconNode('thumbUp', { size: 15 }));
    const bad = el('button', 'message-copy');
    bad.type = 'button';
    bad.setAttribute('aria-label', '有问题的回答');
    bad.dataset.tooltip = '有问题的回答';
    bad.dataset.messageAction = 'bad';
    bad.append(iconNode('thumbDown', { size: 15 }));
    const toParent = deps.sideMode ? el('button', 'message-copy side-chat-to-parent') : null;
    if (toParent) {
      toParent.type = 'button';
      toParent.setAttribute('aria-label', '发送到主会话');
      toParent.dataset.tooltip = '发送到主会话';
      toParent.dataset.messageAction = 'side-parent';
      toParent.append(iconNode('arrowUp', { size: 15 }));
    }
    actions.replaceChildren(copy, ...(toParent ? [toParent] : childContext ? [] : [discuss]), good, bad, ...(childContext ? [] : [branch]));
  }
  if (terminal?.usage) {
    const usage = terminal.usage;
    const total = usage.input_tokens + usage.output_tokens;
    const count = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 }).format(total);
    const button = el('button', 'message-usage');
    button.type = 'button';
    button.dataset.messageAction = 'usage';
    button.dataset.usage = JSON.stringify(usage);
    button.append(iconNode('layers', { size: 13 }), el('span', undefined, `用量 ${count} tok`));
    button.setAttribute('aria-label', '查看本轮 Token 用量');
    actions.append(button);
  }
  const elapsed = elapsedLabel(terminal?.elapsedMs);
  if (elapsed && !time && !processTime) actions.append(el('span', 'message-elapsed', `用时 ${elapsed}`));
  if (time) {
    const stamp = el('time', 'message-time', new Date(time).toLocaleString('zh-CN', { month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false }));
    stamp.title = new Date(time).toLocaleString('zh-CN', { year:'numeric', month:'long', day:'numeric', hour:'2-digit', minute:'2-digit', hour12:false });
    stamp.dateTime = time;
    if (messageKind(message) === 'user') actions.prepend(stamp);
    else actions.append(stamp);
  }
}

function openSideParentPreview(text = '') {
  if (!deps.sideMode || !deps.current) return;
  if (document.querySelector('dialog.side-chat-parent-preview')) return;
  const dialog = el('dialog', 'modal side-chat-parent-preview');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '发送到主会话'));
  const close = iconButton('close', '关闭', { size: 16, tooltip: '关闭' });
  head.append(close);
  const hint = el('p', 'confirm-body', '确认前可编辑内容；发送后会进入主会话，可能影响主任务。');
  const input = el('textarea', 'side-chat-parent-preview-input');
  input.rows = 4;
  input.value = String(text ?? '').trim();
  input.placeholder = '输入或编辑要发送到主会话的内容';
  input.setAttribute('aria-label', '发送到主会话内容');
  const error = el('p', 'composer-error', '');
  error.hidden = true;
  error.setAttribute('role', 'alert');
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  const confirm = el('button', 'button primary side-chat-parent-preview-confirm', '确认发送到主会话');
  confirm.type = 'button';
  actions.append(cancel, confirm);
  card.append(head, hint, input, error, actions);
  dialog.append(card);
  let sending = false;
  const closeDialog = () => dialog.close();
  close.addEventListener('click', closeDialog);
  cancel.addEventListener('click', closeDialog);
  confirm.addEventListener('click', async () => {
    if (sending) return;
    const value = input.value.trim();
    if (!value) { error.textContent = '请输入要发送到主会话的内容'; error.hidden = false; input.focus(); return; }
    sending = true;
    confirm.disabled = true;
    cancel.disabled = true;
    error.hidden = true;
    try {
      await deps.api.forwardToParent(value);
      dialog.close();
      toast('已发送到主会话', { tone: 'success', holdMs: 2200 });
    } catch (failure) {
      sending = false;
      confirm.disabled = false;
      cancel.disabled = false;
      error.textContent = failure?.message ?? '发送到主会话失败';
      error.hidden = false;
    }
  });
  // Escape must stay blocked while the confirmation is in flight.
  dialog.addEventListener('cancel', event => {
    if (!sending) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  });
  openDialog(dialog, { initialFocus: input, removeOnClose: true });
  input.select();
}

function openTurnUsage(usage) {
  const anchor = document.activeElement;
  const dialog = el('dialog', 'modal turn-usage-dialog');
  const card = el('div', 'modal-card');
  const head = el('header', 'modal-head');
  const title = el('h2', undefined, '本轮 Token 用量');
  title.id = 'turn-usage-title';
  dialog.setAttribute('aria-labelledby', title.id);
  const close = iconButton('close', '关闭本轮用量', { size: 16 });
  close.addEventListener('click', () => dialog.close());
  head.append(title, close);
  const format = value => value == null ? '未报告' : formatTokenCount(value);
  const rows = [['输入', format(usage.input_tokens)], ['输出', format(usage.output_tokens)], ['缓存读', format(usage.cached_input_tokens)]];
  if (usage.unmeasured_requests) rows.push(['未报告用量的请求', String(usage.unmeasured_requests)]);
  card.append(head, tokenStatsRows(rows));
  dialog.append(card);
  openDialog(dialog, {
    returnFocus: () => (anchor?.isConnected ? anchor : null),
    removeOnClose: true,
  });
}

function liveThoughtNode(existing, text, showElapsed) {
  let node = existing.get('thought:live');
  if (!node) {
    node = el('div', 'thought-row thought-live');
    node.dataset.key = 'thought:live';
    const head = el('div', 'thought-summary');
    head.append(
      el('span', 'running-dot'),
      el('span', 'thought-label', '正在分析请求'),
      el('span', 'thought-preview'),
      el('span', 'thought-elapsed'),
    );
    node.append(head);
  }
  // The live row is one line of activity, not the analysis transcript: the
  // latest reasoning line is the signal, and the settled Thought keeps the body.
  const latest = text.split('\n').map(line => line.trim()).filter(Boolean).at(-1) ?? '';
  node.querySelector('.thought-preview').textContent = latest;
  node.querySelector('.thought-elapsed').hidden = !showElapsed;
  return node;
}

function toolArgs(tool) {
  if (tool?.arguments && typeof tool.arguments === 'object') return tool.arguments;
  if (typeof tool?.arguments !== 'string' || !tool.arguments.trim()) return null;
  try { return JSON.parse(tool.arguments); } catch { return null; }
}

function toolCopyButton(text) {
  const button = el('button', 'tool-copy');
  button.type = 'button';
  button.setAttribute('aria-label', '复制');
  button.dataset.tooltip = '复制';
  button.append(iconNode('copy', { size: 14 }));
  button.addEventListener('click', async () => {
    const ok = await copyText(deps.api, text, { quiet: true, showFailure: true });
    button.replaceChildren(iconNode(ok ? 'check' : 'copy', { size: 14 }));
    setTimeout(() => button.replaceChildren(iconNode('copy', { size: 14 })), 1000);
  });
  return button;
}

const toolStatusLabels = {
  ok: '成功', failed: '失败', running: '运行中', waiting: '等待审批', cancelled: '已取消', unknown: '结果未知',
};

function toolStatusIcon(status) {
  const glyph = { ok: 'checkCircle', failed: 'xCircle', running: 'refresh', waiting: 'clock', cancelled: 'minus' };
  return iconNode(glyph[status] ?? 'question', { size: 14, stroke: 1.9 });
}

function liveToolElapsed(id) {
  const start = deps.current?.liveToolClocks?.get(id);
  return start === undefined ? '' : `${Math.max(0, Math.floor((performance.now() - start) / 1000))}s`;
}

function setToolDuration(node, activeId, settled = '') {
  if (activeId) node.dataset.liveToolClock = activeId;
  else delete node.dataset.liveToolClock;
  node.textContent = activeId ? liveToolElapsed(activeId) : settled;
}

function observeLiveToolClock(event) {
  if (event.type === 'tool_call_started' && !deps.current.approvals.some(item => item.call_id === event.id)) {
    const clocks = deps.current.liveToolClocks ??= new Map();
    if (!clocks.has(event.id)) clocks.set(event.id, performance.now());
  } else if (event.type === 'tool_call_completed') {
    deps.current.liveToolClocks?.delete(event.id);
  } else if (event.type === 'approval_requested') {
    deps.current.liveToolClocks?.delete(event.request.call_id);
  } else if (event.type === 'command_progress') {
    const approvalIds = new Set(deps.current.approvals.map(item => String(item.call_id ?? '')));
    const id = commandProgressToolId(deps.current.tools, approvalIds, event.label);
    deps.current.commandProgressCallId = id;
    if (id && Number.isFinite(event.elapsed_ms) && event.elapsed_ms >= 0) {
      const callId = deps.current.tools.find(tool => tool.id === id)?.callId ?? id;
      (deps.current.liveToolClocks ??= new Map()).set(callId, performance.now() - event.elapsed_ms);
    }
  } else if (terminalEvents.has(event.type)) {
    deps.current.liveToolClocks?.clear();
    deps.current.commandProgressCallId = null;
  }
}

function toolContextMenu(event, row, anchor = null) {
  event.preventDefault();
  const tool = deps.activeTranscriptState()?.tools.find(item => item.id === row.dataset.toolId);
  if (!tool) return;
  const { label, target } = toolSummary(tool);
  const copy = (label, value) => ({ label, onSelect: () => copyText(deps.api, value(), { showFailure: true }) });
  const items = [
    { label: '查看调用详情', onSelect: () => openCallInspector(tool) },
    copy('复制操作摘要', () => [label, target].filter(Boolean).join(' ')),
  ];
  if (tool.arguments) items.push(copy('复制工具参数', () => safeToolArguments(tool)));
  if (tool.preview) items.push(copy(tool.status === 'failed' ? '复制错误记录' : '复制结果记录', () => safeToolText(tool.preview)));
  items.push(copy('复制调用 ID', () => safeToolText(tool.callId ?? tool.id)));
  openMenu({ anchor: anchor ?? event.currentTarget, items, width: 180, point: { x: event.clientX, y: event.clientY } });
}

const renderedTools = new WeakMap();
function toolNode(existing, tool) {
  const key = `tool:${tool.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('details', 'tool-row');
    row.dataset.key = key;
    row.dataset.toolId = tool.id;
    const summary = el('summary', 'tool-summary');
    const lead = el('span', 'tool-status');
    summary.append(lead, el('span', 'tool-label'), el('span', 'tool-aux-title'), el('span', 'tool-target'), el('span', 'tool-state'), el('span', 'tool-extras'), iconNode('chevronRight', { size: 13, className: 'tool-chevron' }), el('span', 'tool-duration'));
    row.append(summary);
    row.open = deps.openTools.has(tool.id);
  }
  const callId = tool.callId ?? tool.id;
  const waiting = tool.status === 'running' && deps.activeTranscriptState()?.approvals.some(item => item.call_id === callId);
  const status = waiting ? 'waiting' : contractToolStatus(tool.status);
  // Auxiliary MCP label from the live catalog: display only, never identity.
  const auxTitle = mcpToolAuxTitle(tool.name, deps.currentSource ?? null);
  if (renderedTools.get(row) === tool && row.dataset.status === status && row.dataset.auxTitle === auxTitle) return row;
  renderedTools.set(row, tool);
  row.dataset.status = status;
  row.dataset.auxTitle = auxTitle;
  row.dataset.kind = toolPresentationKind(tool.name);
  // The structured model-facing name, for a client that must identity a tool
  // by server + remote name rather than by its display label.
  row.dataset.toolName = String(tool.name ?? '');
  const { label, target, reason } = toolSummary(tool);
  const summary = row.querySelector('.tool-summary');
  const state = status === 'failed' ? reason : ['waiting', 'cancelled', 'unknown'].includes(status) ? toolStatusLabels[status] : '';
  summary.querySelector('.tool-status').replaceChildren(toolStatusIcon(status));
  summary.querySelector('.tool-label').textContent = status === 'running' ? '正在' + label : label;
  const aux = summary.querySelector('.tool-aux-title');
  if (aux) {
    aux.textContent = auxTitle;
    aux.hidden = !auxTitle;
  }
  summary.querySelector('.tool-target').textContent = target;
  summary.querySelector('.tool-state').textContent = state;
  summary.setAttribute('aria-expanded', String(row.open));
  const extras = summary.querySelector('.tool-extras');
  extras.replaceChildren();
  if (row.dataset.kind === 'command' && tool.exit_code !== undefined && tool.exit_code !== null && tool.exit_code !== 0) {
    extras.append(el('span', 'tool-exit', `退出码 ${tool.exit_code}`));
  }
  if (row.dataset.kind === 'edit') {
    const patch = confirmedDiffOf(tool);
    if (patch) {
      const [added, removed] = diffCounts(patch);
      extras.append(el('span', 'tool-diffstat add', `+${added}`), el('span', 'tool-diffstat del', `−${removed}`));
    }
  }
  const toolImages = Array.isArray(tool.images) ? tool.images : [];
  if (toolImages.length > 0) {
    const badge = el('span', 'tool-image-badge', `图片 ${toolImages.length}`);
    badge.title = '展开查看工具返回的图片';
    extras.append(badge);
  }
  summary.setAttribute('aria-label', [label, auxTitle, target, toolStatusLabels[status], state !== toolStatusLabels[status] && state, extras.textContent].filter(Boolean).join('，'));
  setToolDuration(row.querySelector('.tool-duration'), status === 'running' ? callId : null,
    tool.durationMs && !waiting ? `${(tool.durationMs / 1000).toFixed(tool.durationMs < 10000 ? 1 : 0)}s` : '');
  if (typeof tool.name === 'string' && tool.name.startsWith('browser_')) {
    if (!row.querySelector('.browser-activity-link')) {
      const link = el('button', 'browser-activity-link', '查看活动');
      link.type = 'button';
      row.querySelector('.tool-summary').append(link);
    }
  }
  if (row.open) renderToolDetails(row, tool.id);
  return row;
}

/** Recompute the live catalog title for every mounted tool row. Clearing or
 *  refreshing the MCP catalog must update mounted aria-labels immediately, not
 *  wait for a full transcript render. */
function refreshMountedToolTitles() {
  const list = deps.$('conversation');
  if (!list) return;
  const state = deps.activeTranscriptState?.();
  if (!state) return;
  const existing = new Map();
  for (const row of list.querySelectorAll('.tool-row[data-key]')) {
    if (row?.dataset?.key) existing.set(row.dataset.key, row);
  }
  if (!existing.size) return;
  for (const tool of state.tools ?? []) {
    if (!existing.has(`tool:${tool.id}`)) continue;
    toolNode(existing, tool);
  }
}

function toolFilePath(tool) {
  const args = toolArgs(tool) ?? {};
  for (const key of ['path', 'file', 'file_path']) if (typeof args[key] === 'string' && args[key]) return args[key];
  const target = args.target;
  if (typeof target === 'string' && /\.[A-Za-z0-9]{1,8}$/.test(target)) return target;
  const located = /^([^\n:]+\.[A-Za-z0-9]{1,8}):\d+/.exec(String(displayPreview(tool) ?? ''));
  return located ? located[1] : null;
}

function toolFileButton(tool, label = '打开文件') {
  const path = toolFilePath(tool);
  if (!path || safeToolText(path) !== path || path.startsWith('/') || /^https?:/i.test(path)) return null;
  const button = el('button', 'tool-open-file');
  button.type = 'button';
  button.title = `在 Preview 中打开 ${path}`;
  button.append(iconNode('file', { size: 12 }), el('span', undefined, label));
  button.addEventListener('click', event => {
    event.preventDefault();
    event.stopPropagation();
    deps.openPreviewForPath(path);
  });
  return button;
}

// The event preview may include model-only feedback. A plain-text result
// has no trustworthy boundary. Keep it intact in the call inspector.
function openCallInspector(tool) {
  const dialog = el('dialog', 'modal diagnostics-dialog tool-inspector');
  dialog.setAttribute('aria-label', '调用详情');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  const close = iconButton('close', '关闭详情', { size: 16, tooltip: '关闭' });
  close.addEventListener('click', () => dialog.close());
  head.append(el('h2', undefined, '调用详情'), close);
  const body = el('div', 'diagnostics-body');
  const field = (label, text, content) => {
    if (!text) return;
    const title = el('div', 'tool-details-head', label);
    const copy = toolCopyButton(text);
    copy.setAttribute('aria-label', '复制' + label);
    title.append(copy);
    body.append(title, content ?? el('pre', 'tool-output', text));
  };
  const { label, target } = toolSummary(tool);
  field('操作摘要', [label, target, toolStatusLabels[contractToolStatus(tool.status)]].filter(Boolean).join(' '));
  const record = safeToolText(tool.preview);
  if (toolPresentationKind(tool.name) === 'command') {
    field('命令输出', record, el('pre', 'tool-terminal-output', record));
  } else if (toolPresentationKind(tool.name) === 'read' && record) {
    field('文件输出', record, toolReadOutput(record));
  } else field(tool.status === 'failed' ? '错误记录' : '结果记录', record);
  field('工具参数', safeToolArguments(tool));
  field('工具名称', safeToolText(tool.name));
  field('调用 ID', safeToolText(tool.callId ?? tool.id));
  if (tool.exit_code != null) field('退出码', String(tool.exit_code));
  card.append(head, body);
  dialog.append(card);
  openDialog(dialog, { removeOnClose: true });
}

const toolDetailState = new WeakMap();
function renderToolDetails(row, id) {
  const tool = deps.activeTranscriptState()?.tools.find(item => item.id === id);
  if (!tool) return;
  let detail = row.querySelector('.tool-details');
  if (detail && toolDetailState.get(detail) === tool && detail.dataset.status === row.dataset.status) return;
  const kind = toolPresentationKind(tool.name);
  const args = parseToolJson(safeToolArguments(tool));
  const patch = confirmedDiffOf(tool);
  const projected = toolSummary(tool);
  const preview = safeToolText(tool.preview);
  const data = parseToolJson(preview);
  const output = tool.status === 'running' || (data && typeof data === 'object') ? preview : '';
  if (!detail) {
    detail = el('div', 'tool-details');
    row.append(detail);
  }
  toolDetailState.set(detail, tool);
  detail.dataset.status = row.dataset.status;
  detail.dataset.kind = kind;
  detail.replaceChildren();
  let card;
  if (projected.advice) {
    card = el('div', 'tool-advice', projected.advice);
  } else if (String(tool.name ?? '').startsWith('workflow')) {
    card = workflowRunPanel(tool, args, output);
  } else if (tool.name === 'schedule_manage') {
    card = scheduleTurnCard(tool, args, output);
  } else if (kind === 'command') {
    card = el('div', 'tool-terminal');
    card.dataset.status = row.dataset.status;
    const banner = el('div', 'tool-terminal-banner');
    const run = el('span', 'tool-run-dot');
    run.dataset.status = row.dataset.status;
    const command = toolTarget(tool);
    banner.append(run);
    if (args?.cwd) banner.append(el('span', 'tool-terminal-cwd', String(args.cwd)));
    banner.append(el('span', 'tool-terminal-command', command));
    if (tool.exit_code != null) banner.append(el('span', 'tool-exit', '退出码 ' + tool.exit_code));
    if (command) banner.append(toolCopyButton(command));
    card.append(banner);
    if (output) card.append(el('pre', 'tool-terminal-output', output));
  } else if (kind === 'read') {
    card = el('div', 'tool-read-card');
    const head = el('div', 'tool-read-head');
    head.append(iconNode('eye', { size: 14 }), el('span', undefined, String(args?.path ?? projected.target)));
    const openFile = toolFileButton(tool);
    if (openFile) head.append(openFile);
    card.append(head);
    if (output) card.append(toolReadOutput(output));
  } else if (kind === 'edit') {
    card = el('div', 'tool-edit-card');
    if (patch) {
      const [added, removed] = diffCounts(patch);
      const receipt = el('div', 'tool-edit-receipt');
      receipt.append(
        el('span', 'tool-edit-title', '已确认改动'),
        el('span', 'tool-diffstat add', `+${added}`),
        el('span', 'tool-diffstat del', `−${removed}`),
      );
      const openChanges = el('button', 'button secondary small', '查看完整变更');
      openChanges.type = 'button';
      openChanges.addEventListener('click', event => {
        event.preventDefault();
        event.stopPropagation();
        openConfirmedChanges([tool.id], null);
      });
      receipt.append(openChanges);
      card.append(receipt, el('pre', 'tool-output tool-patch', safeToolPatch(patch)));
    } else {
      card.append(el('div', 'settings-note', '没有可展示的已确认差异'));
    }
    const openFile = toolFileButton(tool);
    if (openFile) card.append(openFile);
  } else if (kind === 'search') {
    card = el('div', 'tool-search-card');
    const digest = searchDigest(output);
    const head = el('div', 'tool-search-head');
    head.append(iconNode(tool.name === 'glob' || tool.name === 'find_files' ? 'search' : 'search', { size: 14 }));
    head.append(el('span', 'tool-search-title', toolLabel(tool)));
    head.append(el('span', 'tool-search-summary', digest ? `${digest.matches} 处匹配 · ${digest.files} 个文件` : projected.target));
    const openFile = toolFileButton(tool);
    if (openFile) head.append(openFile);
    card.append(head);
    if (output) card.append(el('pre', 'tool-search-output', output));
  } else if (kind === 'web') {
    card = el('div', 'tool-web-card');
    const head = el('div', 'tool-web-head');
    const title = tool.name === 'web_fetch' ? '网页获取' : '网页搜索';
    head.append(iconNode('globe', { size: 14 }), el('span', 'tool-web-title', title));
    const target = projected.target;
    if (target) head.append(el('span', 'tool-web-target', target));
    card.append(head);
    const sources = Array.isArray(data?.sources) ? data.sources : [];
    if (sources.length) {
      const list = el('div', 'tool-web-sources');
      for (const source of sources.slice(0, 8)) {
        if (!source || typeof source !== 'object') continue;
        const row = el('button', 'tool-web-source');
        row.type = 'button';
        row.append(el('span', 'tool-web-source-title', String(source.title ?? source.url ?? '来源')), el('span', 'tool-web-source-url', String(source.url ?? '')));
        if (source.snippet) row.append(el('span', 'tool-web-source-snippet', String(source.snippet)));
        if (typeof source.url === 'string' && !source.url.includes('[已脱敏]') && /^https?:/i.test(source.url)) row.addEventListener('click', () => deps.openMessageLink(source.url));
        list.append(row);
      }
      card.append(list);
    } else if (output) {
      card.append(el('pre', 'tool-web-output', output));
    }
  } else if (kind === 'goal') {
    card = el('div', 'tool-details-card');
    const title = toolLabel(tool);
    const head = el('div', 'tool-details-head');
    head.append(iconNode('compass', { size: 14 }), el('span', undefined, title));
    card.append(head);
    if (data && typeof data === 'object') {
      const objective = data.objective ?? data.goal?.objective ?? args?.objective;
      if (objective) card.append(el('div', 'tool-details-primary', String(objective)));
      const rows = [];
      const status = data.status ?? data.goal?.status;
      if (status) rows.push(['状态', String(status)]);
      const rounds = data.rounds_started ?? data.roundsStarted ?? data.goal?.rounds_started;
      const max = data.max_goal_rounds ?? data.maxGoalRounds ?? data.goal?.max_goal_rounds;
      if (rounds !== undefined || max !== undefined) rows.push(['执行轮次', `${rounds ?? '?'} / ${max ?? '?'}`]);
      const blocked = data.blocked_reason?.message ?? data.blockedReason?.message ?? data.goal?.blocked_reason?.message;
      if (blocked) rows.push(['受阻原因', String(blocked)]);
      for (const [label, value] of rows) {
        const row = el('div', 'tool-details-row');
        row.append(el('span', 'tool-details-label', label), el('span', 'tool-details-value', value));
        card.append(row);
      }
      if (!objective && !rows.length) card.append(el('pre', 'tool-output', output || '没有目标'));
    } else if (output) card.append(el('pre', 'tool-output', output));
  } else if (kind === 'subagent') {
    card = el('div', 'tool-details-card');
    const head = el('div', 'tool-details-head');
    head.append(iconNode('bot', { size: 14 }), el('span', undefined, '创建子智能体'));
    card.append(head);
    if (typeof args?.prompt === 'string') card.append(el('div', 'tool-details-primary', args.prompt));
    if (output) card.append(el('pre', 'tool-output', output));
  } else if (kind === 'job') {
    card = el('div', 'tool-advice', output || projected.target);
  } else if (kind === 'deliver') {
    card = el('div', 'tool-deliver-card');
    const head = el('div', 'tool-details-head');
    head.append(iconNode('upload', { size: 14 }), el('span', undefined, '交付文件'));
    head.append(el('span', 'tool-deliver-status', { running: '正在交付', success: '已交付', failed: '交付失败' }[tool.status] ?? '准备交付'));
    card.append(head);
    const files = (Array.isArray(args?.files) ? args.files : []).map(file => typeof file === 'string' ? file : file?.path).filter(Boolean);
    if (typeof args?.path === 'string') files.unshift(args.path);
    const listed = [...new Set(files)];
    for (const file of listed.slice(0, 4)) card.append(el('div', 'tool-deliver-file', String(file)));
    if (listed.length > 4) card.append(el('div', 'tool-deliver-more', `其余 ${listed.length - 4} 个文件`));
    if (output) card.append(el('pre', 'tool-output', output));
  } else if (kind === 'todo' && (Array.isArray(args?.plan) || Array.isArray(args?.todos) || Array.isArray(args?.items) || Array.isArray(args?.steps))) {
    card = el('div', 'tool-todo-card');
    const items = [args.plan, args.todos, args.items, args.steps].find(Array.isArray);
    for (const item of items) {
      const text = typeof item === 'string' ? item : item?.step ?? item?.content ?? item?.text ?? item?.description ?? '';
      const state = typeof item === 'object' ? item?.status ?? '' : '';
      const line = el('div', 'tool-todo-line');
      line.dataset.status = state;
      line.append(el('span', 'tool-todo-mark', { completed: '✓', done: '✓', in_progress: '●', running: '●' }[state] ?? '○'), el('span', undefined, String(text)));
      card.append(line);
    }
  } else {
    card = el('div', 'tool-advice');
    if (data && typeof data === 'object' && !Array.isArray(data)) {
      for (const [key, value] of Object.entries(data)) {
        const line = el('div', 'tool-details-row');
        line.append(el('span', 'tool-details-label', key),
          el('span', 'tool-details-value', typeof value === 'string' ? value : JSON.stringify(value)));
        card.append(line);
      }
    } else if (output) card.append(el('pre', 'tool-output', output));
    else if (tool.name === 'capability' && typeof args?.id === 'string') card.textContent = '能力包 · ' + args.id;
  }
  if (card.childNodes.length) detail.append(card);
  const actions = el('div', 'tool-inspect-actions');
  const inspect = el('button', 'tool-inspect', preview ? '查看输出与详情' : '查看调用详情');
  inspect.type = 'button';
  inspect.setAttribute('aria-haspopup', 'dialog');
  inspect.addEventListener('click', () => openCallInspector(tool));
  actions.append(inspect);
  detail.append(actions);
  if (canViewFullOutput(tool) && outputMayBeTruncated(tool)) {
    // The card's own text is the runtime's bounded preview. Only a preview
    // that proves it is partial earns the full-output entry; the actual
    // availability is answered by the Runtime, never assumed here.
    const bar = el('div', 'tool-output-action');
    const full = el('button', 'button secondary small', '查看完整结果');
    full.type = 'button';
    full.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      deps.openToolOutput(tool);
    });
    bar.append(full, el('span', 'tool-output-hint', '从 Runtime 的调用记录读取'));
    detail.append(bar);
  }
  if (Array.isArray(tool.images) && tool.images.length > 0) {
    detail.append(el('div', 'settings-note', '工具返回的图片（点击查看大图）'));
    detail.append(storedImageStrip(tool.images, 'tool-images'));
  }
  if (tool.imagesError) {
    // The model still received the image; this says the client could not
    // archive it, which is a different fact from a call that had no image.
    detail.append(el('div', 'tool-images-error', `图片无法在界面中显示：${safeToolText(tool.imagesError)}`));
  }
}

function toolReadOutput(output) {
  const pre = el('pre', 'tool-read-pre');
  const lines = output.split('\n');
  const numbered = lines.every(line => /^\s*\d+[│|\t→]/.test(line));
  let digits = 2;
  for (const [index, line] of lines.entries()) {
    const match = numbered && /^\s*(\d+)[│|\t→](.*)$/.exec(line);
    const number = match ? match[1] : String(index + 1);
    digits = Math.max(digits, number.length);
    const node = el('span', 'tool-read-line');
    node.append(el('span', 'tool-read-number', number), el('span', 'tool-read-text', match ? match[2] : line));
    pre.append(node);
  }
  pre.style.setProperty('--read-number-digits', String(digits));
  return pre;
}

function parseToolJson(output) {
  try { return JSON.parse(String(output ?? '')); } catch { return null; }
}

function searchDigest(output) {
  const lines = String(output ?? '').split('\n').filter(line => line.trim() !== '');
  const files = new Set();
  let matches = 0;
  for (const line of lines) {
    const located = /^([^:\n]+):(\d+)(?::|\s)/.exec(line);
    if (located) { files.add(located[1]); matches += 1; continue; }
    if (/^[^:\n]+\.[A-Za-z0-9]+$/.test(line.trim())) files.add(line.trim());
  }
  if (!matches && !files.size) return null;
  return { matches: matches || lines.length, files: files.size };
}

const workflowStatusLabels = {
  running: '运行中', completed: '已完成', failed: '失败', cancelled: '已取消', interrupted: '已中断',
};

function workflowRunPanel(tool, args, output) {
  const data = parseToolJson(output) ?? (typeof args === 'object' ? args : null);
  const run = data && Array.isArray(data.phases) && data.phases.every(phase => phase && (phase.members == null || (Array.isArray(phase.members) && phase.members.every(Boolean)))) ? data : null;
  const root = el('section', 'workflow-run-panel');
  root.dataset.status = run?.status ?? tool.status;
  const header = el('div', 'workflow-run-header');
  const chevron = el('button', 'workflow-run-toggle');
  chevron.type = 'button';
  chevron.setAttribute('aria-expanded', 'true');
  chevron.setAttribute('aria-label', '折叠工作流');
  chevron.append(iconNode('chevronUp', { size: 12 }));
  const members = run ? run.phases.reduce((sum, phase) => sum + (phase.members?.length ?? 0), 0) : 0;
  header.append(
    chevron,
    el('span', 'workflow-run-title', run?.name ?? String(toolLabel(tool) ?? '工作流')),
    el('span', 'workflow-run-separator'),
    el('span', 'workflow-run-summary', run ? `${members} 个成员` : '运行时未返回工作流结构'),
  );
  const status = el('span', 'workflow-run-status');
  status.dataset.status = root.dataset.status;
  status.append(el('span', 'workflow-state-dot'), el('span', undefined, workflowStatusLabels[run?.status] ?? toolStatusLabels[contractToolStatus(tool.status)]));
  header.append(status);
  const body = el('div', 'workflow-run-phases');
  if (!run) body.append(el('pre', 'workflow-run-fallback', String(output ?? '（无输出）')));
  else if (!run.phases.length) body.append(el('span', 'workflow-run-empty', '没有启动成员'));
  else {
    for (const phase of run.phases) {
      const section = el('div', 'workflow-phase');
      const head = el('div', 'workflow-phase-header');
      head.append(
        iconNode('chevronDown', { size: 12 }),
        el('span', 'workflow-phase-title', phase.phase ?? '未分阶段'),
        el('span', 'workflow-run-separator'),
        el('span', 'workflow-phase-count', `${phase.members?.length ?? 0} 个成员`),
      );
      section.append(head);
      const list = el('div', 'workflow-members');
      for (const member of phase.members ?? []) {
        const row = el('div', 'workflow-member');
        const dot = el('span', 'workflow-state-dot');
        dot.dataset.status = member.status;
        row.append(dot, el('span', 'workflow-member-label', member.label || '空成员名'), el('span', 'workflow-member-status', workflowStatusLabels[member.status] ?? '未知'));
        list.append(row);
      }
      section.append(list);
      body.append(section);
    }
  }
  root.append(header, body);
  chevron.addEventListener('click', () => {
    const open = body.hidden;
    body.hidden = !open;
    chevron.setAttribute('aria-expanded', String(open));
    chevron.setAttribute('aria-label', open ? '折叠工作流' : '展开工作流');
    chevron.replaceChildren(iconNode(open ? 'chevronUp' : 'chevronDown', { size: 12 }));
  });
  return root;
}

function scheduleTurnCard(tool, args, output) {
  const data = parseToolJson(output) ?? (typeof args === 'object' ? args : null);
  const card = el('div', 'schedule-turn-card');
  card.dataset.tool = 'schedule_manage';
  const leading = el('span', 'schedule-turn-leading');
  leading.append(iconNode('clock', { size: 18 }));
  const body = el('span', 'schedule-turn-body');
  const title = typeof data?.name === 'string' && data.name ? data.name
    : typeof data?.title === 'string' && data.title ? data.title : '定时任务';
  body.append(el('span', 'schedule-turn-title', title));
  const trigger = data?.trigger;
  const legacy = data?.rule ?? data?.frequency ?? data?.cron;
  const frequency = trigger && typeof trigger === 'object' ? triggerLabel(trigger)
    : typeof legacy === 'string' ? legacy
      : legacy && typeof legacy === 'object' ? Object.entries(legacy).map(([key, value]) => `${key} ${value}`).join(' · ') : '';
  if (frequency) body.append(el('span', 'schedule-turn-frequency', frequency));
  const open = el('button', 'button secondary small', '打开自动化任务');
  open.type = 'button';
  open.title = '定义、运行记录与无人值守授权都在自动化任务页';
  open.addEventListener('click', () => deps.openPage('automation'));
  card.append(leading, body, open);
  return card;
}

function syncChildren(host, children) {
  const keep = new Set(children);
  for (const child of [...host.children]) if (!keep.has(child)) child.remove();
  for (const [i, child] of children.entries()) {
    if (host.children[i] !== child) host.insertBefore(child, host.children[i] ?? null);
  }
}

function executionFilesNode(view) {
  const host = el('div', 'execution-files');
  host.append(el('div', 'execution-files-head', '已确认改动'));
  if (!view.files?.length) {
    host.append(el('div', 'execution-files-empty', '运行时没有提供该操作的 Diff。'));
    return host;
  }
  for (const file of view.files) {
    const row = el('button', 'execution-file-row');
    row.type = 'button';
    row.title = `${file.path} · +${file.added} −${file.removed}`;
    const glyph = el('span', 'execution-file-icon');
    glyph.append(fileIcon(file.path));
    row.append(
      glyph,
      el('span', 'execution-file-path', file.path),
      el('span', 'execution-file-stat add', `+${file.added}`),
      el('span', 'execution-file-stat del', `−${file.removed}`),
    );
    row.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      openConfirmedChanges(view.toolIds, file.path);
    });
    host.append(row);
  }
  return host;
}

function fillExecutionBody(node, view, existing) {
  const body = node.querySelector('.execution-body');
  const children = [];
  if (view.variant === 'edit') {
    const signature = JSON.stringify(view.files?.map(file => [file.path, file.added, file.removed]) ?? []);
    let files = node.querySelector('.execution-files');
    if (!files || files.dataset.signature !== signature) {
      const fresh = executionFilesNode(view);
      fresh.dataset.signature = signature;
      if (files) files.replaceWith(fresh);
      files = fresh;
    }
    children.push(files);
  }
  const tools = new Map(deps.activeTranscriptState()?.tools.map(tool => [tool.id, tool]));
  for (const id of view.tools) {
    const tool = tools.get(id);
    if (tool) children.push(toolNode(existing, tool));
  }
  syncChildren(body, children);
}

/** One execution group: a sibling of narration, collapsed by default even while
 * it runs. Opening it reveals the real tool rows; an edit's summary opens the
 * Workbench instead, because the full Diff is not conversation text. */
function executionNode(existing, item) {
  const view = item.execution;
  const key = `exec:${view.id}:${view.variant}`;
  let node = existing.get(key);
  if (!node) {
    node = el('details', `execution-group execution-${view.variant}`);
    node.dataset.key = key;
    node.dataset.groupId = view.id;
    node.dataset.variant = view.variant;
    // Seed new disclosures. Reused nodes retain their native state while
    // the browser's asynchronous toggle updates openExecution.
    node.open = deps.openExecution.has(view.id) || view.tools.some(id => {
      const row = existing.get(`tool:${id}`);
      return row?.open || row?.contains(document.activeElement);
    });
    const summary = el('summary', 'execution-summary');
    summary.append(
      el('span', 'execution-glyph'),
      el('span', 'execution-label'),
      el('span', 'execution-action'),
      el('span', 'execution-status'),
      el('span', 'execution-duration'),
      el('span', 'execution-hint'),
    );
    node.append(summary, el('div', 'execution-body'));
    if (view.variant !== 'edit') {
      // Disclosure affordance: the row's leading mark names the activity, so
      // the fold arrow trails the summary instead of competing with it.
      const chevron = el('span', 'execution-chevron-wrap');
      chevron.append(iconNode('chevronDown', { size: 12, className: 'execution-chevron' }));
      summary.append(chevron);
    } else {
      const toggle = el('button', 'execution-toggle');
      toggle.type = 'button';
      const syncToggle = () => {
        toggle.dataset.tooltip = node.open ? '收起修改详情' : '展开修改详情';
        toggle.setAttribute('aria-label', toggle.dataset.tooltip);
        toggle.setAttribute('aria-expanded', String(node.open));
      };
      syncToggle();
      toggle.append(iconNode('chevronDown', { size: 12, className: 'execution-chevron' }));
      summary.querySelector('.execution-hint').before(toggle);
    }
  }
  deps.executionState.set(node, view);
  node.dataset.status = view.waiting ? 'waiting' : view.status;
  node.dataset.tone = view.waiting ? 'warning' : view.running ? 'active' : view.failed ? 'error' : view.cancelled || view.unknown ? 'warning' : '';
  const summary = node.querySelector('.execution-summary');
  summary.setAttribute('aria-expanded', String(node.open));
  const status = executionStatusParts(view).map(part => part.label).join('，');
  summary.setAttribute('aria-label', [view.label, view.liveAction, status || '已成功'].filter(Boolean).join('，'));
  summary.querySelector('.execution-glyph').replaceChildren(toolStatusIcon(node.dataset.status));
  // Paint a trailing "+N / -M" diffstat in the add/delete tones.
  const labelNode = summary.querySelector('.execution-label');
  // The text stays exactly view.label; only the numbers are wrapped for tone.
  const stat = /^(.*?)(\s*·\s*)(\+\d+)(\s*\/\s*)(-\d+)$/.exec(String(view.label ?? ''));
  if (stat) labelNode.replaceChildren(stat[1], el('span', 'execution-stat-sep', stat[2]), el('span', 'execution-stat add', stat[3]), el('span', 'execution-stat-sep', stat[4]), el('span', 'execution-stat del', stat[5]));
  else labelNode.textContent = view.label;
  summary.querySelector('.execution-action').textContent = view.liveAction;
  // Surface structured failure/waiting/stop counts visibly on collapsed
  // groups without asserting the overall user task failed or recovered.
  const statusHost = summary.querySelector('.execution-status');
  statusHost.replaceChildren();
  const unit = view.commandGroup ? '条' : '项';
  if (view.waiting) {
    statusHost.append(el('span', 'execution-waiting', '等待审批'));
  }
  if (view.failed > 0) {
    statusHost.append(el('span', 'execution-failure', `${view.failed} ${unit}失败`));
  }
  if (view.cancelled > 0) {
    statusHost.append(el('span', 'execution-cancelled', `${view.cancelled} ${unit}已取消`));
  }
  if (!view.running && !view.waiting && view.failed === 0 && view.cancelled === 0 && view.unknown > 0) {
    statusHost.append(el('span', 'execution-unknown', '结果未知'));
  }
  setToolDuration(summary.querySelector('.execution-duration'), view.liveCallId);
  summary.querySelector('.execution-hint').textContent = view.variant === 'edit' ? '查看变更' : '';
  // Collapsed means nothing inside is painted: the real tool rows still exist
  // in the model's ledger and are built the moment the reader opens the group.
  if (node.open) fillExecutionBody(node, view, existing);
  else node.querySelector('.execution-body').replaceChildren();
  return node;
}

function turnReceiptNode(existing, item) {
  const terminal = item.terminal;
  const key = `receipt:${item.seq}`;
  let row = existing.get(key);
  if (!row) {
    row = el('div', 'turn-receipt');
    row.dataset.key = key;
    row.append(
      el('span', 'turn-receipt-mark'),
      el('span', 'turn-receipt-label'),
      el('div', 'turn-receipt-detail'),
    );
  }
  row.dataset.status = terminal.status;
  row.dataset.tone = terminal.tone;
  row.hidden = terminal.hidden || (['answered', 'completed'].includes(terminal.status) && !terminal.detail);
  row.querySelector('.turn-receipt-mark').textContent = terminal.glyph;
  row.querySelector('.turn-receipt-label').textContent = terminal.label;
  const detail = row.querySelector('.turn-receipt-detail');
  detail.textContent = terminal.detail ?? '';
  detail.hidden = !terminal.detail;
  return row;
}

function openConfirmedChanges(toolIds, selected = null) {
  deps.openRightbarTab('changes', { source: 'confirmed', toolIds, selected, title: '本次修改' });
}


const PLAN_MARKS = { completed: 'check', interrupted: 'alert', failed: 'alert', blocked: 'alert' };

function installConversationPlan() {
  const card = deps.$('conversation-plan');
  card.querySelector('.conversation-plan-arrow').append(iconNode('arrowRight', { size: 14 }));
  card.addEventListener('click', event => {
    const tab = deps.openRightbarTab('plan');
    if (event.detail === 0 && tab) {
      deps.$('right-panes').querySelector(`[data-tab-id="${CSS.escape(tab.id)}"]`)?.focus({ preventScroll: true });
    }
  });
}

function visiblePlanDetail() {
  if (deps.rightbarSessionKey !== deps.current?.session.id) return false;
  return (deps.rightbarOpen && deps.rightbarPanes.some(pane => deps.rightbarTabs[pane.activeId]?.kind === 'plan'))
    || deps.rightbarFloats.some(float => deps.rightbarTabs[float.tabId]?.kind === 'plan');
}

function displayedConversationPlan() {
  return deps.openingTask || deps.agentDrilldown || deps.activeView !== 'chat' || !deps.$('entry-page').hidden || visiblePlanDetail()
    ? null : conversationPlan(deps.current);
}

function renderConversationPlan(plan = displayedConversationPlan()) {
  const card = deps.$('conversation-plan');
  card.hidden = !plan;
  if (!plan) return;
  const { phase, done, total, current: step } = plan;
  if (card.dataset.state !== phase) {
    card.dataset.state = phase;
    card.querySelector('.conversation-plan-mark').replaceChildren(iconNode(PLAN_MARKS[phase] ?? 'list', { size: 15 }));
  }
  const label = phase === 'abandoned' ? '无待执行步骤' : deps.LABELS[phase];
  const state = card.querySelector('.conversation-plan-state');
  state.hidden = !label || phase === 'completed' || phase === 'running';
  if (state.textContent !== label) state.textContent = label ?? '';
  const count = card.querySelector('.conversation-plan-count');
  const countText = total ? `${done}/${total}` : '';
  count.hidden = !total;
  if (count.textContent !== countText) count.textContent = countText;
  const progress = /** @type {HTMLProgressElement} */ (card.querySelector('.conversation-plan-progress'));
  progress.hidden = phase !== 'running';
  if (!progress.hidden) {
    progress.max = total;
    progress.value = done;
  }
  const currentStep = card.querySelector('.conversation-plan-current');
  currentStep.hidden = !step;
  const detail = step ? `正在执行：${step}` : '';
  if (currentStep.textContent !== detail) currentStep.textContent = detail;
  const name = ['查看执行计划', label, countText, detail].filter(Boolean).join('，');
  card.setAttribute('aria-label', name);
  card.title = name;
}

function presentedFiles() {
  const out = [];
  const seen = new Set();
  for (const tool of deps.current?.tools ?? []) {
    if (toolPresentationKind(tool.name) !== 'deliver') continue;
    const args = toolArgs(tool) ?? {};
    const files = Array.isArray(args.files) ? [...args.files] : [];
    if (typeof args.path === 'string') files.unshift(args.path);
    for (const file of files) {
      const path = typeof file === 'string' ? file : file?.path;
      if (typeof path !== 'string' || !path || seen.has(path)) continue;
      seen.add(path);
      out.push({ path, status: tool.status });
    }
  }
  return out;
}

function presentedFilesCard() {
  const files = presentedFiles();
  if (!files.length) return null;
  const wrap = el('div', 'presented-files-card');
  wrap.dataset.key = 'presented-files';
  for (const file of files.slice(0, 4)) {
    const row = el('button', 'presented-file');
    row.type = 'button';
    const icon = el('span', 'presented-file-icon');
    icon.append(iconNode('fileText', { size: 18 }));
    const body = el('span', 'presented-file-body');
    body.append(
      el('span', 'presented-file-name', file.path.split(/[\\/]/).filter(Boolean).at(-1) ?? file.path),
      el('span', 'presented-file-status', { running: '正在交付', success: '在侧边栏预览', failed: '交付失败' }[file.status] ?? '已请求打开'),
    );
    row.append(icon, body);
    row.addEventListener('click', () => deps.openPreviewForPath(file.path));
    wrap.append(row);
  }
  if (files.length > 4) wrap.append(el('div', 'presented-file-more', `其余 ${files.length - 4} 个文件`));
  return wrap;
}

function turnDeliveryPanel() {
  if (!deps.current) return null;
  const delivery = turnDelivery(deps.current);
  const report = deps.current?.session?.completion_report ?? deps.current?.completionReport ?? null;
  if (!delivery.terminal && !delivery.changed.length && !delivery.commands.length && !report) return null;
  const panel = el('div', 'turn-delivery');
  const head = el('div', 'turn-delivery-head');
  head.append(el('span', 'turn-delivery-title', '本轮执行'));
  if (delivery.terminal) {
    const marker = receiptMarker(delivery.terminal.status);
    const badge = el('span', 'turn-delivery-status');
    badge.dataset.tone = marker.tone;
    badge.textContent = `${marker.glyph} ${marker.label}`;
    head.append(badge);
  } else {
    head.append(el('span', 'turn-delivery-status', '尚未结束'));
  }
  panel.append(head);
  if (delivery.terminal?.detail) panel.append(el('div', 'turn-delivery-detail', delivery.terminal.detail));
  if (delivery.requirements.length) {
    const section = el('div', 'turn-delivery-section');
    section.append(el('div', 'turn-delivery-label', 'Runtime 报告未验证的要求'));
    const list = el('ul', 'turn-delivery-list');
    for (const item of delivery.requirements.slice(0, 8)) list.append(el('li', undefined, String(item)));
    section.append(list);
    panel.append(section);
  }
  if (delivery.changed.length) {
    const section = el('div', 'turn-delivery-section');
    section.append(el('div', 'turn-delivery-label', `本轮确认修改 ${delivery.changed.length} 个文件`));
    for (const file of delivery.changed.slice(0, 8)) {
      const row = el('button', 'turn-delivery-file');
      row.type = 'button';
      row.append(
        el('span', 'turn-delivery-path', file.path),
        el('span', 'tool-diffstat add', `+${file.added}`),
        el('span', 'tool-diffstat del', `−${file.removed}`),
      );
      row.addEventListener('click', () => {
        // Select the file in the confirmed-changes view when the workspace
        // diff no longer has it (the turn's applied_diff is the evidence), or
        // in the live workspace diff when that same path is still there.
        const live = (deps.current?.diff?.files ?? []).some(item => item.path === file.path);
        const changes = deps.openRightbarTab('changes', live ? {} : { source: 'confirmed', toolIds: delivery.confirmedToolIds, title: '本次修改' });
        if (!changes) return;
        changes.selected = file.path;
        deps.persistRightbar();
        deps.renderRightbar();
      });
      section.append(row);
    }
    section.append(el('div', 'turn-delivery-note', '来自工具确认的 applied_diff，是修改发生时的证据。'));
    panel.append(section);
  }
  if (delivery.commands.length) {
    const section = el('div', 'turn-delivery-section');
    section.append(el('div', 'turn-delivery-label', `本轮命令 ${delivery.commands.length} 条`));
    for (const command of delivery.commands.slice(0, 10)) {
      const row = el('button', 'turn-delivery-command');
      row.type = 'button';
      row.title = '查看这次调用记录的完整结果';
      row.addEventListener('click', () => {
        const tool = deps.current?.tools.find(item => item.id === command.id);
        if (tool) deps.openToolOutput(tool);
      });
      const exit = command.exit_code !== null ? `退出码 ${command.exit_code}`
        : command.status === 'running' ? '执行中'
          : command.status === 'cancelled' ? '已停止'
            : command.status === 'unknown' ? '结果未知' : '';
      row.append(el('span', 'turn-delivery-cmd', command.label), el('span', 'turn-delivery-exit', exit));
      section.append(row);
    }
    section.append(el('div', 'turn-delivery-note', '退出码来自真实执行；单条命令通过不代表项目验收通过。'));
    panel.append(section);
  }
  if (report) {
    // A legacy SessionCompleted report, when some runtime did produce one.
    // The live delivery facts above are the authority; this line never poses
    // as a second, conflicting verdict.
    panel.append(el('div', 'turn-delivery-note', `Runtime 完成报告（旧版事件）：${report.files_changed ?? 0} 个文件变更 · +${report.added ?? 0} −${report.removed ?? 0}`));
  }
  return panel;
}

const transcriptWindowStore = new TranscriptWindowStore({
  fullRenderMaxBlocks: 120,
  fullRenderMaxRows: 600,
  overscan: 480,
  followThreshold: 120,
});
// The bounded transcript store already separates sessions, sources and children.
const processDisclosures = new WeakMap();
let transcriptWindow = null;
let transcriptPlan = null;
let transcriptPlanVersion = 0;
let transcriptProgrammaticScrollTop = null;
let transcriptFollowSmooth = false;
let transcriptWindowFrame = 0;
let transcriptResizeDirty = false;
let transcriptMountedBlocks = new Set();
let transcriptFindCache = null;
let transcriptResizeObserver = null;
let transcriptGapEstimate = null;

function currentTranscriptOwner() {
  if (!deps.current?.session?.id) return '';
  const drilldown = !!(deps.agentDrilldown && deps.agentDrilldown.parentSessionId === deps.current.session.id);
  return transcriptOwnerKey(deps.currentSource ?? '', deps.current.session.id, drilldown ? `child:${deps.agentDrilldown.childId}` : '');
}

function resetTranscriptSurface() {
  transcriptPlan = null;
  transcriptFindCache = null;
  if (transcriptResizeObserver) {
    for (const node of transcriptMountedBlocks) transcriptResizeObserver.unobserve(node);
  }
  transcriptMountedBlocks = new Set();
  if (transcriptWindowFrame) {
    cancelAnimationFrame(transcriptWindowFrame);
    transcriptWindowFrame = 0;
  }
  transcriptProgrammaticScrollTop = null;
  transcriptFollowSmooth = false;
}

function installTranscriptResizeObserver() {
  if (transcriptResizeObserver || typeof ResizeObserver !== 'function') return;
  transcriptResizeObserver = new ResizeObserver(() => {
    if (!transcriptWindow || !transcriptPlan) return;
    transcriptResizeDirty = true;
    scheduleTranscriptWindowPaint();
  });
}

function transcriptBlockKeyForItem(item, index) {
  if (item.kind === 'user') return `turn:${item.message?.id ?? item.seq ?? index}`;
  if (item.kind === 'execution') return `exec:${item.execution?.id}:${item.execution?.variant}`;
  if (item.kind === 'tool') return `tool:${item.tool?.id}`;
  if (item.kind === 'turn_receipt') return `receipt:${item.seq}`;
  if (item.kind === 'turn_error') return `error:${item.error?.id ?? item.seq}`;
  if (item.kind === 'compaction') return `compaction:${item.message?.id ?? item.seq}`;
  if (item.kind === 'reopen_hint') return 'reopen-hint';
  if (item.kind === 'clarification_answer') return `clarification:${item.toolId}`;
  if (item.kind === 'review') return `review:${item.review?.id ?? item.seq}`;
  if (item.message?.id != null) return `message:${item.message.id}`;
  return `item:${item.seq ?? index}`;
}

function estimateTranscriptBlock(block) {
  let px = 0;
  for (const part of block.parts) {
    if (part.kind === 'user') {
      px += 56 + Math.min(600, Math.ceil(String(part.item.message?.text ?? '').length / 70) * 22);
    } else if (part.kind === 'assistant') {
      px += 72 + Math.min(1400, Math.ceil(String(part.item.text ?? '').length / 70) * 22);
    } else if (part.kind === 'peer') {
      px += 56 + Math.min(600, Math.ceil(String(part.text ?? '').length / 70) * 22);
    } else if (part.kind === 'clarification_answer') {
      px += 64;
    } else if (part.kind === 'execution' || part.kind === 'tool') {
      px += 44;
    } else if (part.kind === 'turn_receipt') {
      px += part.item.terminal?.hidden ? 0 : 30;
    } else if (part.kind === 'turn_error') {
      px += part.item.error?.actions?.length ? 96 : 64;
    } else if (part.kind === 'compaction') {
      px += part.item?.summary ? 58 : 30;
    } else if (part.kind === 'reopen_hint') {
      px += 44;
    } else if (part.kind === 'notice' || part.kind === 'summary' || part.kind === 'child_readonly' || part.kind === 'max_tokens') {
      px += 44;
    } else if (part.kind === 'review') {
      px += 120;
    } else if (part.kind === 'user_shell') {
      px += 72;
    } else if (part.kind === 'presented_files') {
      px += 96;
    } else if (part.kind === 'live_thought' || part.kind === 'running_row') {
      px += 32;
    } else if (part.kind === 'handoffs') {
      px += 48;
    } else if (part.kind === 'bot_tasks' || part.kind === 'welcome') {
      px += 80;
    } else {
      px += 40;
    }
  }
  return Math.max(24, px);
}

function buildTranscriptPlan(state, drilldown, items, trailing, processes = new Map(), expanded = new Set()) {
  const binding = drilldown ? null : deps.botNav.active();
  const peers = binding ? deps.botNav.messages().filter(message => message.member !== binding.member) : [];
  let peerCursor = 0;
  let peerSerial = 0;
  const blocks = [];
  const blockByKey = new Map();
  const entries = [];
  const entryByKey = new Map();
  const messageBlock = new Map();
  const turnEntries = [];
  const turnEntryByKey = new Map();
  const processKeys = new Set();
  const processFinals = new Set();
  const hiddenProcesses = new Map();
  let currentBlock = null;
  let hasLiveTool = false;
  let hasInlineToolStatus = false;
  let showsCommandProgress = false;

  const createBlock = key => {
    const block = { key, turnKey: key, parts: [], rows: 0, chars: 0, estimate: 48 };
    blocks.push(block);
    blockByKey.set(key, block);
    currentBlock = block;
    return block;
  };

  const addEntry = (block, key, text, format = 'plain', breaks = false, filePaths = null) => {
    if (typeof key !== 'string' || !key) return;
    const value = typeof text === 'string' ? text : '';
    const entry = {
      key, blockKey: block.key, text: value, format, breaks,
      filePaths: Array.isArray(filePaths) ? [...filePaths] : null,
    };
    entries.push(entry);
    entryByKey.set(key, entry);
    block.chars += value.length;
  };

  const addPart = (block, part) => {
    block.parts.push(part);
    if (['user', 'clarification_answer', 'assistant', 'notice', 'summary', 'peer', 'review'].includes(part.kind)) block.rows += 1;
    return part;
  };

  const rememberMessage = (block, message) => {
    if (message?.id != null) messageBlock.set(String(message.id), block.key);
  };

  const appendPeer = (block, message) => {
    const label = deps.botNav.memberName(message.member);
    const key = `peer:${message.id ?? peerSerial}`;
    peerSerial += 1;
    const text = (message.from_user ? '@' + label + '  ' : '') + String(message.text ?? '');
    addPart(block, { kind: 'peer', key, message, label, fromUser: message.from_user === true, text });
    addEntry(block, key, text);
  };

  const appendPeers = until => {
    while (peerCursor < peers.length && Date.parse(peers[peerCursor].created_at) <= until) {
      const message = peers[peerCursor];
      peerCursor += 1;
      const block = currentBlock ?? createBlock(`peers:${message.id ?? peerSerial}`);
      appendPeer(block, message);
    }
  };

  for (let index = 0; index < items.length; index += 1) {
    const item = items[index];
    if (item.kind === 'thought') continue;
    if (binding && item.message) appendPeers(Date.parse(messageTime(item.message)) || Infinity);
    if (item.kind === 'user') {
      const block = createBlock(`turn:${item.message?.id ?? item.seq ?? index}`);
      const turnEntry = {
        id: String(item.message.id ?? ''),
        question: String(item.message.text ?? ''),
        finalText: '',
        narrationText: '',
        blockKey: block.key,
      };
      turnEntries.push(turnEntry);
      turnEntryByKey.set(block.key, turnEntry);
      addPart(block, { kind: 'user', item });
      const userText = String(item.message.text ?? '');
      const userSpan = composerCommandSpan(userText, deps.commandCatalog());
      const userInBot = !userSpan && userText.startsWith('[') && deps.botNav.isBotSession(deps.current.session.id);
      const userNotice = userSpan ? null : botNotice(userText, userInBot);
      if (userSpan) {
        addEntry(block, `message:${item.message.id}`, userText);
      } else if (userNotice) {
        addEntry(block, `message:${item.message.id}`, '');
      } else {
        const displayText = deps.sideMode ? displaySideMessage(userText) : userText;
        const displayed = userInBot ? botMessageText(userText, deps.botLocale()) : displayText;
        addEntry(block, `message:${item.message.id}`, String(displayed ?? ''), 'markdown', true);
      }
      rememberMessage(block, item.message);
      continue;
    }
    let block = currentBlock;
    if (!block) {
      block = createBlock(`lead:${transcriptBlockKeyForItem(item, index)}`);
    } else if (block.rows >= 24 || block.parts.length >= 48) {
      // A single turn with very many rows (for example one long imported
      // history) still has to stay inside the DOM budget; continuation chunks
      // keep the turn's first chunk addressable for the rail.
      const base = block.turnKey || block.key;
      block = createBlock(`${base}:c:${transcriptBlockKeyForItem(item, index)}`);
      block.turnKey = base;
    }
    const process = processes.get(item);
    const folded = process && !expanded.has(process.key);
    if (process && !processKeys.has(process.key)) {
      processKeys.add(process.key);
      if (process.finalId != null) processFinals.add(process.finalId);
      addPart(block, { kind: 'process', process, expanded: !folded });
    }
    if (item.kind === 'narration' || item.kind === 'final') {
      if (turnEntries.length) {
        const turn = turnEntries.at(-1);
        if (item.kind === 'final') turn.finalText = String(item.text ?? '');
        else turn.narrationText = String(item.text ?? '');
      }
      // Keep the search index intact even when the process has no mounted rows.
      if (folded) hiddenProcesses.set(`message:${item.message.id}`, process.key);
      else addPart(block, { kind: 'assistant', item, processTime: processFinals.has(item.message.id) });
      addEntry(block, `message:${item.message.id}`, String(item.text ?? ''), 'markdown', false, item.filePaths);
      rememberMessage(block, item.message);
    } else if (item.kind === 'clarification_answer') {
      addPart(block, { kind: 'clarification_answer', item });
      addEntry(block, `clarification:${item.toolId}`, `${item.question ?? ''}${item.answer ?? ''}`);
    } else if (item.kind === 'notice' || item.kind === 'summary') {
      addPart(block, { kind: item.kind, item });
      const label = item.kind === 'summary' ? '上下文摘要' : item.label;
      addEntry(block, `message:${item.message.id}`, `${label ?? ''}${item.text ?? ''}`);
      rememberMessage(block, item.message);
    } else if (item.kind === 'review') {
      addPart(block, { kind: 'review', item });
      if (item.review?.id != null) messageBlock.set(String(item.review.id), block.key);
    } else if (item.kind === 'execution' && !folded) {
      const view = item.execution;
      hasLiveTool ||= view.running;
      hasInlineToolStatus ||= view.running || view.waiting;
      showsCommandProgress ||= !!view.liveToolId && view.liveToolId === state.commandProgressCallId;
      if (view.variant === 'tool') {
        const tool = state.tools?.find(candidate => candidate.id === view.tools[0]);
        if (tool) addPart(block, { kind: 'tool', item, tool });
      } else {
        addPart(block, { kind: 'execution', item });
      }
    } else if (item.kind === 'turn_receipt') {
      if (!drilldown) addPart(block, { kind: 'turn_receipt', item });
    } else if (item.kind === 'turn_error') {
      addPart(block, { kind: 'turn_error', item });
    } else if (item.kind === 'compaction') {
      addPart(block, { kind: 'compaction', item });
      addEntry(block, `compaction:${item.message?.id ?? item.seq}`, [item.label ?? '', compactionBody(item)].filter(Boolean).join(' '));
    } else if (item.kind === 'reopen_hint') {
      addPart(block, { kind: 'reopen_hint', item });
      addEntry(block, 'reopen-hint', item.text ?? '');
    }
  }
  appendPeers(Infinity);

  let tail = blocks.at(-1) ?? null;
  const ensureTail = () => {
    if (!tail) tail = createBlock('tail');
    return tail;
  };
  const hasAnyParts = blocks.some(block => block.parts.length > 0);
  if (!hasAnyParts && !items.length && deps.botNav.owner() && !drilldown) addPart(ensureTail(), { kind: 'welcome' });
  if (binding) addPart(ensureTail(), { kind: 'handoffs' });
  if ((binding || deps.botNav.owner()) && !drilldown) addPart(ensureTail(), { kind: 'bot_tasks' });
  if (drilldown && deps.agentDrilldown.historyReadOnly) {
    addPart(ensureTail(), {
      kind: 'child_readonly',
      text: deps.agentDrilldown.historyReason || '该子 Agent 没有独立会话历史或输入接口；此视图只读。',
    });
  }
  if (!drilldown && state.lastTerminal === 'truncated') addPart(ensureTail(), { kind: 'max_tokens' });
  if (!drilldown) {
    for (const shell of state.session.user_shells ?? []) addPart(ensureTail(), { kind: 'user_shell', shell });
  }
  if (!drilldown && presentedFiles().length > 0) addPart(ensureTail(), { kind: 'presented_files' });

  const goal = drilldown ? null : deps.currentGoalStatus();
  const active = !drilldown && state.status === 'running' && !deps.stateSyncing;
  const running = active && !goal;
  const activity = showsCommandProgress && state.activityElapsedMs != null ? '' : String(state.activity ?? '').trim();
  const showThoughtElapsed = running && trailing.length > 0 && !hasInlineToolStatus && !activity && !deps.modelRetry;
  const showRunningRow = running && (activity || deps.modelRetry || (!hasInlineToolStatus && !showThoughtElapsed));
  for (const item of trailing) addPart(ensureTail(), { kind: 'live_thought', item, showElapsed: showThoughtElapsed });
  if (showRunningRow) addPart(ensureTail(), { kind: 'running_row', activity });

  for (const block of blocks) block.estimate = estimateTranscriptBlock(block);
  return {
    blocks, blockByKey, entries, entryByKey, messageBlock, turnEntries, turnEntryByKey, binding, drilldown,
    running, active, clockNeeded: running || (active && hasLiveTool),
    showRunningRow, showThoughtElapsed, activity, processKeys, hiddenProcesses,
  };
}

function transcriptSpeakerNode(existing, key, label) {
  let node = existing.get(key);
  if (!node) {
    node = el('div', 'group-speaker');
    node.dataset.key = key;
  }
  if (node.textContent !== label) node.textContent = label;
  return node;
}

function runningRowNode(existing, activity) {
  let row = existing.get('running');
  if (!row) {
    row = el('div', 'running-row');
    row.dataset.key = 'running';
    const content = el('span', 'running-content');
    content.append(el('span', 'running-dot'), el('span', 'running-text'));
    row.append(el('span', 'running-divider'), content);
  }
  row.dataset.activity = activity ?? '';
  return row;
}

function expandedTurnProcesses(win, list, processes) {
  if (!processDisclosures.has(win)) processDisclosures.set(win, new Set());
  const expanded = processDisclosures.get(win);
  if (transcriptPlan?.owner !== win.key) return { expanded };

  // Only protect rows as they settle. Later explicit collapses take precedence
  // over a still-open nested disclosure, including after virtual unmounts.
  const settling = new Map();
  for (const [item, process] of processes) {
    if (transcriptPlan.processKeys.has(process.key)) continue;
    const view = item.execution;
    if (view && (deps.openExecution.has(view.id) || view.tools.some(id => deps.openTools.has(id)))) {
      deps.rememberDisclosure(expanded, process.key);
    }
    settling.set(transcriptBlockKeyForItem(item), process.key);
    for (const id of view?.tools ?? []) settling.set(`tool:${id}`, process.key);
  }
  const viewport = !win.following && !deps.pendingReturnScroll && deps.$('conversation-scroll').getBoundingClientRect();
  if (!settling.size && !viewport) return { expanded };
  const selection = window.getSelection();
  const matches = window.CSS?.highlights?.get('find-current');
  // A settlement snapshot can temporarily move the row before history puts
  // it back. Keep the first visible row stable through both projections.
  let anchor;
  for (const node of list.children) {
    const key = settling.get(node.dataset.key);
    if (!key && (!viewport || anchor || !node.dataset.key)) continue;
    const rect = viewport && node.getBoundingClientRect();
    const reading = rect && rect.height > 0 && rect.bottom > viewport.top && rect.top < viewport.bottom;
    if (reading && !anchor) anchor = { node, top: rect.top };
    if (!key || expanded.has(key)) continue;
    if (node.open || node.contains(document.activeElement)
        || (selection && !selection.isCollapsed && selection.containsNode(node, true))
        || (matches && [...matches].some(range => range.intersectsNode(node)))
        || reading) {
      deps.rememberDisclosure(expanded, key);
    }
  }
  return { expanded, anchor };
}

function restoreProcessAnchor(anchor) {
  if (!anchor?.node.isConnected) return;
  const scroller = deps.$('conversation-scroll');
  const delta = anchorScrollDelta(anchor.top, anchor.node.getBoundingClientRect().top);
  if (Math.abs(delta) < 0.5) return;
  scroller.scrollTop += delta;
  transcriptProgrammaticScrollTop = scroller.scrollTop;
  onConversationScroll();
}

function setProcessExpanded(key, expanded, row = null) {
  const win = transcriptWindow;
  if (!win || win.key !== currentTranscriptOwner() || !transcriptPlan?.processKeys.has(key)) return;
  deps.rememberDisclosure(processDisclosures.get(win), key, expanded);
  const anchor = row && { node: row, top: row.getBoundingClientRect().top };
  if (row) {
    // Keep the clicked control in view even when expansion adds many chunks.
    transcriptFollowSmooth = false;
    win.following = false;
    const blockKey = row.dataset.blockKey;
    const first = findTranscriptBlockNode(deps.$('conversation'), blockKey);
    const offset = first.getBoundingClientRect().top - deps.$('conversation-scroll').getBoundingClientRect().top;
    win.anchor = { key: blockKey, offset };
    win.updateBlock(blockKey);
  }
  renderConversation();
  restoreProcessAnchor(anchor);
}

function turnProcessNode(existing, part) {
  const { process, expanded } = part;
  const key = `process:${process.key}`;
  let row = existing.get(key);
  if (!row) {
    row = el('div', 'turn-process');
    row.dataset.key = key;
    const button = el('button', 'turn-process-toggle');
    button.type = 'button';
    button.dataset.processKey = process.key;
    button.append(el('span'), iconNode('chevronRight', { size: 13 }));
    button.onclick = () => setProcessExpanded(button.dataset.processKey, button.getAttribute('aria-expanded') !== 'true', row);
    row.append(button);
  }
  const button = row.firstElementChild;
  const text = process.label + (process.failed ? ` · ${process.failed} 项失败` : '');
  if (button.firstChild.textContent !== text) button.firstChild.textContent = text;
  button.setAttribute('aria-expanded', String(expanded));
  button.setAttribute('aria-label', (expanded ? '收起执行过程，' : '展开执行过程，') + text);
  return row;
}

function buildTranscriptBlock(block, existing, plan) {
  const out = [];
  for (const part of block.parts) {
    const built = [];
    if (part.kind === 'user') {
      const node = userMessageNode(existing, part.item.message);
      const bubble = node.querySelector('.bubble');
      if (plan.binding) bubble.dataset.recipient = '@' + deps.botNav.memberName(plan.binding.member);
      else delete bubble.dataset.recipient;
      node.classList.add('flow-turn');
      built.push(node);
    } else if (part.kind === 'clarification_answer') {
      built.push(clarificationAnswerNode(existing, part.item));
    } else if (part.kind === 'process') {
      built.push(turnProcessNode(existing, part));
    } else if (part.kind === 'assistant') {
      if (plan.binding) built.push(transcriptSpeakerNode(existing, `speaker:assistant:${part.item.message.id}`, deps.botNav.memberName(plan.binding.member)));
      const node = assistantTextNode(existing, part.item, part.processTime);
      node.classList.add('flow-response');
      built.push(node);
    } else if (part.kind === 'notice' || part.kind === 'summary') {
      built.push(runtimeNoticeNode(existing, part.item));
    } else if (part.kind === 'review') {
      built.push(deps.reviewCardNode(existing, part.item));
    } else if (part.kind === 'execution') {
      built.push(executionNode(existing, part.item));
    } else if (part.kind === 'tool') {
      built.push(toolNode(existing, part.tool));
    } else if (part.kind === 'turn_receipt') {
      built.push(turnReceiptNode(existing, part.item));
    } else if (part.kind === 'turn_error') {
      built.push(turnErrorNode(existing, part.item.error));
    } else if (part.kind === 'compaction') {
      built.push(compactionMarkerNode(existing, part.item));
    } else if (part.kind === 'reopen_hint') {
      built.push(reopenHintNode(existing, part.item));
    } else if (part.kind === 'peer') {
      if (!part.fromUser) built.push(transcriptSpeakerNode(existing, `speaker:${part.key}`, part.label));
      let node = existing.get(part.key);
      if (!node) {
        node = el('article', part.fromUser ? 'message user flow-turn' : 'message assistant final flow-response');
        node.dataset.key = part.key;
        node.append(el('div', part.fromUser ? 'bubble group-text' : 'group-text'));
      }
      const body = node.firstElementChild;
      const text = (part.fromUser ? '@' + part.label + '  ' : '') + part.message.text;
      if (body.textContent !== text) body.textContent = text;
      built.push(node);
    } else if (part.kind === 'welcome') {
      built.push(deps.botNav.welcome());
    } else if (part.kind === 'handoffs') {
      built.push(...deps.botNav.handoffs());
    } else if (part.kind === 'bot_tasks') {
      built.push(deps.botTasks.cards());
    } else if (part.kind === 'child_readonly') {
      built.push(el('div', 'conversation-loading child-history-notice', part.text));
    } else if (part.kind === 'max_tokens') {
      built.push(maxTokensNode());
    } else if (part.kind === 'user_shell') {
      built.push(deps.userShellNode(part.shell));
    } else if (part.kind === 'presented_files') {
      built.push(presentedFilesCard());
    } else if (part.kind === 'live_thought') {
      built.push(liveThoughtNode(existing, part.item.text, part.showElapsed));
    } else if (part.kind === 'running_row') {
      built.push(runningRowNode(existing, plan.activity));
    }
    for (const node of built) {
      if (!node) continue;
      if (node.dataset) node.dataset.blockKey = block.key;
      out.push(node);
    }
  }
  return out;
}

function ensureTranscriptSpacers(list) {
  let top = null;
  let bottom = null;
  for (const child of list.children) {
    if (child.dataset?.transcriptSpacer === 'top') top = child;
    else if (child.dataset?.transcriptSpacer === 'bottom') bottom = child;
  }
  if (!top) {
    top = el('div', 'transcript-window-spacer');
    top.dataset.transcriptSpacer = 'top';
    top.setAttribute('aria-hidden', 'true');
    top.style.pointerEvents = 'none';
    top.style.flexShrink = '0';
    top.style.height = '0px';
    list.prepend(top);
  }
  if (!bottom) {
    bottom = el('div', 'transcript-window-spacer');
    bottom.dataset.transcriptSpacer = 'bottom';
    bottom.setAttribute('aria-hidden', 'true');
    bottom.style.pointerEvents = 'none';
    bottom.style.flexShrink = '0';
    bottom.style.height = '0px';
    list.append(bottom);
  }
  if (list.firstElementChild !== top) list.prepend(top);
  if (list.lastElementChild !== bottom) list.append(bottom);
  return { top, bottom };
}

function updateTranscriptResizeObserver(list, observe) {
  if (!transcriptResizeObserver) return;
  const next = new Set();
  if (observe) {
    for (const child of list.children) if (child.dataset?.blockKey) next.add(child);
  }
  for (const node of transcriptMountedBlocks) {
    if (!next.has(node) || !node.isConnected) transcriptResizeObserver.unobserve(node);
  }
  for (const node of next) {
    if (!transcriptMountedBlocks.has(node)) transcriptResizeObserver.observe(node);
  }
  transcriptMountedBlocks = next;
}

function syncTranscriptWindowDom(layout, plan, { rebuildNodes = false } = {}) {
  const list = deps.$('conversation');
  if (!list) return false;
  const mountedKeys = [];
  const seen = new Set();
  let hasSpacers = false;
  for (const child of list.children) {
    if (child.dataset?.transcriptSpacer) hasSpacers = true;
    const key = child.dataset?.blockKey;
    if (key && !seen.has(key)) { seen.add(key); mountedKeys.push(key); }
  }
  const sameKeys = mountedKeys.length === layout.blockKeys.length
    && mountedKeys.every((key, at) => key === layout.blockKeys[at]);
  const spacerStateMatches = layout.windowed ? hasSpacers : !hasSpacers;
  if (!rebuildNodes && sameKeys && spacerStateMatches) return false;

  let spacers = null;
  if (layout.windowed) {
    spacers = ensureTranscriptSpacers(list);
  } else if (hasSpacers) {
    for (const child of [...list.children]) {
      if (child.dataset?.transcriptSpacer) child.remove();
    }
  }

  const existing = new Map();
  for (const node of list.querySelectorAll('[data-key]')) existing.set(node.dataset.key, node);
  const nodes = [];
  for (const key of layout.blockKeys) {
    const block = plan.blockByKey.get(key);
    if (!block) continue;
    nodes.push(...buildTranscriptBlock(block, existing, plan));
  }
  const children = spacers ? [spacers.top, ...nodes, spacers.bottom] : nodes;
  const keep = new Set(children);
  for (const child of [...list.children]) if (!keep.has(child)) child.remove();
  for (let at = 0; at < children.length; at += 1) {
    if (list.children[at] !== children[at]) list.insertBefore(children[at], list.children[at] ?? null);
  }
  updateTranscriptResizeObserver(list, layout.windowed);
  return true;
}

function calibrateTranscriptSpacers(layout, list) {
  if (!list) return;
  if (!layout.windowed) return;
  let topSpacer = null;
  let bottomSpacer = null;
  for (const child of list.children) {
    if (child.dataset?.transcriptSpacer === 'top') topSpacer = child;
    else if (child.dataset?.transcriptSpacer === 'bottom') bottomSpacer = child;
  }
  if (!topSpacer || !bottomSpacer) return;
  const topStyle = `${Math.max(0, layout.topHeight)}px`;
  if (topSpacer.style.height !== topStyle) topSpacer.style.height = topStyle;
  const bottomStyle = `${Math.max(0, layout.bottomHeight)}px`;
  const blockNodes = [...list.children].filter(child => child.dataset?.blockKey);
  if (!blockNodes.length) {
    if (bottomSpacer.style.height !== bottomStyle) bottomSpacer.style.height = bottomStyle;
    return;
  }
  const listRect = list.getBoundingClientRect();
  // Hidden children (for example a display:none turn receipt) report an
  // all-zero DOMRect at the viewport origin; only painted rects may define
  // the spacers, otherwise a scrolled list calibrates against garbage.
  const bounds = visibleRectBounds(blockNodes.map(node => node.getBoundingClientRect()), listRect.top);
  if (!bounds || bounds.height <= 0) {
    if (bottomSpacer.style.height !== bottomStyle) bottomSpacer.style.height = bottomStyle;
    return;
  }
  const gapAfter = Math.max(0, bottomSpacer.getBoundingClientRect().top - listRect.top - bounds.bottom);
  const adjustedTop = Math.max(0, layout.topHeight + (layout.topHeight - bounds.top));
  const topShift = Math.abs(adjustedTop - layout.topHeight) > 0.5 ? adjustedTop - layout.topHeight : 0;
  if (topShift !== 0) topSpacer.style.height = `${adjustedTop}px`;
  const lastBottom = bounds.bottom + topShift;
  const adjustedBottom = Math.max(0, layout.totalHeight - lastBottom - gapAfter);
  const bottomValue = `${adjustedBottom}px`;
  if (bottomSpacer.style.height !== bottomValue) bottomSpacer.style.height = bottomValue;
}

function measureTranscriptBlocks(win, list) {
  const listRect = list.getBoundingClientRect();
  const groups = new Map();
  for (const child of list.children) {
    const key = child.dataset?.blockKey;
    if (!key) continue;
    let nodes = groups.get(key);
    if (!nodes) { nodes = []; groups.set(key, nodes); }
    nodes.push(child);
  }
  if (!groups.size) return false;
  const entries = [];
  for (const [key, nodes] of groups) {
    // Measure only the block's painted children; a display:none receipt sits
    // at the viewport origin and would otherwise poison the height with the
    // whole scroll offset (the perf5 runaway).
    const bounds = visibleRectBounds(nodes.map(node => node.getBoundingClientRect()), listRect.top);
    if (!bounds || bounds.height <= 0) continue;
    entries.push({ key, top: bounds.top, bottom: bounds.bottom, height: bounds.height });
  }
  if (!entries.length) return false;
  let gap = transcriptGapEstimate ?? 0;
  if (entries.length >= 2) {
    const gaps = [];
    for (let at = 1; at < entries.length; at += 1) {
      const distance = entries[at].top - entries[at - 1].bottom;
      if (distance >= 0 && distance < 240) gaps.push(distance);
    }
    if (gaps.length) {
      gaps.sort((a, b) => a - b);
      gap = gaps[Math.floor(gaps.length / 2)];
      transcriptGapEstimate = gap;
    }
  }
  const measured = [];
  for (const entry of entries) {
    const height = Math.round(Math.max(0, entry.height + gap) * 100) / 100;
    if (height > 0) measured.push([entry.key, height]);
  }
  return measured.length ? win.measureMany(measured) : false;
}

function findTranscriptBlockNode(list, key) {
  let fallback = null;
  for (const child of list.children) {
    if (child.dataset?.blockKey !== key) continue;
    fallback ??= child;
    const rect = child.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) return child;
  }
  return fallback;
}

function transcriptPinnedKeys(win) {
  const keys = new Set();
  const selection = window.getSelection?.();
  // Only a real (non-collapsed) text selection pins its endpoint blocks; a
  // collapsed caret must not force a distant range to stay mounted.
  if (selection && !selection.isCollapsed) {
    for (const node of [selection.anchorNode, selection.focusNode]) {
      if (!node) continue;
      const host = node.nodeType === 1 ? node : node.parentElement;
      const block = host?.closest?.('[data-block-key]');
      if (block?.dataset.blockKey) keys.add(block.dataset.blockKey);
    }
  }
  const activeBlock = document.activeElement?.closest?.('[data-block-key]');
  if (activeBlock?.dataset.blockKey) {
    // Focus is pinned only while its block is near the visible window, so a
    // stale focus on the first message cannot pull the whole history back.
    const scroller = deps.$('conversation-scroll');
    if (!scroller || !activeBlock.isConnected) {
      keys.add(activeBlock.dataset.blockKey);
    } else {
      const blockRect = activeBlock.getBoundingClientRect();
      const viewRect = scroller.getBoundingClientRect();
      const margin = Number.isFinite(win?.overscan) ? win.overscan : 480;
      if (blockRect.bottom >= viewRect.top - margin && blockRect.top <= viewRect.bottom + margin) {
        keys.add(activeBlock.dataset.blockKey);
      }
    }
  }
  if (!win.following && win.anchor?.key) keys.add(win.anchor.key);
  return keys;
}

function paintTranscriptWindow({ rebuildNodes = false } = {}) {
  const list = deps.$('conversation');
  const scroller = deps.$('conversation-scroll');
  const plan = transcriptPlan;
  const win = transcriptWindow;
  if (!plan || !win || !list || !scroller || !deps.current) return;
  if (plan.owner !== currentTranscriptOwner()) return;
  transcriptResizeDirty = false;
  // Windowed transcripts compensate anchors explicitly through
  // anchorScrollDelta; Chromium's native scroll anchoring would apply a
  // second correction when window nodes or spacers change above the viewport.
  // Full renders keep native anchoring for ordinary in-flow edits.
  const anchorMode = win.fullRender ? '' : 'none';
  if (scroller.style.overflowAnchor !== anchorMode) scroller.style.overflowAnchor = anchorMode;
  if (list.style.overflowAnchor !== anchorMode) list.style.overflowAnchor = anchorMode;
  const viewportHeight = Math.max(1, scroller.clientHeight || 800);
  win.viewportHeight = viewportHeight;
  win.setPinned(transcriptPinnedKeys(win));
  const fullSnapshot = win.fullRender
    ? { scrollTop: win.scrollTop, following: win.following, anchor: win.anchor, lastScrollTop: win.lastScrollTop }
    : null;

  let anchorNode = null;
  let anchorOffset = null;
  if (!win.following && win.anchor?.key) {
    anchorNode = findTranscriptBlockNode(list, win.anchor.key);
    if (anchorNode) anchorOffset = anchorNode.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
  }

  let lastLayout = null;
  for (let pass = 0; pass < 3; pass += 1) {
    lastLayout = win.layout(viewportHeight);
    syncTranscriptWindowDom(lastLayout, plan, { rebuildNodes: pass === 0 ? rebuildNodes : true });
    calibrateTranscriptSpacers(lastLayout, list);
    if (lastLayout.full) break;
    const remeasured = measureTranscriptBlocks(win, list);
    if (!remeasured) break;
  }
  let layout = win.layout(viewportHeight);
  const keysChanged = !lastLayout || lastLayout.blockKeys.length !== layout.blockKeys.length
    || lastLayout.blockKeys.some((key, at) => key !== layout.blockKeys[at]);
  if (keysChanged) {
    syncTranscriptWindowDom(layout, plan, { rebuildNodes: true });
    calibrateTranscriptSpacers(layout, list);
    measureTranscriptBlocks(win, list);
    layout = win.layout(viewportHeight);
  }
  calibrateTranscriptSpacers(layout, list);
  if (fullSnapshot) {
    win.scrollTop = fullSnapshot.scrollTop;
    win.following = fullSnapshot.following;
    win.anchor = fullSnapshot.anchor;
    win.lastScrollTop = fullSnapshot.lastScrollTop;
  }

  let assigned = false;
  const assignScroll = value => {
    const next = Math.max(0, value);
    if (Math.abs(scroller.scrollTop - next) > 0.5) {
      transcriptProgrammaticScrollTop = next;
      scroller.scrollTop = next;
      assigned = true;
    }
  };
  if (win.following) {
    assignScroll(Math.max(0, scroller.scrollHeight - scroller.clientHeight));
    win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
    transcriptProgrammaticScrollTop = assigned ? scroller.scrollTop : null;
    if (!win.fullRender) transcriptFollowSmooth = false;
  } else if (!win.fullRender) {
    assignScroll(layout.scrollTop);
    if (anchorNode && anchorNode.isConnected && anchorOffset !== null) {
      const currentOffset = anchorNode.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
      // Measured DOM changes above the anchor shift its viewport offset; move
      // the scroller by the same delta so images or collapsed rows do not jump.
      const adjust = anchorScrollDelta(anchorOffset, currentOffset);
      if (Math.abs(adjust) > 0.5) assignScroll(scroller.scrollTop + adjust);
    }
    win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
    transcriptProgrammaticScrollTop = assigned ? scroller.scrollTop : null;
  } else {
    // Full-render transcripts keep the native scroll position. The controller
    // still holds its own saved position for this owner; when the list was
    // rebuilt (session switch, history arrival) the native position may have
    // collapsed to zero, so restore the saved offset once.
    transcriptProgrammaticScrollTop = null;
    if (scroller.scrollTop === 0 && win.scrollTop > 1) {
      const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
      const target = Math.max(0, Math.min(win.scrollTop, maxScroll));
      if (target > 0.5) {
        transcriptProgrammaticScrollTop = target;
        scroller.scrollTop = target;
        win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
        transcriptProgrammaticScrollTop = null;
      }
    }
  }
  updateRunningClock(list);
  if (!deps.$('find-bar').hidden) deps.updateFind(false);
  deps.updateScrollBottom();
  deps.updateTurnRailActive();
}

function scheduleTranscriptWindowPaint() {
  if (transcriptWindowFrame) return;
  transcriptWindowFrame = requestAnimationFrame(() => {
    transcriptWindowFrame = 0;
    paintTranscriptWindow({ rebuildNodes: false });
  });
}

function onTranscriptSelectionChange() {
  if (!transcriptWindow || !transcriptPlan || transcriptWindow.fullRender) return;
  if (transcriptPlan.owner !== currentTranscriptOwner()) return;
  const selection = window.getSelection?.();
  // A cleared selection must release its pinned blocks; a new drag selection
  // must pin and mount its endpoints promptly.
  if ((!selection || selection.isCollapsed) && !transcriptWindow.pinned.size) return;
  scheduleTranscriptWindowPaint();
}

function onConversationScroll() {
  const scroller = deps.$('conversation-scroll');
  const win = transcriptWindow;
  const plan = transcriptPlan;
  if (scroller && win && plan && plan.owner === currentTranscriptOwner()) {
    const top = scroller.scrollTop;
    const viewportHeight = Math.max(1, scroller.clientHeight || 800);
    let programmatic = false;
    if (transcriptProgrammaticScrollTop !== null && Math.abs(top - transcriptProgrammaticScrollTop) <= 2) {
      programmatic = true;
      transcriptProgrammaticScrollTop = null;
    } else if (transcriptFollowSmooth && win.following) {
      programmatic = true;
    }
    if (win.fullRender) {
      const distance = scroller.scrollHeight - top - scroller.clientHeight;
      if (!programmatic) {
        if (win.following) {
          if (top < win.lastScrollTop - 0.5) win.following = false;
        } else if (distance <= 120) {
          win.following = true;
        }
      }
      win.scrollTop = top;
      win.lastScrollTop = top;
      if (win.following) win.anchor = null;
    } else {
      win.handleScroll(top, viewportHeight, { programmatic });
    }
    if (transcriptFollowSmooth && top >= scroller.scrollHeight - scroller.clientHeight - 2) {
      transcriptFollowSmooth = false;
    }
    deps.updateConversationScrollChrome();
    if (!win.fullRender || transcriptResizeDirty) scheduleTranscriptWindowPaint();
  } else {
    deps.updateConversationScrollChrome();
  }
}

function jumpToTranscriptBlockKey(blockKey, { align = 'start', padding = 8 } = {}) {
  const list = deps.$('conversation');
  const scroller = deps.$('conversation-scroll');
  const win = transcriptWindow;
  const plan = transcriptPlan;
  if (!list || !scroller || !win || !plan || !plan.blockByKey.has(blockKey)) return false;
  transcriptFollowSmooth = false;
  const layout = win.scrollToKey(blockKey, {
    align, padding, viewportHeight: Math.max(1, scroller.clientHeight || 800),
  });
  if (!layout) return false;
  transcriptProgrammaticScrollTop = null;
  paintTranscriptWindow({ rebuildNodes: false });
  const node = findTranscriptBlockNode(list, blockKey);
  if (node) {
    const scrollerRect = scroller.getBoundingClientRect();
    const rect = node.getBoundingClientRect();
    const delta = align === 'center'
      ? rect.top + rect.height / 2 - (scrollerRect.top + scrollerRect.height / 2)
      : rect.top - scrollerRect.top - padding;
    if (Math.abs(delta) > 1) {
      const next = Math.max(0, scroller.scrollTop + delta);
      transcriptProgrammaticScrollTop = next;
      scroller.scrollTop = next;
      win.handleScroll(scroller.scrollTop, Math.max(1, scroller.clientHeight || 800), { programmatic: true });
    }
  }
  if (transcriptWindow === win) {
    const viewportHeight = Math.max(1, scroller.clientHeight || 800);
    const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
    if (distance > win.followThreshold) win.following = false;
    win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
    transcriptProgrammaticScrollTop = scroller.scrollTop;
  }
  deps.updateConversationScrollChrome();
  return true;
}

function scrollTranscriptRowIntoCenter(row) {
  const scroller = deps.$('conversation-scroll');
  const win = transcriptWindow;
  if (!row || !scroller || !win) return false;
  const scrollerRect = scroller.getBoundingClientRect();
  const rect = row.getBoundingClientRect();
  const delta = centerScrollDelta(rect.top, rect.height, scrollerRect.top, scrollerRect.height);
  const viewportHeight = Math.max(1, scroller.clientHeight || 800);
  const target = Math.max(0, scroller.scrollTop + delta);
  // An explicit jump leaves follow mode and syncs the model anchor so the
  // next window paint cannot snap the viewport back to the bottom.
  transcriptFollowSmooth = false;
  win.following = false;
  transcriptProgrammaticScrollTop = target;
  scroller.scrollTop = target;
  win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
  transcriptProgrammaticScrollTop = scroller.scrollTop;
  deps.updateConversationScrollChrome();
  return true;
}

function findMountedMessageNode(list, messageId) {
  if (!list) return null;
  const wanted = String(messageId);
  return [...list.querySelectorAll('[data-message-id]')].find(item => item.dataset.messageId === wanted) ?? null;
}

function jumpToTranscriptMessage(messageId, options = {}) {
  if (!transcriptPlan) return false;
  transcriptPlan.revealProcess(`message:${messageId}`);
  const blockKey = transcriptPlan.messageBlock.get(String(messageId));
  return blockKey ? jumpToTranscriptBlockKey(blockKey, options) : false;
}

function revealTranscriptMessage(messageId, options = {}) {
  const list = deps.$('conversation');
  if (!list) return null;
  let node = findMountedMessageNode(list, messageId);
  if (!node) {
    if (!jumpToTranscriptMessage(String(messageId), { align: 'center', ...options })) return null;
    node = findMountedMessageNode(list, messageId);
  }
  if (!node) {
    const blockKey = transcriptPlan?.messageBlock.get(String(messageId));
    node = blockKey ? findTranscriptBlockNode(list, blockKey) : null;
  }
  if (!node) return null;
  scrollTranscriptRowIntoCenter(node);
  node.classList.add('flash');
  setTimeout(() => node.classList.remove('flash'), 1200);
  return node;
}

function restoreTranscriptScrollPosition() {
  const scroller = deps.$('conversation-scroll');
  if (!scroller) return;
  const win = transcriptWindow;
  const owner = currentTranscriptOwner();
  const viewportHeight = Math.max(1, scroller.clientHeight || 800);
  if (!win || win.key !== owner || !transcriptPlan || transcriptPlan.owner !== owner) {
    scroller.scrollTop = scroller.scrollHeight;
    return;
  }
  if (win.following) {
    transcriptFollowSmooth = false;
    scroller.scrollTop = scroller.scrollHeight;
    transcriptProgrammaticScrollTop = scroller.scrollTop;
    win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
    transcriptProgrammaticScrollTop = null;
    return;
  }
  if (win.fullRender) {
    const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    const saved = Math.max(0, Math.min(win.scrollTop, maxScroll));
    if (Math.abs(scroller.scrollTop - saved) > 0.5) {
      transcriptProgrammaticScrollTop = saved;
      scroller.scrollTop = saved;
    }
    win.handleScroll(scroller.scrollTop, viewportHeight, { programmatic: true });
    transcriptProgrammaticScrollTop = null;
    return;
  }
  paintTranscriptWindow({ rebuildNodes: false });
}

function renderConversation() {
  const list = deps.$('conversation');
  renderConversationPlan();
  if (deps.openingTask) {
    resetTranscriptSurface();
    document.body.classList.remove('home', 'blank-session');
    const status = el('div', 'conversation-loading', `正在加载 ${deps.openingTask.title || '会话'}…`);
    status.setAttribute('role', 'status');
    list.replaceChildren(status);
    deps.hideTurnRail();
    deps.updateScrollBottom();
    return;
  }
  if (deps.current?.historyPending) {
    resetTranscriptSurface();
    document.body.classList.remove('home', 'blank-session');
    const status = el('div', 'conversation-loading', `正在加载 ${botSessionTitle(deps.current.session.title) || '会话'}…`);
    status.setAttribute('role', 'status');
    list.replaceChildren(status);
    deps.hideTurnRail();
    deps.updateScrollBottom();
    return;
  }
  const drilldown = !!(deps.agentDrilldown && deps.current && deps.agentDrilldown.parentSessionId === deps.current.session.id);
  if (drilldown) {
    document.body.classList.remove('home', 'blank-session');
    if (deps.agentDrilldown.historyError) {
      resetTranscriptSurface();
      const status = el('div', 'conversation-loading child-history-notice', `子 Agent 历史加载失败：${deps.agentDrilldown.historyError}`);
      status.setAttribute('role', 'alert');
      list.replaceChildren(status);
      deps.hideTurnRail();
      deps.updateScrollBottom();
      return;
    }
    if (!deps.agentDrilldown.historyLoaded) {
      resetTranscriptSurface();
      const status = el('div', 'conversation-loading', '正在读取子 Agent 独立会话历史…');
      status.setAttribute('role', 'status');
      list.replaceChildren(status);
      deps.hideTurnRail();
      deps.updateScrollBottom();
      return;
    }
    if (!deps.agentDrilldown.history.length) {
      resetTranscriptSurface();
      list.replaceChildren(el('div', 'conversation-loading', '该子 Agent 尚无持久化对话历史。'));
      deps.hideTurnRail();
      deps.updateScrollBottom();
      return;
    }
  }
  if (!deps.current) {
    resetTranscriptSurface();
    list.replaceChildren();
    // No session owns a live clock; leaving the old start behind makes the
    // next turn's elapsed time inherit the previous one.
    if (deps.runClockTimer) { clearInterval(deps.runClockTimer); deps.runClockTimer = null; }
    deps.runStartedAt = null;
    document.body.classList.toggle('home', true);
    document.body.classList.toggle('blank-session', true);
    deps.hideTurnRail();
    deps.updateScrollBottom();
    return;
  }
  const home = deps.isHome();
  document.body.classList.toggle('home', home);
  document.body.classList.toggle('blank-session', home);
  const state = drilldown ? deps.activeTranscriptState() : deps.current;
  const owner = transcriptOwnerKey(deps.currentSource ?? '', state.session.id, drilldown ? `child:${deps.agentDrilldown.childId}` : '');
  if (deps.activateDisclosureOwner(owner)) {
    resetTranscriptSurface();
    list.replaceChildren();
  }
  const win = transcriptWindowStore.open(owner);
  if (transcriptWindow !== win) {
    transcriptWindow = win;
    transcriptFindCache = null;
  }
  const focusedTool = document.activeElement?.closest('.tool-row') ? document.activeElement : null;
  // The renderer paints the presentation projection; it does not decide what
  // a message is, where a group begins, or whether a turn answered.
  const items = conversationItems({ ...state, approvals: state.approvals ?? [] });
  const trailing = [];
  while (items.at(-1)?.kind === 'live_thought') trailing.unshift(items.pop());
  const processes = turnProcesses(state, items);
  const { expanded, anchor } = expandedTurnProcesses(win, list, processes);
  const plan = buildTranscriptPlan(state, drilldown, items, trailing, processes, expanded);
  plan.revealProcess = entryKey => {
    const key = plan.hiddenProcesses.get(entryKey);
    if (key && plan === transcriptPlan) setProcessExpanded(key, true);
  };
  plan.owner = owner;
  plan.version = ++transcriptPlanVersion;
  plan.onTurnEntryUpdated = deps.syncTurnRailPreview ?? null;
  transcriptPlan = plan;
  transcriptFindCache = null;
  win.setBlocks(plan.blocks);
  if (plan.running) deps.runStartedAt ??= Date.now();
  else deps.runStartedAt = null;
  if (plan.clockNeeded && !deps.runClockTimer) {
    deps.runClockTimer = setInterval(() => {
      for (const node of list.querySelectorAll('[data-live-tool-clock]')) {
        node.textContent = liveToolElapsed(node.dataset.liveToolClock);
      }
      updateRunningClock(list);
    }, 1000);
  }
  if (!plan.clockNeeded && deps.runClockTimer) { clearInterval(deps.runClockTimer); deps.runClockTimer = null; }
  if (deps.pendingReturnScroll && deps.selectedTask(deps.pendingReturnScroll)) {
    win.scrollToOffset(deps.pendingReturnScroll.scroll);
    deps.pendingReturnScroll = null;
  }
  paintTranscriptWindow({ rebuildNodes: true });
  restoreProcessAnchor(anchor);
  // Moving a focused call into a newly formed group blurs its DOM node.
  if (focusedTool?.isConnected && document.activeElement === document.body) {
    focusedTool.focus({preventScroll:true});
  }
  deps.renderTurnRail(plan.turnEntries);
  deps.updateScrollBottom();
}

function maxTokensNode() {
  if (deps.current?.lastTerminal !== 'truncated') return null;
  const row = el('div', 'turn-max-tokens-row');
  row.dataset.key = 'max-tokens';
  const copy = el('div', 'turn-max-tokens-copy');
  copy.append(
    el('span', 'turn-max-tokens-text', '发送“继续”可让模型继续处理。'),
  );
  row.append(el('span', 'turn-max-tokens-dot'), copy);
  return row;
}

function messageTimeText(time) {
  if (typeof time !== 'string' || !time) return '';
  const date = new Date(time);
  if (!Number.isFinite(date.getTime())) return '';
  return date.toLocaleString('zh-CN', { month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
}

/** Bounded text for the structured compaction counts. Numbers and short
 *  strings only; this never parses model prose or notice text. */
function compactionValueText(value) {
  if (typeof value === 'number') return Number.isFinite(value) ? String(value) : '';
  if (typeof value !== 'string') return '';
  const text = safeToolText(value).replace(/\s+/g, ' ').trim();
  if (!text) return '';
  const chars = Array.from(text);
  return chars.length > 24 ? chars.slice(0, 24).join('') + '…' : text;
}

/** Marker body: the runtime's structured from/to counts when present, so the
 *  pill label is not repeated by the notice sentence; otherwise the notice
 *  text itself. The runtime notice is data, never model prose. */
function compactionBody(item) {
  const from = compactionValueText(item?.from);
  const to = compactionValueText(item?.to);
  if (from && to) return `${from} → ${to} 条`;
  return typeof item?.text === 'string' ? item.text : '';
}

function compactionMarkerNode(existing, item) {
  const key = `compaction:${item.message?.id ?? item.seq}`;
  let row = existing.get(key);
  if (!row) {
    row = el('section', 'compaction-marker');
    row.dataset.key = key;
    row.dataset.messageId = item.message?.id ?? '';
    const label = el('span', 'compaction-pill');
    const text = el('span', 'compaction-text');
    const time = el('time', 'compaction-time');
    const details = el('details', 'compaction-summary');
    details.append(el('summary', undefined, '摘要'), el('pre', 'compaction-summary-body'));
    row.append(label, text, time, details);
  }
  const label = row.querySelector('.compaction-pill');
  const labelText = item.label || '上下文压缩';
  if (label.textContent !== labelText) label.textContent = labelText;
  const text = row.querySelector('.compaction-text');
  const bodyText = compactionBody(item);
  if (text.textContent !== bodyText) text.textContent = bodyText;
  text.hidden = !bodyText;
  const time = row.querySelector('.compaction-time');
  const timeText = messageTimeText(item.time);
  if (time.textContent !== timeText) time.textContent = timeText;
  time.hidden = !timeText;
  if (timeText) time.dateTime = item.time;
  const details = row.querySelector('.compaction-summary');
  const summary = typeof item.summary === 'string' && item.summary ? item.summary : '';
  details.hidden = !summary;
  if (summary) {
    const body = details.querySelector('.compaction-summary-body');
    if (body.textContent !== summary) body.textContent = summary;
  }
  return row;
}

function reopenHintNode(existing, item) {
  const key = 'reopen-hint';
  let row = existing.get(key);
  if (!row) {
    row = el('section', 'message notice reopen-hint');
    row.dataset.key = key;
    row.setAttribute('role', 'status');
    row.append(el('span', 'notice-pill'), el('span', 'notice-text'));
  }
  const pill = row.querySelector('.notice-pill');
  const label = item.label || '重开提示';
  if (pill.textContent !== label) pill.textContent = label;
  const text = row.querySelector('.notice-text');
  if (text.textContent !== (item.text ?? '')) text.textContent = item.text ?? '';
  return row;
}

function errorCardOwnerMatches(row) {
  if (!deps.current) return false;
  if (String(deps.current.session?.id ?? '') !== String(row.dataset.sessionId ?? '')) return false;
  return String(deps.currentSource ?? '') === String(row.dataset.source ?? '');
}

function failureActionTargetValid(error, row) {
  return errorCardOwnerMatches(row) && failureCardIsCurrent(error, deps.current);
}

/** Restore the failed turn's prompt to an EMPTY draft for explicit user
 * confirmation. It never overwrites a draft, never sends, and never replays
 * tool calls or side effects. */
function restoreFailureDraft(error, row) {
  if (!failureActionTargetValid(error, row)) return;
  const input = deps.$('message');
  if (!input) return;
  const decision = failureRetryDraft(error, deps.current, { draft: input.value ?? '' });
  if (decision.action === 'ignore') return;
  if (decision.action === 'blocked') {
    toast('当前草稿不为空，未覆盖已输入内容；请先保留或清空草稿后再试。', { tone: 'warning', holdMs: 4200 });
    return;
  }
  input.value = decision.text;
  // Let the existing composer input listener sync, scan and persist the draft.
  input.dispatchEvent(new Event('input', { bubbles: true }));
  input.focus?.();
  toast('已将原输入还原到草稿，请确认后手动发送；不会自动重发，也不会重放工具。', { tone: 'info', holdMs: 4200 });
}

function openFailureModelMenu(anchor, error, row) {
  if (!failureActionTargetValid(error, row)) return;
  const sessionId = error.sessionId;
  const models = Array.isArray(deps.current.session.available_models) ? deps.current.session.available_models : [];
  if (!models.length) {
    toast('当前会话没有可用模型，请先在设置中配置模型。', { tone: 'warning', holdMs: 3600 });
    return;
  }
  const configured = sessionModelState(deps.current.session).configured;
  openMenu({
    anchor, width: 280, side: 'top', align: 'end',
    items: models.map(model => ({
      label: String(model?.model ?? '模型'),
      badge: model?.provider,
      checked: sameModel(configured, model),
      onSelect: () => deps.action(async () => {
        if (!deps.current || deps.current.session?.id !== sessionId || !failureActionTargetValid(error, row)) return;
        await deps.deliver({ type: 'select_model', session_id: sessionId, model });
        await deps.refreshMetadata();
        if (!deps.current || deps.current.session?.id !== sessionId) return;
        const selected = sessionModelState(deps.current.session);
        if (!sameModel(selected.configured, model)) throw new Error('Runtime 尚未确认模型切换');
        toast(`已切换模型：${model?.model ?? ''}`, { tone: 'info', holdMs: 1800 });
      }),
    })),
  });
}

function turnErrorNode(existing, error) {
  const key = `turn-error:${error.id}`;
  let row = existing.get(key);
  if (!row) {
    row = el('div', 'turn-error-row');
    row.dataset.key = key;
    const copy = el('div', 'turn-error-copy');
    const heading = el('div', 'turn-error-heading');
    heading.append(el('span', 'turn-error-title'), el('span', 'turn-error-text'));
    copy.append(heading, el('p', 'turn-error-guidance'), el('div', 'turn-error-actions'));
    row.append(iconNode('alert', { size: 14, className: 'turn-error-dot' }), copy);
  }
  row.dataset.sessionId = String(error.sessionId ?? '');
  row.dataset.source = String(deps.currentSource ?? '');
  row.dataset.errorId = String(error.id ?? '');
  if (error.live) row.querySelector('.turn-error-heading').setAttribute('role', 'alert');
  else row.querySelector('.turn-error-heading').removeAttribute('role');
  const title = row.querySelector('.turn-error-title');
  const titleText = error.title || '本轮执行失败';
  if (title.textContent !== titleText) title.textContent = titleText;
  const text = row.querySelector('.turn-error-text');
  if (text.textContent !== (error.text ?? '')) text.textContent = error.text ?? '';
  text.hidden = !error.text;
  const guidance = row.querySelector('.turn-error-guidance');
  const guidanceText = typeof error.guidance === 'string' ? error.guidance : '';
  if (guidance.textContent !== guidanceText) guidance.textContent = guidanceText;
  guidance.hidden = !guidanceText;
  const actionsNode = row.querySelector('.turn-error-actions');
  const actions = Array.isArray(error.actions) ? error.actions : [];
  const actionsSignature = JSON.stringify([error.id, error.sessionId ?? '', row.dataset.source, actions, error.retry?.prompt ?? '']);
  if (actionsNode.dataset.signature !== actionsSignature) {
    actionsNode.dataset.signature = actionsSignature;
    actionsNode.replaceChildren();
    for (const action of actions) {
      if (action === 'retry') {
        const button = el('button', 'button secondary small turn-error-action', '重试');
        button.type = 'button';
        button.title = '将原输入还原到空草稿，由你确认后发送；不会自动重发或重放工具';
        button.addEventListener('click', () => restoreFailureDraft(error, row));
        actionsNode.append(button);
      } else if (action === 'switch-model') {
        const button = el('button', 'button secondary small turn-error-action', '切换模型');
        button.type = 'button';
        button.addEventListener('click', event => openFailureModelMenu(event.currentTarget, error, row));
        actionsNode.append(button);
      } else if (action === 'reconnect') {
        const button = el('button', 'button secondary small turn-error-action', '重新连接');
        button.type = 'button';
        button.addEventListener('click', () => {
          if (!failureActionTargetValid(error, row)) return;
          deps.action(() => deps.api.reconnect());
        });
        actionsNode.append(button);
      }
    }
  }
  actionsNode.hidden = actions.length === 0;
  let details = row.querySelector('.turn-error-details');
  if (error.detail) {
    if (!details) {
      details = el('details', 'turn-error-details');
      details.append(el('summary', 'turn-error-toggle', '查看脱敏详情'), el('pre', 'turn-error-diagnostic'));
      row.querySelector('.turn-error-copy').append(details);
    }
    const diagnostic = details.querySelector('.turn-error-diagnostic');
    if (diagnostic.textContent !== error.detail) diagnostic.textContent = error.detail;
  } else {
    details?.remove();
  }
  return row;
}

function updateRunningClock(list) {
  const elapsed = deps.runStartedAt ? Math.max(0, Math.floor((Date.now() - deps.runStartedAt) / 1000)) : 0;
  const thought = list.querySelector('.thought-live .thought-elapsed:not([hidden])');
  if (thought) {
    thought.textContent = `用时 ${elapsed}s`;
    return;
  }
  const text = list.querySelector('.running-row .running-text');
  if (!text) return;
  const clock = elapsed >= 1 ? `，用时 ${elapsed}s ···` : ' ···';
  const activity = text.closest('.running-row').dataset.activity;
  const retry = deps.modelRetry && `正在重试模型请求（${deps.modelRetry.attempt}/${deps.modelRetry.max}）`;
  text.textContent = `${activity || retry || '正在处理'}${clock}${activity && retry ? ` ${retry}` : ''}`;
}

function activityPill() {
  const { rounds, steps } = deps.conversationActivity();
  const rate = deps.current.outputRate;
  const reading = [rounds > 0 ? `${rounds} 轮 ${steps} 步` : null, rate ? `≈${rate} tok/s` : null].filter(Boolean).join(' · ');
  if (!reading) return null;
  const pill = el('span', 'context-pill activity-pill');
  pill.append(iconNode('clock', { size: 14 }), el('span', 'telemetry-reading', reading));
  pill.dataset.tooltip = `${reading} · 轮数与模型步骤按会话轨迹统计${rate ? '；速率按最近一次流式输出估算' : ''}`;
  return pill;
}

function usagePill() {
  const { session, goal } = telemetryProjection(deps.current);
  const usage = goal ?? session;
  const button = el('button', 'context-pill usage-pill');
  button.type = 'button';
  const cache = cacheHitReading(deps.current.sessionUsage);
  const cacheLabel = cache && `${goal ? '会话缓存命中' : '缓存命中'} ${cache}`;
  const label = [usage.short, cacheLabel].filter(Boolean).join(' · ');
  button.append(iconNode('layers', { size: 14 }), el('span', 'usage-summary', label));
  if (goal?.warning) button.append(el('span', 'usage-warning', '接近预算'));
  button.dataset.tooltip = `${goal ? '目标' : '会话'} Token ${usage.tokens} · ${usage.cost}${cacheLabel ? ` · ${cacheLabel}` : ''}${goal?.warning ? ' · 接近预算，执行继续' : ''}`;
  button.setAttribute('aria-label', `${button.dataset.tooltip}，查看用量明细`);
  button.setAttribute('aria-haspopup', 'dialog');
  button.addEventListener('click', () => openTokenStats('usage'));
  return button;
}

function tokenStatsRows(rows, className = 'token-stats-values') {
  const list = el('dl', className);
  for (const [label, value] of rows) {
    const row = el('div', 'token-stats-row');
    row.append(el('dt', undefined, label), el('dd', undefined, value));
    list.append(row);
  }
  return list;
}

function tokenContextPanel(accounting) {
  if (!accounting) {
    const message = el('p', 'token-stats-empty', deps.contextUnavailableMessage());
    message.setAttribute('role', 'status');
    const retry = el('button', 'button ghost small', deps.current.contextQuery?.error ? '重试' : '刷新统计');
    retry.type = 'button';
    retry.disabled = deps.current.contextQuery?.status === 'pending';
    retry.addEventListener('click', () => {
      retry.disabled = true;
      deps.refreshContextUsage();
      deps.renderContextMeter();
    });
    return [message, retry];
  }
  const effectiveUsed = deps.contextEffectiveUsed(accounting);
  const percent = deps.contextUtilizationPercent(accounting);
  const countKind = { exact: '精确分词', estimated: '估算', mixed: '总量由模型报告，分类为估算' }[accounting.token_count_kind];
  const fold = { none: '正常', soft: '达到软压缩阈值', hard_required: '达到硬容量' }[accounting.fold_state];
  const summary = el('div', 'token-stats-summary');
  const label = el('div', 'token-context-label');
  label.append(el('span', undefined, '输入占用'));
  if (percent !== null) {
    label.append(el('strong', undefined, deps.contextPercentLabel(percent)));
    const meter = el('progress', 'token-context-meter');
    meter.max = accounting.input_capacity_tokens;
    meter.value = effectiveUsed;
    meter.setAttribute('aria-label', '有效输入容量占用');
    summary.append(label, meter);
  } else {
    label.append(el('span', 'token-stats-note', '有效输入容量未提供'));
    summary.append(label);
  }
  const estimatedUsed = accounting.used_tokens;
  const primaryRows = [
    ['已用输入', formatTokenCount(effectiveUsed)],
    ['有效输入容量（压缩口径）', formatTokenCount(accounting.input_capacity_tokens)],
  ];
  if (Number.isFinite(estimatedUsed) && estimatedUsed !== effectiveUsed) {
    primaryRows.push(['估算分类合计', formatTokenCount(estimatedUsed)]);
  }
  summary.append(tokenStatsRows(primaryRows, 'token-stats-primary'));
  const outputBudget = Number.isFinite(accounting.output_budget_tokens)
    ? accounting.output_budget_tokens : accounting.output_reservation_tokens;
  const safety = Number.isFinite(accounting.safety_margin_tokens)
    ? accounting.safety_margin_tokens : accounting.headroom_tokens;
  const rows = [
    ['模型窗口（仅展示口径）', formatTokenCount(accounting.context_window_tokens)],
    ['软压缩阈值', formatTokenCount(accounting.compact_at_tokens)],
    ['输出预算', formatTokenCount(outputBudget)],
    ['输出上限', formatTokenCount(accounting.output_limit_tokens)],
    ['安全余量', formatTokenCount(safety)],
    ['压缩预留', formatTokenCount(accounting.compaction_reserve_tokens)],
    ['压缩状态', fold ?? accounting.fold_state ?? '未提供'],
    ['统计方式', countKind ?? accounting.token_count_kind ?? '未提供'],
  ];
  return [summary, tokenStatsRows(rows)];
}

function tokenUsagePanel(usage) {
  const { session, goal } = telemetryProjection(deps.current);
  const parts = [];
  if (goal) {
    const budget = goal.budget;
    const limits = budget?.limits;
    const rows = [['Token', goal.tokens], ['费用', goal.cost]];
    if (Number.isFinite(budget?.duration_ms)) rows.push(['时长', deps.budgetDurationText(budget.duration_ms)]);
    if (limits?.max_model_tokens != null) rows.push(['Token 上限', formatTokenCount(limits.max_model_tokens)]);
    if (limits?.max_cost_usd_micros != null) rows.push(['费用上限', deps.budgetCostText(limits.max_cost_usd_micros)]);
    if (limits?.max_duration_ms != null) rows.push(['时长上限', deps.budgetDurationText(limits.max_duration_ms)]);
    parts.push(el('p', 'token-stats-note', '目标累计'), tokenStatsRows(rows));
  }
  parts.push(
    el('p', 'token-stats-note', '会话累计'),
    tokenStatsRows([['Token', session.tokens], ['费用', session.cost]]),
  );
  if (usage) parts.push(
    el('p', 'token-stats-note', '最近一次模型请求'),
    tokenStatsRows([
      ['输入', formatTokenCount(usage.input_tokens)],
      ['输出', formatTokenCount(usage.output_tokens)],
      ['缓存读（计入输入）', formatTokenCount(usage.cached_input_tokens)],
      ['推理（计入输出）', usage.reasoning_tokens == null ? '未上报' : formatTokenCount(usage.reasoning_tokens)],
    ]),
  );
  return parts;
}

function paintTokenStats(dialog) {
  if (dialog.dataset.owner !== deps.current?.session.id) { closeDialog(dialog, 'stale'); return; }
  const mode = dialog.dataset.section;
  for (const tab of dialog.querySelectorAll('[role="tab"]')) {
    const active = tab.dataset.section === mode;
    tab.setAttribute('aria-selected', String(active));
    tab.tabIndex = active ? 0 : -1;
  }
  const panel = dialog.querySelector('[role="tabpanel"]');
  panel.setAttribute('aria-labelledby', `token-stats-tab-${mode}`);
  panel.replaceChildren(...(mode === 'context' ? tokenContextPanel(deps.current.contextUsage) : tokenUsagePanel(deps.current.usage)));
}

function openTokenStats(section) {
  if (!deps.current) return;
  const existing = deps.$('token-stats-dialog');
  if (existing?.open) {
    if (existing.dataset.owner !== deps.current.session.id) closeDialog(existing, 'stale');
    else {
      existing.dataset.section = section;
      paintTokenStats(existing);
      deps.$(`token-stats-tab-${section}`).focus();
      return;
    }
  }
  const anchor = document.activeElement;
  const dialog = el('dialog', 'modal token-stats-dialog');
  dialog.id = 'token-stats-dialog';
  dialog.dataset.owner = deps.current.session.id;
  dialog.dataset.section = section;
  dialog.setAttribute('aria-labelledby', 'token-stats-title');
  const card = el('div', 'modal-card');
  const head = el('header', 'modal-head token-stats-head');
  const title = el('h2', undefined, '模型统计');
  title.id = 'token-stats-title';
  const close = iconButton('close', '关闭模型统计', { size: 16 });
  head.append(title, close);
  const tabs = el('div', 'token-stats-tabs');
  tabs.setAttribute('role', 'tablist');
  tabs.setAttribute('aria-label', '统计类型');
  const panel = el('section', 'token-stats-panel');
  panel.id = 'token-stats-panel';
  panel.setAttribute('role', 'tabpanel');
  panel.tabIndex = 0;
  const select = mode => {
    dialog.dataset.section = mode;
    paintTokenStats(dialog);
    panel.scrollTop = 0;
  };
  for (const [mode, label] of [['context', '上下文'], ['usage', 'Token 用量']]) {
    const tab = el('button', undefined, label);
    tab.type = 'button';
    tab.id = `token-stats-tab-${mode}`;
    tab.dataset.section = mode;
    tab.setAttribute('role', 'tab');
    tab.setAttribute('aria-controls', panel.id);
    tab.addEventListener('click', () => select(mode));
    tabs.append(tab);
  }
  card.append(head, tabs, panel);
  dialog.append(card);
  document.body.append(dialog);
  close.addEventListener('click', () => dialog.close());
  paintTokenStats(dialog);
  wireTabs(tabs);
  openDialog(dialog, {
    initialFocus: () => deps.$(`token-stats-tab-${section}`),
    returnFocus: () => (anchor?.isConnected ? anchor : null),
    removeOnClose: true,
  });
}

/** Read the runtime's structured health report. The event is the answer; a
 *  query that never answers rejects instead of showing invented health. */
const diagnosticRequests = new Map(); // query_id -> {resolve, reject, timer}
function requestDiagnostics() {
  const sessionId = deps.current?.session?.id;
  if (!sessionId) return Promise.reject(new Error('没有选中的会话'));
  const queryId = crypto.randomUUID();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      diagnosticRequests.delete(queryId);
      reject(new Error('15 秒内没有收到 Runtime 诊断结果'));
    }, 15000);
    diagnosticRequests.set(queryId, { resolve, reject, timer });
    deps.deliver({
      type: 'query_diagnostics',
      requester_session_id: sessionId,
      query_id: queryId,
      locale: 'zh',
    }).catch(error => {
      const pending = diagnosticRequests.get(queryId);
      if (pending) { clearTimeout(pending.timer); diagnosticRequests.delete(queryId); }
      reject(error);
    });
  });
}

const DIAGNOSTIC_STATUS_LABELS = {
  pass: '通过', warn: '警告', fail: '失败', unknown: '未知',
  not_checked: '未检查', not_applicable: '不适用',
};

function openDiagnosticsDialog(report) {
  const dialog = el('dialog', 'modal diagnostics-dialog');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '诊断'));
  const close = iconButton('close', '关闭诊断', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'diagnostics-body');
  const findings = Array.isArray(report?.findings) ? report.findings : [];
  if (!findings.length) body.append(el('p', 'settings-note', 'Runtime 没有返回诊断发现。'));
  for (const finding of findings) {
    const row = el('div', 'diagnostic-row');
    row.dataset.status = String(finding.status ?? 'unknown');
    const title = el('div', 'diagnostic-title');
    title.append(
      el('span', 'diagnostic-status', DIAGNOSTIC_STATUS_LABELS[finding.status] ?? String(finding.status ?? '未知')),
      el('span', 'diagnostic-id', [finding.id, finding.subject].filter(Boolean).join(' · ')),
      el('span', 'diagnostic-severity', ({ info: '信息', warning: '警告', error: '错误' })[finding.severity] ?? ''),
    );
    row.append(title);
    for (const line of finding.evidence ?? []) row.append(el('pre', 'diagnostic-evidence', line));
    body.append(row);
  }
  if (report?.generated_at) body.append(el('p', 'settings-note', `生成时间：${report.generated_at}`));
  card.append(head, body, el('div', 'modal-actions'));
  const actions = card.querySelector('.modal-actions');
  const done = el('button', 'button primary small', '关闭');
  done.type = 'button';
  actions.append(done);
  dialog.append(card);
  done.addEventListener('click', () => dialog.close());
  close.addEventListener('click', () => dialog.close());
  openDialog(dialog, { initialFocus: done, removeOnClose: true });
}

function openCheckpointDialog() {
  const checkpoints = deps.current?.session?.checkpoints ?? [];
  if (!checkpoints.length) { deps.composerError('当前会话没有可恢复的检查点'); return; }
  const dialog = el('dialog', 'modal checkpoint-dialog');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '恢复检查点'));
  const close = iconButton('close', '关闭检查点', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'checkpoint-list');
  body.append(el('p', 'settings-note', '恢复会截断此后的对话记录，并保留当前工作区文件。'));
  for (const checkpoint of [...checkpoints].reverse()) {
    const row = el('div', 'checkpoint-row');
    row.append(
      el('span', 'checkpoint-label', checkpoint.label || checkpoint.id),
      el('span', 'checkpoint-ordinal', `${checkpoint.ordinal} 条消息`),
    );
    const restore = el('button', 'button secondary small', '恢复');
    restore.type = 'button';
    restore.addEventListener('click', () => {
      closeDialog(dialog, 'confirm');
      deps.action(async () => {
        const ok = await confirmDialog({
          title: '恢复检查点',
          body: `将对话恢复到「${checkpoint.label || checkpoint.id}」。之后的对话记录会被截断，工作区文件不会被还原。`,
          confirm: '恢复', danger: true,
        });
        if (!ok) return;
        await deps.deliver({ type: 'restore_checkpoint', session_id: deps.current.session.id, checkpoint_id: checkpoint.id });
        await deps.refreshMetadata();
        deps.reloadHistory();
        toast('已请求恢复检查点', { tone: 'success', holdMs: 2400 });
      }, { onError: deps.composerError, clearGlobal: false });
    });
    row.append(restore);
    body.append(row);
  }
  card.append(head, body);
  dialog.append(card);
  close.addEventListener('click', () => dialog.close());
  openDialog(dialog, { removeOnClose: true });
}

async function openRecoveryDialog() {
  let calls = deps.current?.session?.interrupted_tool_calls ?? [];
  if (!calls.length) {
    // This view's snapshot can predate a rejection the runtime refused after
    // it was taken. The runtime is the authority for the gate, so ask it once
    // before telling the person there is nothing to confirm.
    await deps.refreshMetadata();
    calls = deps.current?.session?.interrupted_tool_calls ?? [];
  }
  if (!calls.length) { deps.composerError('当前没有需要确认的中断调用'); return; }
  const dialog = el('dialog', 'modal recovery-dialog');
  const card = el('div', 'modal-card');
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, '确认中断的调用'));
  const close = iconButton('close', '关闭恢复确认', { size: 16, tooltip: '关闭' });
  head.append(close);
  const body = el('div', 'recovery-body');
  body.append(el('p', 'settings-note', '这些调用在运行时崩溃时没有结果。确认表示你承认它们的结果未知；Runtime 之后才允许继续。'));
  for (const call of calls) {
    const row = el('div', 'recovery-row');
    row.append(
      el('code', 'recovery-tool', call.tool || '工具'),
      el('span', 'recovery-call', call.call_id),
      el('span', 'recovery-state', call.pending_approval ? '等待批准时中断' : String(call.state ?? 'unknown')),
    );
    body.append(row);
  }
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary small', '取消');
  cancel.type = 'button';
  const confirm = el('button', 'button danger small', '确认结果未知');
  confirm.type = 'button';
  actions.append(cancel, confirm);
  card.append(head, body, actions);
  dialog.append(card);
  document.body.append(dialog);
  cancel.addEventListener('click', () => dialog.close());
  close.addEventListener('click', () => dialog.close());
  confirm.addEventListener('click', () => {
    dialog.close();
    deps.action(async () => {
      await deps.deliver({ type: 'acknowledge_crash_window', session_id: deps.current.session.id });
      await deps.refreshMetadata();
      deps.reloadHistory();
      toast('已确认中断调用的结果未知', { tone: 'success', holdMs: 2600 });
    }, { onError: deps.composerError, clearGlobal: false });
  });
  openDialog(dialog, { removeOnClose: true });
}
  return {
    openImageLightbox,
    assistantTextNode,
    openSideParentPreview,
    openTurnUsage,
    observeLiveToolClock,
    toolContextMenu,
    renderToolDetails,
    fillExecutionBody,
    openConfirmedChanges,
    installConversationPlan,
    visiblePlanDetail,
    displayedConversationPlan,
    renderConversationPlan,
    turnDeliveryPanel,
    get transcriptWindow() { return transcriptWindow; },
    set transcriptWindow(nextValue) { transcriptWindow = nextValue; },
    get transcriptPlan() { return transcriptPlan; },
    set transcriptPlan(nextValue) { transcriptPlan = nextValue; },
    get transcriptPlanVersion() { return transcriptPlanVersion; },
    set transcriptPlanVersion(nextValue) { transcriptPlanVersion = nextValue; },
    get transcriptProgrammaticScrollTop() { return transcriptProgrammaticScrollTop; },
    set transcriptProgrammaticScrollTop(nextValue) { transcriptProgrammaticScrollTop = nextValue; },
    get transcriptFollowSmooth() { return transcriptFollowSmooth; },
    set transcriptFollowSmooth(nextValue) { transcriptFollowSmooth = nextValue; },
    get transcriptFindCache() { return transcriptFindCache; },
    set transcriptFindCache(nextValue) { transcriptFindCache = nextValue; },
    currentTranscriptOwner,
    resetTranscriptSurface,
    installTranscriptResizeObserver,
    estimateTranscriptBlock,
    measureTranscriptBlocks,
    scheduleTranscriptWindowPaint,
    onTranscriptSelectionChange,
    onConversationScroll,
    jumpToTranscriptBlockKey,
    scrollTranscriptRowIntoCenter,
    revealTranscriptMessage,
    restoreTranscriptScrollPosition,
    renderConversation,
    activityPill,
    usagePill,
    tokenStatsRows,
    paintTokenStats,
    openTokenStats,
    get diagnosticRequests() { return diagnosticRequests; },
    requestDiagnostics,
    openDiagnosticsDialog,
    openCheckpointDialog,
    openRecoveryDialog,
    refreshMountedToolTitles,
  };
}
