// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: composer.
// Factory with explicit live-binding accessors passed through `deps`.
import { contextComposition, formatTokenCount } from './telemetry.mjs';
import { modelLabel, permissionLabel, collaborationLabel } from './presentation.mjs';
import { commandEnvelope, beginReadQuery, expireReadQuery, sessionModelState } from './state.mjs';
import { el, iconNode, toast, openPopover, closePopover, closeDialog } from './ui.mjs';
export function createComposerDocksModule(deps) {
/* --------------------------------------------------------------- composer */

function renderComposerDocks() {
  const host = deps.$('composer-docks');
  if (!host) return;
  host.replaceChildren();
  deps.queuedMessages = deps.queuedMessages.filter(item => item.sessionId === deps.current?.session.id);
  host.hidden = !deps.queuedMessages.length;
  if (deps.queuedMessages.length) {
    const dock = el('div', 'composer-dock queue-dock');
    const head = el('div', 'composer-dock-head');
    head.append(el('span', undefined, `待发送 ${deps.queuedMessages.length}`));
    dock.append(head);
    for (const item of deps.queuedMessages) {
      const row = el('div', 'composer-dock-row');
      row.append(el('span', 'composer-dock-text', item.content || `附件 × ${item.attachments.length}`));
      const remove = el('button', 'composer-dock-action', '移除');
      remove.type = 'button';
      remove.setAttribute('aria-label', '移除排队消息');
      remove.addEventListener('click', () => {
        deps.queuedMessages = deps.queuedMessages.filter(message => message.id !== item.id);
        renderComposerDocks();
      });
      row.append(remove);
      dock.append(row);
    }
    host.append(dock);
  }

}

async function flushQueuedMessage(attempt = 0) {
  if (!deps.current || !deps.queuedMessages.length) return;
  if (deps.loading || ['running', 'waiting_user'].includes(deps.current.status)) {
    if (attempt < 12) setTimeout(() => flushQueuedMessage(attempt + 1), 400);
    return;
  }
  const item = deps.queuedMessages[0];
  if (item.sessionId !== deps.current.session.id) return;
  try {
    await deps.deliver({ type: 'submit_message', session_id: item.sessionId, content: item.content, attachments: item.attachments });
    deps.queuedMessages.shift();
    renderComposerDocks();
  } catch (error) {
    toast(`排队消息未发送：${error.message}`, { tone: 'error', holdMs: 4000 });
  }
}

/** Keep one collaboration-mode control on the visible surface, including an
 *  empty Runtime session whose conversation header is still hidden. */
function placeModePicker() {
  const trigger = deps.$('mode-picker');
  const headerSlot = deps.$('header-mode-slot');
  const composerTools = document.querySelector('#composer-card .composer-tools');
  if (!trigger || !headerSlot || !composerTools) return;
  const target = deps.isHome() ? composerTools : headerSlot;
  if (trigger.parentElement === target) return;
  if (target === headerSlot) headerSlot.append(trigger);
  else composerTools.insertBefore(trigger, deps.$('permission-picker'));
}

function placeWorkspacePicker() {
  const trigger = deps.$('workspace-picker');
  const homeSlot = deps.$('home-context');
  const tools = document.querySelector('#composer-card .composer-tools');
  if (!trigger || !homeSlot || !tools) return;
  const identity = deps.current?.session?.identity;
  const botSession = !!deps.current && (identity?.kind === 'bot' || (!deps.sideMode && deps.botNav.isBotSession(deps.current.session.id)));
  const fixed = deps.sideMode && !!deps.current;
  trigger.inert = fixed;
  const target = fixed || botSession ? tools : homeSlot;
  if (trigger.parentElement === target) return;
  if (target === tools) tools.insertBefore(trigger, deps.$('attachment-add'));
  else homeSlot.append(trigger);
}

function renderComposerMeta() {
  const workspacePath = deps.current?.session.repository || deps.selection?.path || '';
  const managedWorkspace = deps.current?.session.execution_workspace || (deps.currentExecutionKind === 'managed' ? 'managed' : null);
  const workspace = deps.$('workspace-picker');
  const botSession = !!deps.current && deps.botNav.isBotSession(deps.current.session.id);
  workspace.replaceChildren(
    iconNode('folder', { size: 16 }),
    el('span', 'trigger-label', workspacePath ? deps.workspaceDisplayName(workspacePath)
      : managedWorkspace ? '会话工作目录' : botSession ? '无项目' : '选择工作区'),
    iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
  );
  workspace.dataset.tooltip = workspacePath || managedWorkspace || (botSession ? '无项目 · 选择执行范围' : '选择或打开工作区');
  placeWorkspacePicker();
  const mode = deps.current ? deps.current.session.mode : deps.settings.defaultPermission;
  const permission = deps.$('permission-picker');
  permission.replaceChildren(
    iconNode(mode === 'full_access' ? 'shieldCheck' : 'shield', { size: 14 }),
    el('span', 'trigger-label', permissionLabel(mode)),
    iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
  );
  const permissionText = permissionLabel(mode);
  permission.dataset.tooltip = `访问模式：${permissionText}（仅影响 Agent，用户终端按系统用户权限运行）`;
  permission.setAttribute('aria-label', `访问模式，当前：${permissionText}`);
  // The execution mode is a Runtime fact for an existing session. Before one
  // exists this is only the pending choice the create request will state.
  // While a switch is in flight the trigger names the Runtime's value first,
  // so it never claims the new axis before the snapshot confirms it.
  const sessionAxis = deps.current ? (deps.current.session.collaboration ?? 'chat') : deps.pendingCollaboration;
  const switching = !!deps.current && deps.collaborationSwitch?.sessionId === deps.current.session.id
    && deps.collaborationSwitch.target !== sessionAxis;
  const modeText = switching
    ? `${collaborationLabel(sessionAxis)} → ${collaborationLabel(deps.collaborationSwitch.target)}`
    : collaborationLabel(sessionAxis);
  const modeTrigger = deps.$('mode-picker');
  if (modeTrigger) {
    modeTrigger.replaceChildren(
      iconNode(deps.collaborationIcon(sessionAxis), { size: 14 }),
      el('span', 'trigger-label', modeText),
      iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
    );
    modeTrigger.dataset.tooltip = deps.current
      ? `执行模式：${collaborationLabel(sessionAxis)}（由 Runtime 确认${switching ? '，切换中' : ''}；只影响之后的回合）`
      : `新会话执行模式：${collaborationLabel(deps.pendingCollaboration)}`;
    modeTrigger.setAttribute('aria-label', deps.current ? `执行模式，当前：${collaborationLabel(sessionAxis)}` : `新会话执行模式，当前：${collaborationLabel(deps.pendingCollaboration)}`);
  }
  // Before a session exists the composer shows the configured default until
  // the person picks another model; it is the same model the next session
  // will start on, not an invented choice. Inside a session it shows the
  // COMMITTED choice (`configured_model`), never the model a live turn is
  // still finishing on.
  const modelState = deps.current ? sessionModelState(deps.current.session) : null;
  const model = deps.current ? modelState.configured : (deps.pendingModel ?? deps.providerState.data?.resolved_default_model ?? null);
  const modelText = modelLabel(model) || '请选择模型';
  deps.$('model-picker').replaceChildren(
    el('span', 'trigger-label', modelText),
    iconNode('chevronDown', { size: 12, className: 'trigger-chevron' }),
  );
  deps.$('model-picker').dataset.tooltip = model
    ? `模型：${modelText} · 提供商：${model.provider}${deps.current ? '' : '（新会话使用）'}${modelState?.waiting ? ' · 将在下一次模型请求时切换' : ''}${modelState?.rejected ? ` · 上一次切换未生效：${deps.modelRejectionLabel(modelState.rejected.rejection)}` : ''}`
    : '选择模型';
  deps.$('model-picker').setAttribute('aria-label', deps.current ? `选择模型，当前：${modelText}` : `选择新会话模型，当前：${modelText}`);
  const running = ['running', 'waiting_user'].includes(deps.current?.status);
  const action = running ? (deps.settings.busySend === 'steer' ? '插入当前回合' : '排队发送') : '发送消息';
  deps.$('send').dataset.tooltip = action;
  deps.$('send').setAttribute('aria-label', action);
  placeModePicker();
}

/** The runtime's effective context usage: provider-anchored when present, otherwise the estimator. */
function contextEffectiveUsed(accounting) {
  const effective = accounting?.effective_input_tokens;
  return Number.isFinite(effective) && effective >= 0 ? effective : accounting?.used_tokens;
}

/** The effective input capacity is the denominator for context occupancy. */
function contextUtilizationPercent(accounting) {
  const used = contextEffectiveUsed(accounting);
  const capacity = accounting?.input_capacity_tokens;
  return Number.isFinite(used) && used >= 0 && Number.isFinite(capacity) && capacity > 0
    ? Math.min(100, used * 100 / capacity) : null;
}

function contextPercentLabel(percent) {
  return percent > 0 && percent < 1 ? '<1%' : Math.floor(percent) + '%';
}

function paintContextSummary(node, accounting) {
  const percent = contextUtilizationPercent(accounting);
  const effectiveUsed = contextEffectiveUsed(accounting);
  const head = el('div', 'context-overview-head');
  head.append(el('strong', undefined, percent === null ? '上下文用量' : `上下文已用 ${contextPercentLabel(percent)}`),
    el('span', undefined, `${formatTokenCount(effectiveUsed)} / ${formatTokenCount(accounting.input_capacity_tokens)}`));
  const parts = contextComposition(accounting);
  const bar = el('div', 'context-overview-bar');
  bar.setAttribute('aria-hidden', 'true');
  if (percent !== null) {
    const capacity = Math.max(accounting.input_capacity_tokens, effectiveUsed);
    for (const part of parts.length ? parts : [{ name: 'total', tokens: effectiveUsed }]) {
      const segment = el('span', 'context-overview-segment');
      segment.dataset.category = part.name;
      segment.style.width = `${part.tokens / capacity * 100}%`;
      bar.append(segment);
    }
  }
  const rows = deps.tokenStatsRows(parts.map(({ label, tokens }) => [label, formatTokenCount(tokens)]), 'context-overview-rows');
  [...rows.children].forEach((row, index) => { row.dataset.category = parts[index].name; });
  const notes = [];
  if (accounting.token_count_kind === 'estimated') notes.push('Token 按估算显示');
  if (accounting.token_count_kind === 'mixed') notes.push('分类为估算');
  if (accounting.fold_state === 'soft') notes.push('达到软压缩阈值');
  if (accounting.fold_state === 'hard_required') notes.push('已达硬容量，需压缩');
  const fold = accounting.last_compaction;
  if (fold) {
    const trigger = fold.trigger === 'soft' ? ' · 软阈值触发'
      : fold.trigger === 'hard_required' ? ' · 硬容量触发' : '';
    notes.push(`最近压缩 ${formatTokenCount(fold.before_tokens)} → ${formatTokenCount(fold.after_tokens)} Token${trigger}`);
  }
  node.replaceChildren(head, ...(percent === null ? [] : [bar]), rows,
    ...notes.map(note => el('p', 'context-overview-note', note)));
}

function positionContextOverview() {
  const overview = deps.$('context-overview');
  if (!overview) return;
  const anchor = deps.$('context-occupancy').getBoundingClientRect();
  const width = overview.offsetWidth;
  overview.style.left = `${Math.max(16, Math.min(anchor.right - width, innerWidth - width - 16))}px`;
  overview.style.top = 'auto';
  overview.style.bottom = `${innerHeight - anchor.top + 5}px`;
}

function renderContextMeter() {
  const host = deps.$('context-stats');
  if (!host) return;
  const accounting = deps.openingTask ? null : deps.current?.contextUsage;
  const popover = deps.$('context-overview');
  if (popover && (!accounting || popover.dataset.owner !== deps.current?.session.id)) closePopover();
  host.hidden = !deps.current;
  host.querySelector('.activity-pill')?.remove();
  host.querySelector('.usage-pill')?.remove();
  if (deps.current && !deps.openingTask) {
    const activity = deps.activityPill();
    host.prepend(...(activity ? [activity, deps.usagePill()] : [deps.usagePill()]));
  }
  let trigger = deps.$('context-occupancy');
  if (!deps.current || deps.openingTask) trigger?.remove();
  else {
    if (!trigger) {
      trigger = el('button', 'context-pill context-occupancy');
      trigger.id = 'context-occupancy';
      trigger.type = 'button';
      trigger.setAttribute('aria-haspopup', 'dialog');
      trigger.setAttribute('aria-expanded', 'false');
      const ring = el('span', 'context-occupancy-ring');
      ring.setAttribute('aria-hidden', 'true');
      trigger.append(ring, el('span', 'context-compact'));
      trigger.addEventListener('click', () => {
        if (!deps.current?.contextUsage) { deps.openTokenStats('context'); return; }
        if (deps.$('context-overview')) { closePopover(); return; }
        openPopover({ anchor: trigger, width: 282, align: 'end', className: 'context-overview', render: node => {
          node.id = 'context-overview';
          node.dataset.owner = deps.current.session.id;
          node.setAttribute('aria-label', '上下文占用明细');
          const body = el('div', 'context-overview-body');
          paintContextSummary(body, deps.current.contextUsage);
          const details = el('button', 'context-overview-details', '完整统计');
          details.type = 'button';
          details.addEventListener('click', () => {
            closePopover();
            trigger.focus({ preventScroll: true });
            deps.openTokenStats('context');
          });
          node.append(body, details);
        } });
        positionContextOverview();
      });
      host.append(trigger);
    }
    const percent = contextUtilizationPercent(accounting);
    trigger.dataset.pressure = accounting?.pressure ?? '';
    const ring = trigger.querySelector('.context-occupancy-ring');
    ring.hidden = percent === null;
    ring.style.setProperty('--occupied', (percent ?? 0) + '%');
    const missing = deps.current.contextQuery?.error ? '统计失败' : deps.current.contextCompacted ? '待统计' : '上下文未统计';
    const reading = percent === null ? missing : contextPercentLabel(percent);
    trigger.querySelector('.context-compact').textContent = reading;
    trigger.setAttribute('aria-label', percent === null
      ? contextUnavailableMessage() + '，查看说明' : '上下文占用 ' + reading + '，查看明细');
    const body = deps.$('context-overview')?.querySelector('.context-overview-body');
    if (body && accounting) {
      paintContextSummary(body, accounting);
      positionContextOverview();
    }
  }
  const dialog = deps.$('token-stats-dialog');
  if (dialog?.open) {
    if (deps.openingTask) closeDialog(dialog, 'stale');
    else deps.paintTokenStats(dialog);
  }
}

let contextTimer;
function clearContextRead() {
  clearTimeout(contextTimer);
  deps.current.contextQuery = null;
}

function contextUnavailableMessage() {
  if (deps.current.contextQuery?.error) return deps.current.contextQuery.error;
  if (deps.current.contextCompacted) return '上下文已压缩，等待下一次模型请求重新统计。';
  if (deps.current.contextUsage) return '有效输入容量未提供';
  return '暂无上下文统计。重启或压缩后，下一次模型请求会重新计量。';
}

function refreshContextUsage() {
  if (!deps.current || deps.openingTask) return;
  const sessionId = deps.current.session.id;
  const queryId = crypto.randomUUID();
  clearContextRead();
  deps.current.contextQuery = beginReadQuery(null, sessionId, queryId, 'context_loaded');
  const fail = () => {
    if (deps.current?.contextQuery?.id !== queryId) return;
    clearTimeout(contextTimer);
    deps.current.contextQuery = expireReadQuery(deps.current.contextQuery, queryId, '上下文统计失败，请重试。');
    deps.current.contextUsage = null;
    renderContextMeter();
  };
  contextTimer = setTimeout(fail, 10000);
  deps.api.deliver(commandEnvelope(sessionId, { type: 'query_context', session_id: sessionId, query_id: queryId }, deps.current.session.last_sequence ?? 0))
    .then(result => { if (!result.ok) fail(); }).catch(fail);
}

let sessionUsageQuery = null;

function refreshSessionUsage() {
  if (!deps.current || deps.openingTask) return;
  const sessionId = deps.current.session.id;
  const queryId = crypto.randomUUID();
  sessionUsageQuery = { sessionId, queryId };
  deps.api.deliver(commandEnvelope(sessionId, {
    type: 'query_usage', session_id: sessionId, query_id: queryId, scope: 'session', utc_offset_minutes: 0,
  }, deps.current.session.last_sequence ?? 0))
    .catch(() => { /* an unavailable report stays unknown */ });
}
  return {
    renderComposerDocks,
    flushQueuedMessage,
    renderComposerMeta,
    contextEffectiveUsed,
    contextUtilizationPercent,
    contextPercentLabel,
    positionContextOverview,
    renderContextMeter,
    clearContextRead,
    contextUnavailableMessage,
    refreshContextUsage,
    get sessionUsageQuery() { return sessionUsageQuery; },
    set sessionUsageQuery(nextValue) { sessionUsageQuery = nextValue; },
    refreshSessionUsage,
  };
}