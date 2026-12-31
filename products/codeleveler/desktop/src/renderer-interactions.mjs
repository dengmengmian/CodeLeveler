// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: interactions.
// Factory with explicit live-binding accessors passed through `deps`.
import { planConfirmationText, planApprovalKey } from './presentation.mjs';
import { approvalDecisions, clarificationAnswer } from './state.mjs';
import { approvalPresentation } from './tool-presentation.mjs';
import { el, iconNode, toast } from './ui.mjs';
export function createInteractionsModule(deps) {
/* ----------------------------------------------------------- interactions */

function shortDigest(value) {
  const text = String(value ?? '');
  const body = text.startsWith('sha256:') ? text.slice(7) : text;
  return body.length > 12 ? `${body.slice(0, 12)}…` : body;
}

function renderInteractions() {
  const host = deps.$('takeover');
  const cards = [];
  if (deps.uncertain) {
    const confirming = deps.deliveryConfirming === deps.uncertain.command_id;
    const card = el('div', 'interaction-card retry-card');
    card.append(el('h3', undefined, confirming ? '正在确认发送结果' : '发送结果未知'));
    card.append(el('p', undefined, confirming
      ? 'Runtime 可能已经接收此操作；正在用同一 command_id 向 Runtime 核对回执，不会重复执行。'
      : 'Runtime 可能已经接收此操作。重试将复用同一 command_id，避免重复执行。'));
    const actions = el('div', 'interaction-actions');
    const retry = el('button', 'button primary', confirming ? '正在确认…' : '重试原操作');
    retry.disabled = deps.loading || confirming;
    retry.addEventListener('click', () => deps.action(async () => { await deps.deliver(deps.uncertain.command, deps.uncertain); await deps.refreshSnapshot(); }));
    actions.append(retry);
    card.append(actions);
    cards.push(card);
  }
  const planAxis = (deps.current?.session.collaboration ?? 'chat') === 'plan';
  const planKey = planAxis && deps.current?.plan?.steps?.length
    ? `${deps.current.session.id}:${planApprovalKey(deps.current.plan)}` : '';
  if (planKey && !['running', 'waiting_user'].includes(deps.current.status)
    && !deps.dismissedPlanApprovals.has(planKey)) {
    const card = el('div', 'interaction-card plan-approval-card');
    card.dataset.planApproval = planKey;
    card.append(el('h3', undefined, '确认实施计划'));
    card.append(el('p', undefined, `当前计划包含 ${deps.current.plan.steps.length} 个步骤。批准后 Runtime 会将会话切换到对话模式并开始实施；拒绝后仍停留在计划模式。`));
    const actions = el('div', 'interaction-actions');
    const approve = el('button', 'button primary', '批准实施');
    const reject = el('button', 'button secondary', '拒绝实施');
    approve.disabled = deps.loading;
    reject.disabled = deps.loading;
    approve.addEventListener('click', () => deps.action(async () => {
      for (const item of actions.querySelectorAll('button')) item.disabled = true;
      await deps.deliver({ type: 'confirm_plan', session_id: deps.current.session.id, content: planConfirmationText(deps.current.plan) });
      await deps.refreshMetadata();
      await deps.refreshSnapshot();
    }));
    reject.addEventListener('click', () => {
      deps.dismissedPlanApprovals.add(planKey);
      toast('已拒绝实施，会话保持在计划模式', { tone: 'info', holdMs: 2600 });
      renderInteractions();
    });
    actions.append(approve, reject);
    card.append(actions);
    cards.push(card);
  }
  for (const request of deps.current?.approvals ?? []) {
    const sessionId = deps.current.session.id;
    const approval = approvalPresentation(request);
    const card = el('div', 'interaction-card approval-card');
    if (typeof request.id === 'string') card.dataset.requestId = request.id;
    card.append(el('h3', undefined, '等待审批'));
    if (approval.toolLabel) card.append(el('div', 'approval-tool', approval.toolLabel));
    if (approval.summary) card.append(el('p', 'approval-summary', approval.summary));
    if (approval.command) card.append(el('div', 'interaction-command', approval.command));
    if (approval.scope) card.append(el('p', 'interaction-scope', `授权范围：${approval.scope}`));
    if (approval.risks.length) {
      card.append(el('p', 'interaction-risk-label', '风险'));
      const risks = el('ul', 'interaction-risks');
      for (const risk of approval.risks) risks.append(el('li', undefined, risk));
      card.append(risks);
    }
    if (approval.technical) {
      const details = el('details', 'interaction-details approval-technical');
      details.append(
        el('summary', undefined, '技术详情'),
        el('pre', undefined, approval.technical),
      );
      card.append(details);
    }
    const actions = el('div', 'interaction-actions');
    /** @type {HTMLButtonElement[]} */
    const buttons = [];
    let deciding = false;
    const stillPending = () => deps.current?.session?.id === sessionId
      && (deps.current?.approvals ?? []).some(item => item.id === request.id);
    const decide = decision => {
      // Capture the session and request synchronously so a late response or a
      // switched session can never answer a different waiter.
      if (deciding || !card.isConnected || !stillPending()) return;
      deciding = true;
      for (const item of buttons) item.disabled = true;
      let delivered = false;
      deps.action(async () => {
        await deps.deliver({ type: 'approval_decision', request_id: request.id, decision, session_id: sessionId });
        delivered = true;
        if (deps.current?.session?.id === sessionId) await deps.refreshMetadata();
      }).finally(() => {
        if (delivered) return;
        deciding = false;
        if (card.isConnected && stillPending()) {
          for (const item of buttons) item.disabled = deps.loading;
        }
      });
    };
    const decisions = approvalDecisions(request);
    const primaryDecision = decisions.includes('approve_once') ? 'approve_once' : null;
    for (const decision of decisions) {
      const label = { approve_once: '允许一次', approve_session: '本会话允许', approve_always: '始终允许', deny: '拒绝' }[decision] ?? decision;
      /** @type {HTMLButtonElement} */
      const button = /** @type {HTMLButtonElement} */ (el('button', `button ${decision === primaryDecision ? 'primary' : 'secondary'}`, label));
      button.type = 'button';
      button.dataset.decision = decision;
      if (decision === 'deny') button.dataset.cancel = 'true';
      button.disabled = deps.loading;
      button.addEventListener('click', () => decide(decision));
      buttons.push(button);
      actions.append(button);
    }
    // Enter only activates an explicitly focused decision button; a bare Enter,
    // a newly rendered card or the technical-details summary must never
    // approve. The summary keeps its native Enter toggle. Escape is the
    // reject/cancel path.
    card.addEventListener('keydown', event => {
      if (event.key === 'Enter') {
        const target = event.target;
        if (target instanceof HTMLButtonElement && card.contains(target) && !target.disabled) {
          event.stopPropagation();
          return;
        }
        if (target instanceof globalThis.Element && target.closest('summary') && card.contains(target)) {
          event.stopPropagation();
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      if (event.key === 'Escape') {
        const deny = buttons.find(button => button.dataset.decision === 'deny');
        if (deny && !deny.disabled) {
          event.preventDefault();
          event.stopPropagation();
          deny.click();
        }
      }
    });
    card.append(actions);
    cards.push(card);
  }
  for (const request of deps.current?.definitionTrust ?? []) {
    const skillRequest = request.kind === 'skill';
    const card = el('div', 'interaction-card definition-trust-card');
    card.dataset.requestId = request.id;
    card.append(el('h3', undefined, skillRequest ? `需要信任技能 ${request.display}` : '需要信任一个定义'));
    card.append(el('p', undefined, skillRequest
      ? 'Runtime 已暂停当前任务，直到你决定是否允许这个技能的定义内容进入执行上下文。批准前它的正文不会发给模型。'
      : '运行时已暂停一个工具调用，直到你决定是否允许下面的定义内容进入执行上下文。'));
    const meta = el('dl', 'definition-trust-meta');
    const stateLabels = { unapproved: '未批准', changed: '内容已变更', store_unavailable: '信任存储不可用', other: '其他状态' };
    for (const [label, value] of [
      [skillRequest ? '技能' : '定义', request.display],
      ['类型', skillRequest ? `技能（${request.kind}）` : request.kind],
      ['范围', request.scope],
      ['来源', request.source],
      ['位置', request.location],
      ['状态', stateLabels[request.state] ?? request.state],
    ]) if (value) meta.append(el('dt', undefined, label), el('dd', undefined, String(value)));
    card.append(meta);
    const digests = [];
    if (request.current_digest) digests.push(`当前 ${shortDigest(request.current_digest)}`);
    if (request.approved_digest) digests.push(`已批准 ${shortDigest(request.approved_digest)}`);
    if (digests.length) {
      const line = el('p', 'definition-trust-digest', digests.join(' · '));
      line.title = `当前 ${request.current_digest ?? ''}${request.approved_digest ? `\n已批准 ${request.approved_digest}` : ''}`;
      card.append(line);
    }
    const content = el('details', 'interaction-details definition-trust-content');
    content.append(el('summary', undefined, '查看当前内容'), el('pre', undefined, request.current_content ?? ''));
    card.append(content);
    if (typeof request.approved_content === 'string') {
      const approved = el('details', 'interaction-details definition-trust-content');
      approved.append(el('summary', undefined, '查看已批准的版本'), el('pre', undefined, request.approved_content));
      card.append(approved);
    }
    if (request.content_truncated) card.append(el('p', 'definition-trust-note', '内容预览已被截断；决定只针对运行时的当前完整内容。'));
    card.append(el('p', 'definition-trust-note', '允许本次使用只影响本会话；信任当前版本会为这份精确内容写入持久批准；拒绝不会写入信任。'));
    const actions = el('div', 'interaction-actions');
    const buttons = [];
    for (const [decision, label, title] of [
      ['allow_once', '允许本次使用', '仅本次会话使用这份精确内容'],
      ['trust_current_version', '信任当前版本', '持久批准这份精确内容'],
      ['deny', '拒绝', '不使用这份定义'],
    ]) {
      const button = el('button', `button ${decision === 'deny' ? 'secondary' : 'primary'}`, label);
      button.type = 'button';
      button.title = title;
      button.addEventListener('click', () => {
        // The card is not removed optimistically: it disappears only when the
        // Runtime resolves the waiter and the next snapshot (or event) says so.
        for (const item of buttons) item.disabled = true;
        deps.action(async () => {
          await deps.deliver({ type: 'definition_trust_decision', request_id: request.id, decision, session_id: deps.current.session.id });
          await deps.refreshMetadata();
          // A persistent approval changes what the registry admits; the
          // settings page must not keep showing the previous trust state.
          deps.requestSkills({ force: true });
        }).finally(() => {
          // A failed decision leaves the waiter live; let the person retry
          // instead of stranding a disabled card.
          for (const item of buttons) if (item.isConnected) item.disabled = false;
        });
      });
      buttons.push(button);
    }
    actions.append(...buttons);
    card.append(actions);
    cards.push(card);
  }
  // A question that resolved elsewhere no longer owns staged pictures.
  const liveClarifications = new Set((deps.current?.clarifications ?? []).map(request => request.id));
  for (const requestId of [...deps.clarificationAttachments.keys()]) {
    if (!liveClarifications.has(requestId)) deps.clarificationAttachments.delete(requestId);
  }
  for (const requestId of [...deps.clarificationDrafts.keys()]) {
    if (!liveClarifications.has(requestId)) deps.clarificationDrafts.delete(requestId);
  }
  for (const requestId of [...deps.clarificationCollapsed]) {
    if (!liveClarifications.has(requestId)) deps.clarificationCollapsed.delete(requestId);
  }
  for (const request of deps.current?.clarifications ?? []) {
    const collapsed = deps.clarificationCollapsed.has(request.id);
    const card = el('div', 'interaction-card clarification-card');
    card.dataset.requestId = request.id;
    if (collapsed) card.classList.add('collapsed');
    const head = el('div', 'clarification-head');
    const kind = el('span', 'clarification-kind');
    kind.append(iconNode('question', { size: 15 }), document.createTextNode('问题'));
    const toggle = el('button', 'clarification-collapse', '×');
    toggle.type = 'button';
    toggle.setAttribute('aria-label', collapsed ? '展开问题' : '收起问题');
    toggle.setAttribute('aria-expanded', String(!collapsed));
    toggle.addEventListener('click', () => {
      if (deps.clarificationCollapsed.has(request.id)) deps.clarificationCollapsed.delete(request.id);
      else deps.clarificationCollapsed.add(request.id);
      renderInteractions();
    });
    head.append(kind, toggle);
    card.append(head);
    const body = el('div', 'clarification-body');
    body.hidden = collapsed;
    const questions = request.questions?.length ? request.questions : [{ question: request.question, options: request.options, kind: 'single', allow_other: true }];
    // A single question is already the fieldset legend; repeating the same
    // headline above it reads as two questions.
    if (request.question && (questions.length > 1 || questions[0]?.question !== request.question)) {
      body.append(el('p', undefined, request.question));
    }
    const fields = [];
    const draft = deps.clarificationDrafts.get(request.id) ?? { texts: {}, picks: {} };
    deps.clarificationDrafts.set(request.id, draft);
    let submit = null;
    const answerPresent = () => fields.some(({ input, picks }) =>
      picks.some(item => item.checked) || String(input?.value ?? '').trim() !== '')
      || deps.clarificationItems(request.id).some(item => item.status === 'ready');
    const refreshSend = () => {
      if (!submit) return;
      const uploadBlocked = deps.clarificationItems(request.id).some(item => item.status === 'uploading');
      const noAnswer = !answerPresent();
      submit.dataset.uploadBlocked = String(uploadBlocked);
      submit.dataset.noAnswer = String(noAnswer);
      submit.disabled = deps.loading || !!deps.uncertain || uploadBlocked || noAnswer;
    };
    const singleQuestion = questions.length === 1;
    let singleOtherRow = null;
    for (const [index, question] of questions.entries()) {
      const group = el('fieldset', 'interaction-question');
      group.append(el('legend', undefined, question.question));
      const picks = [];
      for (const [optionIndex, option] of (question.options ?? []).entries()) {
        const label = el('label', 'choice-row');
        const input = el('input');
        input.type = question.kind === 'multi' ? 'checkbox' : 'radio';
        input.name = `clarification-${request.id}-${index}`;
        input.value = option;
        input.checked = (draft.picks[index] ?? []).includes(option);
        input.addEventListener('change', () => {
          draft.picks[index] = picks.filter(item => item.checked).map(item => item.value);
          refreshSend();
        });
        label.append(input, el('span', 'choice-number', String(optionIndex + 1)), el('span', 'choice-label', option));
        group.append(label);
        picks.push(input);
      }
      let input = null;
      if (question.kind === 'text' || question.allow_other) {
        const otherRow = el('div', 'clarification-other-row');
        input = el('input', 'interaction-other');
        input.type = 'text';
        input.setAttribute('aria-label', question.question);
        input.placeholder = question.kind === 'text' ? '输入回答' : '或自行撰写回复';
        input.value = draft.texts[index] ?? '';
        input.addEventListener('input', () => {
          draft.texts[index] = input.value;
          refreshSend();
        });
        otherRow.append(iconNode('edit', { size: 14, className: 'clarification-edit-icon' }), input);
        if (singleQuestion) singleOtherRow = otherRow;
        else group.append(otherRow);
      }
      body.append(group);
      fields.push({ question, input, picks });
    }
    // Pictures are part of this answer. They are staged per request, shown
    // beside the question, and travel with the answer command; they never
    // fall back to the composer behind the card.
    const staged = deps.clarificationItems(request.id);
    const attachRow = el('div', 'clarification-attachments');
    const pickImage = el('button', 'icon-button clarification-add-image');
    pickImage.type = 'button';
    pickImage.setAttribute('aria-label', '添加图片');
    pickImage.title = '添加图片';
    pickImage.disabled = deps.loading;
    pickImage.append(iconNode('image', { size: 16 }));
    pickImage.addEventListener('click', () => void deps.addClarificationImage(request.id));
    if (!singleQuestion) attachRow.append(pickImage);
    for (const item of staged) {
      const chip = el('span', 'clarification-attachment');
      chip.append(el('span', undefined, item.attachment?.name ?? (item.status === 'uploading' ? '上传中…' : '图片')));
      if (item.status === 'failed') chip.append(el('span', 'clarification-attachment-error', item.error?.message ?? '上传失败'));
      const remove = el('button', 'attachment-remove', '×');
      remove.type = 'button';
      remove.setAttribute('aria-label', '移除图片');
      remove.addEventListener('click', () => deps.removeClarificationImage(request.id, item.key));
      chip.append(remove);
      attachRow.append(chip);
    }
    if (!singleQuestion || staged.length) body.append(attachRow);
    body.addEventListener('paste', event => {
      const files = [...(event.clipboardData?.files ?? [])];
      if (files.length) {
        event.preventDefault();
        for (const [index, file] of files.slice(0, 16).entries()) {
          void deps.fileBase64(file).then(data => deps.addClarificationImage(request.id, {
            name: file.name || `粘贴图片-${index + 1}.png`, data_base64: data,
          })).catch(error => deps.composerError(error.message));
        }
        return;
      }
      if (![...(event.clipboardData?.types ?? [])].length) {
        event.preventDefault();
        void deps.api.clipboardImage().then(image => image ? deps.addClarificationImage(request.id, image) : null)
          .catch(error => deps.composerError(`粘贴图片失败：${error.message}`));
      }
    });
    const actions = el('div', 'interaction-actions');
    const skip = el('button', 'button secondary clarification-skip', '跳过');
    skip.type = 'button';
    skip.title = '跳过这个问题，让 Agent 按当前信息继续';
    skip.dataset.uploadBlocked = String(staged.some(item => item.status === 'uploading'));
    skip.disabled = deps.loading || skip.dataset.uploadBlocked === 'true' || !!deps.uncertain;
    skip.addEventListener('click', () => deps.action(async () => {
      if (deps.clarificationItems(request.id).length) {
        deps.composerError('请先移除已添加的图片后再跳过');
        return;
      }
      // Empty answer with no pictures is the explicit skip — the same wire
      // contract as the TUI's Esc. It is not a user answer.
      await deps.deliver({ type: 'answer_clarification', request_id: request.id, answer: '', attachments: [] });
      deps.clarificationAttachments.delete(request.id);
      deps.clarificationDrafts.delete(request.id);
      deps.clarificationCollapsed.delete(request.id);
      await deps.refreshMetadata();
    }));
    submit = el('button', 'button primary clarification-send', '发送');
    submit.dataset.uploadBlocked = String(staged.some(item => item.status === 'uploading'));
    submit.dataset.noAnswer = String(!answerPresent());
    submit.disabled = deps.loading || !!deps.uncertain || submit.dataset.uploadBlocked === 'true' || submit.dataset.noAnswer === 'true';
    submit.addEventListener('click', () => deps.action(async () => {
      const items = deps.clarificationItems(request.id);
      if (items.some(item => ['uploading', 'queued', 'unknown'].includes(item.status))) {
        deps.composerError('请先等待图片上传完成'); return;
      }
      const refs = items.filter(item => item.status === 'ready').map(item => item.attachment);
      const allowEmpty = refs.length > 0 && questions.length === 1;
      const answers = fields.map(({ question, input, picks }) => clarificationAnswer(question, {
        picks: picks.filter(item => item.checked).map(item => item.value), text: input?.value ?? '', allowEmpty,
      }));
      const answer = request.questions?.length
        ? fields.map(({ question }, index) => `${question.header || question.question}: ${answers[index]}`).join('\n')
        : answers[0];
      await deps.deliver({ type: 'answer_clarification', request_id: request.id, answer, attachments: refs });
      deps.clarificationAttachments.delete(request.id);
      deps.clarificationDrafts.delete(request.id);
      deps.clarificationCollapsed.delete(request.id);
      await deps.refreshMetadata();
    }));
    if (singleQuestion) {
      actions.append(pickImage, skip, submit);
      const footer = el('div', 'clarification-footer');
      if (singleOtherRow) footer.append(singleOtherRow);
      footer.append(actions);
      body.append(footer);
    } else {
      actions.append(skip, submit);
      body.append(actions);
    }
    card.append(body);
    cards.push(card);
  }
  host.replaceChildren(...cards);
  host.hidden = !cards.length;
  const clarificationOnly = cards.length > 0 && cards.every(card => card.classList.contains('clarification-card'));
  document.body.classList.toggle('composer-takeover', cards.length > 0);
  document.body.classList.toggle('clarification-only', clarificationOnly);
  const composerStack = deps.$('composer-stack');
  if (composerStack) composerStack.inert = clarificationOnly;
  deps.controls();
}
  return {
    renderInteractions,
  };
}