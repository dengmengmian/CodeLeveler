// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: review.
// Factory with explicit live-binding accessors passed through `deps`.
import { connectionUsable } from './connection-state.mjs';
import { renderMarkdown } from './markdown.mjs';
import { modelLabel } from './presentation.mjs';
import { sessionModelState } from './state.mjs';
import { el, iconButton, toast, openDialog, closeDialog } from './ui.mjs';
import {
  REVIEW_FOCUS_MAX_BYTES, reviewFocusBytes, reviewStatusView, reviewScopeText, reviewScopeDetail, reviewCardModel, reviewScopeOptions,
  recommendedScopeOption, reviewScopeFromSelection, reviewRequest, reviewEntryState, reviewReportView,
} from './review.mjs';
export function createReviewModule(deps) {
/* ----------------------------------------------------------------- review */
// Manual review is a user action, never an automatic one. This section only
// forwards the person's explicit choice to the runtime, paints the runtime's
// own facts, and opens the durable report. It never decides that a review is
// warranted, never infers a verdict from prose and never substitutes a local
// state for the runtime's.

// The scope facts a bare `/review` picker offers. Read-only and unfetched;
// unknown Git state stays unknown instead of being drawn as "clean".
let reviewFacts = null; // {owner, id, status:'pending'|'confirmed'|'unknown', facts, error, timer}
let reviewDraft = null; // {owner, selection, focus, rev, base, pathsText, error}
let reviewSubmitting = false;
let reviewHistoryQueryId = null;
const reviewReportQueries = new Map(); // query_id -> {owner, reviewId, timer}
const REVIEW_QUERY_TIMEOUT_MS = 20000;

function reviewCardById(id) {
  return (deps.current?.reviews ?? []).find(review => review.id === id) ?? null;
}

// The entry is the ONE review action in the workbench. It is enabled only when
// the runtime can actually accept one; the runtime refuses a running turn on
// its own and that refusal is shown verbatim if this projection is stale.
function reviewEntry() {
  return reviewEntryState({
    session: deps.current?.session ?? null,
    status: deps.current?.status ?? null,
    uncertain: deps.uncertain,
    submitting: reviewSubmitting,
  });
}

function openReviewDialog({ focus = '' } = {}) {
  if (!deps.current?.session?.id) { deps.composerError('请先选择或新建会话'); return; }
  if (deps.uncertain) { deps.composerError('上一个操作结果未知，请先刷新确认'); return; }
  closeReviewDialog();
  reviewDraft = {
    owner: deps.current.session.id,
    selection: null,
    focus,
    rev: '',
    base: null,
    pathsText: '',
    error: null,
  };
  const dialog = el('dialog', 'modal review-dialog');
  dialog.id = 'review-dialog';
  dialog.setAttribute('aria-labelledby', 'review-title');
  dialog.setAttribute('aria-describedby', 'review-intro');
  const card = el('div', 'modal-card');
  const head = el('header', 'modal-head review-dialog-head');
  const title = el('h2', undefined, '发起审查');
  title.id = 'review-title';
  const intro = el('p', undefined, '以只读方式检查所选范围，生成包含问题和证据的报告。');
  intro.id = 'review-intro';
  const close = iconButton('close', '关闭审查对话框', { size: 16, tooltip: '关闭' });
  head.append(title, close, intro);
  const body = el('div', 'review-dialog-body');
  const footer = el('footer', 'review-dialog-footer');
  card.append(head, body, footer);
  dialog.append(card);
  document.body.append(dialog);
  close.addEventListener('click', closeReviewDialog);
  openDialog(dialog, {
    removeOnClose: true,
    onClose: () => {
      if (reviewFacts?.timer) clearTimeout(reviewFacts.timer);
      reviewFacts = null;
      reviewDraft = null;
    },
  });
  requestReviewFacts();
}

function closeReviewDialog() {
  const dialog = deps.$('review-dialog');
  if (!dialog) return;
  if (closeDialog(dialog, 'cancel')) return;
  if (reviewFacts?.timer) clearTimeout(reviewFacts.timer);
  reviewFacts = null;
  reviewDraft = null;
  dialog.close();
  dialog.remove();
}

function reviewDraftAlive() {
  return !!reviewDraft && reviewDraft.owner === deps.current?.session?.id;
}

function paintReviewDialog() {
  const dialog = deps.$('review-dialog');
  if (!dialog || !reviewDraft) return;
  const body = dialog.querySelector('.review-dialog-body');
  const footer = dialog.querySelector('.review-dialog-footer');
  const draft = reviewDraft;
  const active = document.activeElement;
  const focusId = dialog.contains(active) ? active?.id : null;
  const activeScope = active?.matches('input[name="review-scope"]') ? active.value : null;
  const scrollTop = body.scrollTop;
  const showFacts = body.querySelector('.review-facts-detail')?.open ?? false;
  body.replaceChildren();
  footer.replaceChildren();

  const facts = reviewFacts;
  if (facts?.status === 'pending') {
    const loadingStatus = el('p', 'review-facts-status', '正在读取仓库状态…');
    loadingStatus.setAttribute('role', 'status');
    body.append(loadingStatus);
  } else if (facts?.status !== 'confirmed' || !facts.facts) {
    const factsError = el('p', 'review-dialog-error', facts?.error ?? '未能读取审查对象状态。');
    factsError.setAttribute('role', 'alert');
    body.append(factsError);
  } else {
    const { workspace, git, branch, upstream, ahead, detail } = facts.facts;
    const summary = el('ul', 'review-facts');
    summary.append(el('li', undefined, workspace ? '工作区可读取' : '工作区不可读取'));
    summary.append(el('li', undefined, git ? `分支 ${branch ?? '（游离 HEAD）'}` : 'Git 不可用'));
    if (upstream) summary.append(el('li', undefined, `上游 ${upstream} · 领先 ${ahead} 个提交`));
    const repository = el('div', 'review-repository');
    repository.append(summary);
    if (detail) {
      const disclosure = el('details', 'review-facts-detail');
      disclosure.open = showFacts;
      disclosure.append(el('summary', undefined, '仓库详情'), el('p', undefined, detail));
      repository.append(disclosure);
    }
    body.append(repository);
  }

  const options = reviewScopeOptions(facts?.facts ?? {});
  const recommended = recommendedScopeOption(options);
  if (!draft.selection) draft.selection = recommended ?? options.find(option => option.enabled)?.id ?? null;
  const selected = options.find(option => option.id === draft.selection && option.enabled);
  // The runtime's default branch scope already identifies a usable base.
  if (selected?.id === 'branch') draft.base ??= selected.scope.base;
  const group = el('div', 'review-options');
  group.setAttribute('role', 'radiogroup');
  group.setAttribute('aria-label', '审查范围');
  let section;
  let rows;
  for (const option of options) {
    if (option.group !== section) {
      section = option.group;
      const column = el('section', 'review-option-group');
      column.append(el('h3', undefined, section));
      rows = el('div', 'review-option-list');
      column.append(rows);
      group.append(column);
    }
    const row = el('label', 'review-option');
    row.dataset.scope = option.id;
    row.dataset.enabled = String(option.enabled);
    row.dataset.selected = String(option.id === draft.selection);
    const radio = el('input');
    radio.type = 'radio';
    radio.name = 'review-scope';
    radio.value = option.id;
    radio.checked = option.id === draft.selection;
    radio.disabled = !option.enabled || reviewSubmitting;
    radio.addEventListener('change', () => {
      if (!option.enabled) return;
      draft.selection = option.id;
      draft.error = null;
      paintReviewDialog();
    });
    const copy = el('span', 'review-option-copy');
    const title = el('span', 'review-option-label');
    const label = el('span', undefined, option.label);
    label.id = `review-scope-label-${option.id}`;
    const desc = el('span', 'review-option-desc',
      facts?.status === 'confirmed' && !option.enabled ? option.reason : option.description);
    desc.id = `review-scope-desc-${option.id}`;
    radio.setAttribute('aria-labelledby', label.id);
    radio.setAttribute('aria-describedby', desc.id);
    title.append(label);
    if (option.recommended) title.append(el('span', 'review-chip', '推荐'));
    copy.append(title, desc);
    row.append(radio, copy);
    rows.append(row);
  }
  body.append(group);

  const error = el('p', 'review-dialog-error', draft.error ?? '');
  error.setAttribute('role', 'alert');
  error.hidden = !draft.error;
  const clearError = () => {
    draft.error = null;
    error.hidden = true;
  };
  if (['commit', 'branch', 'paths'].includes(selected?.id)) {
    const paths = selected.id === 'paths';
    const commit = selected.id === 'commit';
    const key = paths ? 'pathsText' : commit ? 'rev' : 'base';
    const field = el('div', 'review-field');
    const label = el('label', undefined, paths ? '路径（逗号或换行分隔）' : commit ? '提交引用' : '比较基线');
    const input = el(paths ? 'textarea' : 'input', 'review-input');
    if (paths) input.rows = 2;
    else input.type = 'text';
    input.id = paths ? 'review-paths' : commit ? 'review-rev' : 'review-base';
    label.htmlFor = input.id;
    input.placeholder = paths ? '例如 src/lib.rs, products/codeleveler/leveler-app/src' : commit ? '例如 HEAD~1 或完整 SHA' : '例如 origin/main';
    input.value = draft[key];
    const detail = el('p', 'review-field-note', reviewScopeDetail(selected.scope));
    detail.id = 'review-scope-detail';
    input.setAttribute('aria-describedby', detail.id);
    input.addEventListener('input', () => {
      draft[key] = input.value;
      clearError();
    });
    field.append(label, input, detail);
    body.append(field);
  }

  const focusField = el('div', 'review-field');
  const focusLabel = el('label', undefined, '审查重点（可选）');
  const focus = el('textarea', 'review-input');
  focus.id = 'review-focus';
  focus.rows = 2;
  focus.placeholder = '例如，重点检查错误处理和边界条件';
  focus.value = draft.focus;
  focusLabel.setAttribute('for', 'review-focus');
  const counter = el('span', 'review-focus-count');
  counter.id = 'review-focus-count';
  focus.setAttribute('aria-describedby', counter.id);
  const paintCounter = () => {
    const size = reviewFocusBytes(focus.value);
    counter.textContent = `${size} / ${REVIEW_FOCUS_MAX_BYTES} 字节`;
    counter.dataset.over = String(size > REVIEW_FOCUS_MAX_BYTES);
  };
  paintCounter();
  focus.addEventListener('input', () => {
    draft.focus = focus.value;
    clearError();
    paintCounter();
    submit.disabled = submitDisabled();
  });
  focusField.append(focusLabel, focus, counter);
  body.append(focusField);

  const submitDisabled = () => reviewSubmitting
    || !selected
    || facts?.status !== 'confirmed'
    || reviewFocusBytes(draft.focus) > REVIEW_FOCUS_MAX_BYTES
    || !!reviewEntry().reason;
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  cancel.addEventListener('click', closeReviewDialog);
  const submit = el('button', 'button primary', reviewSubmitting ? '正在提交…' : '开始审查');
  submit.type = 'button';
  submit.id = 'review-submit';
  submit.disabled = submitDisabled();
  submit.addEventListener('click', () => { void submitReview(); });
  const actions = el('div', 'modal-actions');
  actions.append(cancel, submit);
  // A review is a new run: it uses the session's COMMITTED model, not the
  // one a live turn happens to still be finishing on.
  const sessionModel = deps.current ? sessionModelState(deps.current.session).configured : null;
  const model = [sessionModel?.provider, modelLabel(sessionModel)].filter(Boolean).join('/') || '当前会话的模型';
  const controls = el('div', 'review-dialog-controls');
  controls.append(el('p', 'review-model-note', `会调用 ${model}`), actions);
  footer.append(error, controls);
  body.scrollTop = scrollTop;
  const restoreFocus = focusId ? document.getElementById(focusId)
    : activeScope ? [...group.querySelectorAll('input')].find(input => input.value === activeScope)
      : null;
  restoreFocus?.focus({ preventScroll: true });
}

function requestReviewFacts() {
  if (!reviewDraft) return;
  const owner = reviewDraft.owner;
  const id = crypto.randomUUID();
  reviewFacts = { owner, id, status: 'pending', facts: null, error: null, timer: null };
  reviewFacts.timer = setTimeout(() => {
    if (reviewFacts?.id !== id) return;
    reviewFacts = { ...reviewFacts, status: 'unknown', timer: null, error: '20 秒内未收到仓库状态；请关闭后重试。' };
    paintReviewDialog();
  }, REVIEW_QUERY_TIMEOUT_MS);
  paintReviewDialog();
  deps.deliver({ type: 'query_review_scopes', session_id: owner, query_id: id })
    .catch(error => {
      if (reviewFacts?.id !== id) return;
      if (reviewFacts.timer) clearTimeout(reviewFacts.timer);
      reviewFacts = { ...reviewFacts, status: 'unknown', timer: null, error: `无法确认仓库状态：${error.message}` };
      paintReviewDialog();
    });
}

async function submitReview() {
  const draft = reviewDraft;
  if (!draft || reviewSubmitting) return;
  if (!reviewDraftAlive()) { draft.error = '会话已切换，请重新发起审查'; paintReviewDialog(); return; }
  let scope;
  try {
    if (!draft.selection) throw new Error('请选择审查对象');
    scope = reviewScopeFromSelection({
      kind: draft.selection, rev: draft.rev, base: draft.base, pathsText: draft.pathsText,
    });
  } catch (error) {
    draft.error = error.message;
    paintReviewDialog();
    return;
  }
  const command = reviewRequest({ sessionId: draft.owner, focus: draft.focus, scope });
  reviewSubmitting = true;
  draft.error = null;
  paintReviewDialog();
  try {
    // Success means the runtime accepted the command. The card is painted only
    // from the runtime's own ReviewStarted event, never from this answer.
    await deps.deliver(command);
    if (reviewDraft === draft) closeReviewDialog();
  } catch (error) {
    draft.error = error.message;
  } finally {
    reviewSubmitting = false;
    paintReviewDialog();
  }
}

function requestCancelReview(reviewId) {
  const owner = deps.current?.session?.id;
  if (!owner) return;
  deps.action(async () => {
    await deps.deliver({ type: 'cancel_review', session_id: owner, review_id: reviewId });
    // The card keeps saying 审查中 until the runtime settles it. Cancellation
    // is a request; the terminal is the runtime's.
    toast('已请求取消审查；状态以 Runtime 的终态为准', { tone: 'info', holdMs: 2600 });
  }, { onError: deps.composerError, clearGlobal: false });
}

function openReviewReport(reviewId) {
  const card = reviewCardById(reviewId);
  const model = card ? reviewCardModel(card.summary) : null;
  // Two reports can be open at once; the tab names the object it is about so
  // they stay distinguishable.
  const tab = deps.openRightbarTab('review', {
    reviewId,
    title: model ? `审查 · ${model.scopeLabel}` : '审查报告',
    focus: card?.summary?.scope ? reviewScopeText(card.summary.scope) : null,
  });
  ensureReviewReport(reviewId);
  return tab;
}

function ensureReviewReport(reviewId) {
  const owner = deps.current?.session?.id;
  const card = reviewCardById(reviewId);
  if (!owner || !card) return;
  if (!reviewStatusView(card.summary?.status).settled) return;
  if (card.report) return;
  if ([...reviewReportQueries.values()].some(item => item.reviewId === reviewId && item.owner === owner)) return;
  const queryId = crypto.randomUUID();
  const entry = { owner, reviewId, timer: null };
  entry.timer = setTimeout(() => {
    if (reviewReportQueries.get(queryId) !== entry) return;
    reviewReportQueries.delete(queryId);
    if (deps.rightbarOpen) deps.renderRightbar();
  }, REVIEW_QUERY_TIMEOUT_MS);
  reviewReportQueries.set(queryId, entry);
  deps.deliver({ type: 'query_review_report', session_id: owner, review_id: reviewId, query_id: queryId })
    .catch(() => {
      if (reviewReportQueries.get(queryId) !== entry) return;
      clearTimeout(entry.timer);
      reviewReportQueries.delete(queryId);
      if (deps.rightbarOpen) deps.renderRightbar();
    });
}

// On open and on replace, read this session's durable review list. The
// conversation replay already places settled reviews; the list is the index
// that also carries a row whose conversation notice never reached this client.
function requestReviews() {
  const owner = deps.current?.session?.id;
  if (!owner) return;
  const queryId = crypto.randomUUID();
  reviewHistoryQueryId = queryId;
  deps.deliver({ type: 'list_reviews', session_id: owner, query_id: queryId })
    .catch(() => {
      if (reviewHistoryQueryId === queryId) reviewHistoryQueryId = null;
      /* the conversation replay and reconnect remain available */
    });
}

function paintReviewEntry() {
  const button = deps.$('review-entry');
  if (!button) return;
  const state = reviewEntry();
  button.disabled = state.enabled ? (deps.loading || !connectionUsable(deps.connectionState)) : true;
  button.dataset.tooltip = state.reason ?? '发起审查';
}

function reviewCardNode(existing, item) {
  const review = item.review;
  const model = reviewCardModel(review.summary, review.live);
  const key = `review:${model.id}`;
  let node = existing.get(key);
  if (!node) {
    node = el('article', 'review-card');
    node.dataset.key = key;
    node.dataset.reviewId = model.id;
    node.append(
      el('header', 'review-card-head'),
      el('div', 'review-card-body'),
      el('footer', 'review-card-actions'),
    );
  }
  node.dataset.status = review.summary?.status ?? 'unknown';
  node.dataset.tone = model.status.tone;
  const signature = JSON.stringify([
    review.summary?.status, review.summary?.conclusion, review.summary?.counts,
    review.summary?.finished_at, review.summary?.failure, review.summary?.stop_detail,
    review.summary?.object_changed, review.summary?.modified_source, review.summary?.report_stale,
    review.summary?.report_source, review.live, model.hasFormalReport,
  ]);
  if (node.dataset.signature === signature) return node;
  node.dataset.signature = signature;

  const head = node.querySelector('.review-card-head');
  head.replaceChildren();
  const state = el('span', `review-state tone-${model.status.tone}`, model.status.label);
  const title = el('span', 'review-card-title', `审查 · ${model.scopeText}`);
  head.append(state, title);
  if (model.model) head.append(el('span', 'review-card-model', model.model));
  if (model.canCancel) {
    const cancel = el('button', 'button secondary small', '取消审查');
    cancel.type = 'button';
    cancel.addEventListener('click', event => {
      event.stopPropagation();
      cancel.disabled = true;
      requestCancelReview(model.id);
    });
    head.append(cancel);
  }

  const body = node.querySelector('.review-card-body');
  body.replaceChildren();
  if (model.focus) body.append(el('p', 'review-card-focus', model.focus));
  const facts = el('div', 'review-card-facts');
  if (model.conclusion) {
    const chip = el('span', `review-chip tone-${model.conclusion.tone}`, model.conclusion.label);
    facts.append(chip);
    if (model.conclusion.tone !== 'ok') facts.append(el('span', 'review-card-note', model.conclusion.note));
  } else if (model.status.settled) {
    facts.append(el('span', 'review-card-note', '审查者没有声明总体结论；这不等于没有问题。'));
  }
  // A running review has no settled counts and no settled usage: the summary's
  // zeros are "not recorded yet", not "nothing found" or "cost nothing". The
  // live line carries the reviewer's real progress; the totals appear only
  // when the durable terminal exists.
  if (model.status.settled) facts.append(el('span', 'review-card-counts', model.countsText));
  body.append(facts);
  if (model.live) {
    const live = [];
    if (model.live.tool) live.push(`最近工具 ${model.live.tool}`);
    if (model.live.elapsedMs) live.push(`已用时 ${Math.round(model.live.elapsedMs / 1000)}s`);
    if (model.live.inputTokens || model.live.outputTokens) live.push(`输入 ${model.live.inputTokens} · 输出 ${model.live.outputTokens}`);
    if (model.live.active === false && !live.length) live.push('等待 Runtime 更新');
    body.append(el('div', 'review-card-live', live.join(' · ')));
  }
  if (model.failure) body.append(el('div', 'review-card-failure', `失败原因：${model.failure}`));
  else if (model.stopDetail) body.append(el('div', 'review-card-failure', `中止原因：${model.stopDetail}`));
  const notices = [];
  if (model.objectChanged) notices.push('审查期间审查对象发生了变化；报告描述的是变化前的对象。');
  if (model.modifiedSource) notices.push('审查者修改了工作区文件，违反了只读约定；请核对这些改动。');
  if (model.reportStale) notices.push('提交的报告没有覆盖最新证据。');
  if (model.status.settled && !model.hasFormalReport) notices.push('审查者没有提交正式报告；卡片只反映执行状态与已记录的问题。');
  if (notices.length) body.append(el('div', 'review-card-notice', notices.join(' ')));
  if (!model.status.settled && model.status.tone !== 'muted') {
    body.append(el('div', 'review-card-note', '审查运行期间不开放结果；终态到达前不会显示“已完成”。'));
  }

  const actions = node.querySelector('.review-card-actions');
  actions.replaceChildren();
  if (model.status.settled) {
    const open = el('button', 'button secondary small', '查看报告');
    open.type = 'button';
    open.addEventListener('click', event => { event.stopPropagation(); openReviewReport(model.id); });
    actions.append(open);
  } else if (model.usageText && model.live && (model.live.inputTokens || model.live.outputTokens)) {
    // Interim spend is a live fact; it is never presented as the settlement's
    // accounting.
    actions.append(el('span', 'review-card-usage', `本刻用量 ${model.live.inputTokens} / ${model.live.outputTokens}`));
  }
  node.addEventListener('click', event => {
    if (event.target.closest('button')) return;
    if (reviewStatusView(review.summary?.status).settled) openReviewReport(model.id);
  }, { once: false });
  return node;
}

function reviewDetailView(tab) {
  const view = el('div', 'review-report');
  const card = reviewCardById(tab.reviewId);
  if (!card) {
    view.append(el('div', 'right-empty', '找不到这次审查的持久化记录。'));
    return view;
  }
  const report = card.report ? reviewReportView(card.report) : null;
  const model = reviewCardModel(card.summary, card.live);
  const header = el('div', 'review-report-head');
  header.append(
    el('span', `review-state tone-${model.status.tone}`, model.status.label),
    el('span', 'review-report-title', `审查 · ${model.scopeText}`),
  );
  if (model.canCancel) {
    const cancel = el('button', 'button secondary small', '取消审查');
    cancel.type = 'button';
    cancel.addEventListener('click', () => { cancel.disabled = true; requestCancelReview(model.id); });
    header.append(cancel);
  }
  view.append(header);
  const meta = el('div', 'provider-facts');
  const fact = (label, value) => {
    const row = el('div', 'provider-fact');
    row.append(el('span', undefined, label), el('span', undefined, value));
    meta.append(row);
  };
  if (model.focus) fact('审查重点', model.focus);
  fact('状态', model.status.label);
  if (model.conclusion) fact('结论', model.conclusion.label);
  // Counts and spend are settlement facts. While the review runs, the live
  // progress below is the only truthful reading.
  if (model.status.settled) {
    fact('问题统计', model.countsText);
    if (model.usageText) fact('用量', model.usageText);
  }
  if (model.model) fact('模型', model.model);
  if (model.createdAt) fact('发起时间', `${model.createdAt}${model.finishedAt ? ` → ${model.finishedAt}` : ''}`);
  fact('审查 ID', model.id);
  view.append(meta);
  if (model.failure) view.append(el('div', 'review-card-failure', `失败原因：${model.failure}`));
  else if (model.stopDetail) view.append(el('div', 'review-card-failure', `中止原因：${model.stopDetail}`));

  if (!model.status.settled) {
    if (model.live) {
      const live = [];
      if (model.live.tool) live.push(`最近工具 ${model.live.tool}`);
      if (model.live.elapsedMs) live.push(`已用时 ${Math.round(model.live.elapsedMs / 1000)}s`);
      if (model.live.inputTokens || model.live.outputTokens) live.push(`输入 ${model.live.inputTokens} · 输出 ${model.live.outputTokens}`);
      if (live.length) view.append(el('div', 'review-report-status', live.join(' · ')));
    }
    view.append(el('div', 'review-report-status', '审查仍在进行；结果以 Runtime 的终态为准。'));
    return view;
  }
  if (!report) {
    view.append(el('div', 'review-report-status', '正在读取持久化报告…'));
    ensureReviewReport(model.id);
    return view;
  }

  const object = el('section', 'review-report-section');
  object.append(el('h3', undefined, '审查对象'));
  const objectFacts = el('div', 'provider-facts');
  const objectFact = (label, value) => {
    const row = el('div', 'provider-fact');
    row.append(el('span', undefined, label), el('span', undefined, value));
    objectFacts.append(row);
  };
  if (report.object.workspace) objectFact('工作区', report.object.workspace);
  if (report.object.head) objectFact('HEAD', report.object.head.slice(0, 12));
  objectFact('工作区状态', report.object.dirty ? '有未提交变更' : '无未提交变更');
  if (report.object.revision) objectFact('固定版本', report.object.revision);
  if (report.object.files.length) objectFact('文件', `${report.object.files.length} 个${report.object.untracked.length ? `（未跟踪 ${report.object.untracked.length}）` : ''}`);
  if (report.object.capturedAt) objectFact('采集时间', report.object.capturedAt);
  object.append(objectFacts);
  view.append(object);

  const verdict = el('section', 'review-report-section');
  verdict.append(el('h3', undefined, '总体结论'));
  if (report.conclusion) {
    verdict.append(el('span', `review-chip tone-${report.conclusion.tone}`, report.conclusion.label));
    verdict.append(el('p', 'settings-note', report.conclusion.note));
  } else {
    verdict.append(el('p', 'settings-note', '审查者没有声明总体结论；这不等于没有问题。'));
  }
  view.append(verdict);

  const coverage = el('section', 'review-report-section');
  coverage.append(el('h3', undefined, '覆盖情况'));
  if (!report.coverage.length) coverage.append(el('p', 'settings-note', '审查者没有声明覆盖情况；未声明的维度不代表已审查。'));
  else {
    const list = el('div', 'review-coverage');
    for (const item of report.coverage) {
      const row = el('div', 'review-coverage-row');
      row.dataset.tone = item.tone;
      row.append(el('span', 'review-coverage-dim', item.dimension), el('span', `review-chip tone-${item.tone}`, item.status));
      if (item.scope) row.append(el('span', 'review-coverage-note', item.scope));
      if (item.evidenceRefs.length) row.append(el('span', 'review-coverage-note', `证据：${item.evidenceRefs.join('、')}`));
      if (item.limitations) row.append(el('span', 'review-coverage-note', item.limitations));
      list.append(row);
    }
    coverage.append(list);
  }
  view.append(coverage);

  if (report.limitations.length) {
    const limitations = el('section', 'review-report-section');
    limitations.append(el('h3', undefined, '限制与未验证内容'));
    for (const item of report.limitations) {
      limitations.append(el('div', 'review-limitation', `[${item.source}/${item.kind}] ${item.detail}`));
    }
    view.append(limitations);
  }

  const findings = el('section', 'review-report-section');
  findings.append(el('h3', undefined, `正式问题（${report.formal.length}）`));
  if (!report.formal.length) {
    const hasOther = report.decided.length || report.observations.length || report.suggestions.length;
    findings.append(el('p', 'settings-note',
      hasOther ? '没有正式问题；观察、建议与候选见下方。' : '审查者没有记录正式问题。这不代表项目已被证明正确或安全。'));
  }
  for (const finding of report.formal) findings.append(reviewFindingNode(finding));
  view.append(findings);

  if (report.observations.length) {
    const notes = el('section', 'review-report-section');
    notes.append(el('h3', undefined, `观察与风险（${report.observations.length}）`));
    for (const finding of report.observations) notes.append(reviewFindingNode(finding));
    view.append(notes);
  }
  if (report.suggestions.length) {
    const notes = el('section', 'review-report-section');
    notes.append(el('h3', undefined, `可选建议（${report.suggestions.length}）`));
    for (const finding of report.suggestions) notes.append(reviewFindingNode(finding));
    view.append(notes);
  }

  if (report.decided.length) {
    const decided = el('section', 'review-report-section');
    decided.append(el('h3', undefined, `候选与已处置（${report.decided.length}）`));
    for (const finding of report.decided) decided.append(reviewFindingNode(finding));
    view.append(decided);
  }

  const narrative = el('section', 'review-report-section');
  narrative.append(el('h3', undefined, '审查报告正文'));
  if (report.reportText.trim()) {
    const markdown = el('div', 'markdown review-report-markdown');
    renderMarkdown(markdown, report.reportText, { onLink: deps.openMessageLink });
    narrative.append(markdown);
  } else if (report.finalMessage.trim()) {
    narrative.append(el('p', 'settings-note', '审查者没有提交正式报告正文；以下是它的最后一条消息，仅作为说明。'));
    narrative.append(el('pre', 'review-final-message', report.finalMessage));
  } else narrative.append(el('p', 'settings-note', '审查者没有提交报告正文。'));
  view.append(narrative);
  return view;
}

function reviewFindingNode(finding) {
  const node = el('article', 'review-finding');
  node.dataset.severity = finding.severity?.tone === 'danger' ? 'high' : finding.severity?.tone === 'warn' ? 'medium' : 'low';
  const head = el('div', 'review-finding-head');
  head.append(el('span', 'review-finding-title', finding.title));
  if (finding.severity) head.append(el('span', `review-chip tone-${finding.severity.tone}`, finding.severity.label));
  if (finding.dimension) head.append(el('span', 'review-chip tone-muted', finding.dimension));
  if (finding.confidence) head.append(el('span', 'review-chip tone-muted', finding.confidence));
  if (finding.disposition && finding.disposition !== 'adopted') head.append(el('span', 'review-chip tone-muted', finding.dispositionLabel));
  node.append(head);
  if (finding.file) {
    const location = el('button', 'review-finding-location');
    location.type = 'button';
    const suffix = finding.line ? `:${finding.line}` : '';
    location.textContent = `${finding.file}${suffix}`;
    location.dataset.tooltip = '在文件预览中打开';
    location.addEventListener('click', () => deps.openPreviewForPath(finding.file, null, { line: finding.line ?? null }));
    node.append(location);
  } else if (finding.symbol) {
    node.append(el('div', 'review-finding-location', finding.symbol));
  }
  const detail = (label, value) => {
    if (!value) return;
    const row = el('div', 'review-finding-row');
    row.append(el('span', 'review-finding-label', label), el('span', undefined, value));
    node.append(row);
  };
  detail('问题', finding.summary !== finding.title ? finding.summary : '');
  detail('触发条件 / 证据', finding.evidence);
  detail('影响', finding.impact);
  detail('修复建议', finding.recommendation);
  detail('处置理由', finding.dispositionReason);
  detail('重复于', finding.duplicateOf);
  if (finding.reproduced) node.append(el('div', 'review-finding-reproduced', '审查者声明已复现'));
  return node;
}
  return {
    get reviewFacts() { return reviewFacts; },
    set reviewFacts(nextValue) { reviewFacts = nextValue; },
    get reviewHistoryQueryId() { return reviewHistoryQueryId; },
    set reviewHistoryQueryId(nextValue) { reviewHistoryQueryId = nextValue; },
    get reviewReportQueries() { return reviewReportQueries; },
    reviewEntry,
    openReviewDialog,
    paintReviewDialog,
    requestReviews,
    paintReviewEntry,
    reviewCardNode,
    reviewDetailView,
  };
}