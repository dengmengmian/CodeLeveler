/* global document */
// The draft mirrors the complete BotUpdate. A Bot has no capability allowlists:
// tools, Skills, MCP and knowledge follow the ordinary Agent surface.
import {
  esc, botDisplay, field, thinkingStateFor, thinkingCompatibility, thinkingStrengthChoices,
  thinkingChoices, thinkingModeValue, thinkingLevelText, isThinkingStrength, sameModelRef,
} from './bot-display.mjs';
import { el, openDialog, closeDialog } from './ui.mjs';
import { workspaceLabel } from './presentation.mjs';

/**
 * Open the shared model picker. The Host model list is the only source of
 * selectable rows; an explicit selection missing from it stays visible as a
 * disabled row instead of being silently replaced. The picker is a modal
 * dialog so it joins the top layer above the manager dialog; closing without
 * a choice returns focus to a live model trigger even if the original anchor
 * was replaced by a repaint.
 */
export function pickModel(anchor, data, selected, onSelect, defaultLabel, text) {
  const models = Array.isArray(data) ? data : (data?.models ?? []);
  const dialog = document.createElement('dialog');
  dialog.className = 'bot-sheet bot-model-picker';
  dialog.setAttribute('aria-modal', 'true');
  dialog.setAttribute('aria-label', text('选择模型', 'Choose a model'));
  const search = el('input');
  search.type = 'search';
  search.placeholder = text('搜索模型或供应商', 'Search models or providers');
  search.setAttribute('aria-label', search.placeholder);
  const list = el('div', 'bot-sheet-list');
  const note = el('p', 'bot-muted');
  const rows = [{ label: defaultLabel, badge: '', checked: !selected, search: defaultLabel.toLowerCase(), select: () => onSelect(null) }];
  for (const model of models) {
    rows.push({
      label: model.model, badge: model.provider, checked: sameModelRef(selected, model),
      search: `${model.model} ${model.provider}`.toLowerCase(), select: () => onSelect(model),
    });
  }
  if (selected && !models.some(model => sameModelRef(model, selected))) {
    rows.push({ label: `${selected.model} · ${selected.provider}`, badge: '', checked: true, search: '', disabled: true, select: null });
  }
  const render = () => {
    const q = search.value.trim().toLowerCase();
    const matched = rows.filter(row => !q || row.search.includes(q));
    list.replaceChildren(...matched.map(row => {
      const button = el('button', 'bot-model-option');
      button.type = 'button';
      button.setAttribute('role', 'menuitemradio');
      button.setAttribute('aria-checked', String(!!row.checked));
      button.disabled = !!row.disabled;
      button.append(el('span', 'menu-check', row.checked ? '✓' : ''), el('span', 'menu-label', row.label));
      if (row.badge) button.append(el('span', 'badge-unconnected', row.badge));
      button.addEventListener('click', () => {
        if (row.disabled) return;
        if (dialog.open) closeDialog(dialog, 'pick');
        row.select?.();
      });
      return button;
    }));
    note.hidden = matched.length > 0;
    note.textContent = models.length ? text('没有匹配的模型', 'No matching models') : text('暂无可用模型', 'No models available');
  };
  search.addEventListener('input', render);
  dialog.append(search, list, note);
  render();
  openDialog(dialog, {
    initialFocus: search, removeOnClose: true,
    returnFocus: () => anchor?.isConnected
      ? anchor
      : document.querySelector('.bot-modal [data-bot-act="bot-model"], [data-bot-act="bot-model"]'),
  });
  return dialog;
}

export function suggestedBotName(description, locale = 'zh') {
  const first = description.trim().split(/[\n\r，。！？；,!?;]|\.\s/u)[0]
    .replace(/[\p{Cc}]+/gu, ' ').trim();
  if (!first) return locale === 'en' ? 'General assistant' : '通用助手';
  const chars = [...first];
  const prefix = chars.slice(0, 32).join('');
  return chars.length > 32 && !/\s/u.test(chars[32])
    ? prefix.replace(/\s+\S*$/u, '').trim()
    : prefix.trim();
}

export function createBotInput(draft, workspace, locale) {
  const description = (draft.newDescription || '').trim();
  // The host supplies SOUL, tools, permission and sharing defaults. Omitted
  // model and thinking mean inherit the host default (None), never Some(Auto).
  const input = {
    name: draft.newName?.trim() || suggestedBotName(description, locale),
    description,
    default_workspace: workspace || null,
  };
  const model = draft.newModel;
  if (model && typeof model.provider === 'string' && model.provider && typeof model.model === 'string' && model.model) {
    input.model = { provider: model.provider, model: model.model };
  }
  const thinking = draft.newThinking;
  if (thinking != null) input.thinking = thinking;
  return input;
}

export function settingsFor(bot) {
  const c = bot.config;
  const workspace = c.default_workspace ?? '';
  return {
    id: bot.id, name: bot.name, description: bot.description, workspace,
    workspaceOriginal: workspace,
    permission: c.permission_mode, model: c.model ?? null, thinking: c.thinking ?? null,
    thinkingOriginal: c.thinking ?? null,
    configVersion: bot.config_version, soul: bot.soul || '',
    soulBaseVersion: bot.config_version, soulSha: bot.soul_sha256,
  };
}

export function configUpdate(s) {
  const workspace = (s.workspace || '').trim();
  const original = (s.workspaceOriginal || '').trim();
  const default_workspace_change = workspace === original
    ? { kind: 'keep' }
    : workspace ? { kind: 'set', path: workspace } : { kind: 'clear' };
  const thinking = s.thinking ?? null;
  const update = {
    name: s.name.trim(), description: s.description.trim(),
    config: {
      default_workspace: workspace || null,
      model: s.model, thinking, permission_mode: s.permission,
    },
    default_workspace_change,
  };
  // Clearing a saved override must be explicit; an omitted thinking keeps it.
  if (thinking === null && (s.thinkingOriginal ?? null) !== null) update.clear_thinking = true;
  return update;
}

function catalogInfo(state) {
  const catalog = state?.settingsCatalog ?? state?.catalog ?? null;
  return {
    workspace: state?.settings?.workspace || '',
    workspaceKnown: catalog ? catalog.known !== false : true,
    catalogStatus: catalog?.status ?? 'loading',
    catalogData: catalog?.data ?? null,
    catalogError: catalog?.error ?? null,
  };
}

function modalCatalogInfo(m) {
  const info = m.catalog || {};
  return {
    workspace: m.workspace || '',
    workspaceKnown: m.workspaceKnown ?? info.known ?? true,
    catalogStatus: m.catalogStatus ?? info.status ?? 'loading',
    catalogData: m.catalogData ?? info.data ?? null,
    catalogError: m.catalogError ?? info.error ?? null,
  };
}

function defaultModelNote(info, ui) {
  if (info.catalogStatus === 'loading') return `<span role="status">${esc(ui('正在读取模型配置…', 'Loading model configuration…'))}</span>`;
  if (info.catalogStatus === 'error') {
    return `<span role="alert">${esc(ui('无法读取模型配置：', 'Cannot load model configuration: '))}${esc(info.catalogError || ui('未知错误', 'unknown error'))}</span>${' '}<button class="button secondary small" type="button" data-bot-act="refresh-catalog">${esc(ui('重试', 'Retry'))}</button>`;
  }
  if (!info.workspaceKnown) return esc(ui('默认模型取决于所选项目，保存后确定', 'Default model depends on the selected project; resolved on save'));
  const fallback = info.catalogData?.default_model ?? null;
  if (fallback) return esc(info.workspace
    ? ui(`当前默认：${fallback.model} · ${fallback.provider}`, `Current default: ${fallback.model} · ${fallback.provider}`)
    : ui(`无项目默认：${fallback.model} · ${fallback.provider}`, `No-project default: ${fallback.model} · ${fallback.provider}`));
  if (info.catalogStatus !== 'ready') return '';
  if (Array.isArray(info.catalogData?.models) && info.catalogData.models.length === 0) {
    return esc(ui('暂无可用模型，仍可创建跟随默认模型的 Bot', 'No models are available; you can still create a Bot that uses the default model'));
  }
  return esc(ui('当前没有可用的默认模型', 'No default model is available'));
}

function thinkingFieldHtml({ thinking, state, info, model, followsDefault, ui, prefix }) {
  const locale = ui('zh', 'en');
  const compat = thinkingCompatibility(thinking, state);
  const choices = thinkingChoices(state);
  const strengths = thinkingStrengthChoices(state);
  const offMode = state?.off_mode ?? null;
  const levelText = level => thinkingLevelText(level, offMode, locale);
  const mode = thinkingModeValue(thinking);
  const adjustable = strengths.length > 0;
  const loading = info.catalogStatus === 'loading';
  const failed = info.catalogStatus === 'error';
  const parts = [];
  if (loading) parts.push(`<p class="bot-muted" role="status">${esc(ui('正在读取模型能力…', 'Loading model capabilities…'))}</p>`);
  if (failed) {
    parts.push(`<p class="bot-error" role="alert">${esc(ui('无法读取模型能力：', 'Cannot load model capabilities: '))}${esc(info.catalogError || ui('未知错误', 'unknown error'))}${' '}<button class="button secondary small" type="button" data-bot-act="refresh-catalog">${esc(ui('重试', 'Retry'))}</button></p>`);
  }
  if (!loading && !failed && model && !state) {
    parts.push(`<small>${esc(ui('未返回此模型的思考能力。', 'Thinking capability was not reported for this model.'))}</small>`);
  }
  if (state?.access === 'unsupported') parts.push(`<small>${esc(ui('此模型不支持思考。', 'Thinking is not supported by this model.'))}</small>`);
  else if (state?.access === 'fixed') parts.push(`<small>${esc(ui('此模型的思考强度固定，无法调整。', 'Thinking is fixed for this model.'))}</small>`);
  const disabled = loading || failed || !model || info.catalogStatus !== 'ready';
  const modes = ['inherit'];
  // When the model or its capability is unknown, only the inherited option and
  // the already-saved explicit value are shown; no unverified level is offered.
  if (!disabled) {
    if (choices.includes('auto')) modes.push('auto');
    if (choices.includes('off')) modes.push('off');
    if (isThinkingStrength(thinking) && adjustable) modes.push('custom');
  }
  if (!modes.includes(mode)) modes.push(mode);
  const incompatibleCurrent = !compat.compatible && compat.reason !== 'unknown';
  const mark = value => incompatibleCurrent && value === mode ? ui('（不兼容）', ' (incompatible)') : '';
  const modeLabel = value => {
    if (value === 'inherit') return ui('跟随模型默认', 'Follow model default');
    if (value === 'custom') return isThinkingStrength(thinking)
      ? `${ui('指定强度', 'Set level')} · ${levelText(thinking)}${mark('custom')}`
      : `${ui('指定强度', 'Set level')}${mark('custom')}`;
    return levelText(value) + mark(value);
  };
  // A saved explicit override can always return to inherit, even when the
  // effective model or its capability is unknown. Inherit itself has nothing
  // to clear and stays disabled until a model capability is known.
  const modeDisabled = disabled && thinking == null;
  const modeField = prefix ? `${prefix}ThinkingMode` : 'thinkingMode';
  const strengthField = prefix ? `${prefix}ThinkingStrength` : 'thinkingStrength';
  const modeSelect = `<div class="bot-field"><label>${esc(ui('思考模式', 'Thinking mode'))}<select data-bot-field="${modeField}"${modeDisabled ? ' disabled' : ''}>${modes.map(value => `<option value="${esc(value)}" ${value === mode ? 'selected' : ''}>${esc(modeLabel(value))}</option>`).join('')}</select></label></div>`;
  let strengthSelect = '';
  if (adjustable) {
    const placeholder = mode === 'inherit'
      ? (state?.configured != null
        ? ui(`跟随模型默认（${levelText(state.configured)}）`, `Follow model default (${levelText(state.configured)})`)
        : ui('跟随模型默认', 'Follow model default'))
      : mode === 'auto' ? levelText('auto') : mode === 'off' ? levelText('off') : ui('未选择', 'Not selected');
    const levels = [...strengths];
    if (isThinkingStrength(thinking) && !levels.includes(thinking)) levels.push(thinking);
    const options = [`<option value="" ${isThinkingStrength(thinking) ? '' : 'selected'}>${esc(placeholder)}</option>`];
    for (const level of levels) {
      const label = levelText(level) + (!compat.compatible && level === thinking ? ui('（不兼容）', ' (incompatible)') : '');
      options.push(`<option value="${esc(level)}" ${level === thinking ? 'selected' : ''}>${esc(label)}</option>`);
    }
    strengthSelect = `<div class="bot-field"><label>${esc(ui('思考强度', 'Thinking strength'))}<select data-bot-field="${strengthField}"${disabled ? ' disabled' : ''}>${options.join('')}</select></label></div>`;
  }
  const warning = incompatibleCurrent
    ? `<div class="bot-error warn bot-thinking-warning" role="alert"><span>${esc(followsDefault
      ? ui(`当前思考配置「${levelText(thinking)}」与继承的默认模型不兼容。配置已保留；请恢复默认或选择兼容配置。`,
        `The thinking setting “${levelText(thinking)}” is not compatible with the inherited default model. It was kept; reset to default or choose a compatible option.`)
      : ui(`当前思考配置「${levelText(thinking)}」与所选模型不兼容。配置已保留；请恢复默认或选择兼容配置。`,
        `The thinking setting “${levelText(thinking)}” is not compatible with the selected model. It was kept; reset to default or choose a compatible option.`))}</span>
      <div class="bot-actions"><button class="button secondary small" type="button" data-bot-act="bot-thinking-reset">${esc(ui('恢复默认', 'Reset to default'))}</button>${choices.length ? `<button class="button secondary small" type="button" data-bot-act="bot-thinking-compatible">${esc(ui('选择兼容配置', 'Choose compatible'))}</button>` : ''}</div></div>`
    : '';
  return `${parts.join('')}${warning}${modeSelect}${strengthSelect}`;
}

function modelSectionHtml({ model, thinking, workspace, workspaceKnown, catalogStatus, catalogData, catalogError, ui, prefix = '' }) {
  const info = { workspace, workspaceKnown, catalogStatus, catalogData, catalogError };
  const defaultModel = workspaceKnown ? (catalogData?.default_model ?? null) : null;
  const selectedModel = model ?? null;
  const effectiveModel = selectedModel ?? defaultModel;
  const state = thinkingStateFor(catalogData, effectiveModel);
  const models = Array.isArray(catalogData?.models) ? catalogData.models : null;
  // Only a ready list for the known project context can confirm removal; a
  // loading, failed or context-unknown catalog is never treated as absence.
  const selectedUnavailable = !!selectedModel && workspaceKnown && catalogStatus === 'ready'
    && models !== null && !models.some(entry => sameModelRef(entry, selectedModel));
  const unavailable = selectedUnavailable
    ? `<div class="bot-error warn bot-model-unavailable" role="alert"><span>${esc(ui(
      `当前模型「${selectedModel.model} · ${selectedModel.provider}」不在当前可用模型列表中。配置已保留；请选择可用模型或跟随默认模型。`,
      `The current model “${selectedModel.model} · ${selectedModel.provider}” is not in the available model list. It was kept; choose an available model or follow the default model.`,
    ))}</span>
      <div class="bot-actions"><button class="button secondary small" type="button" data-bot-act="bot-model-replace">${esc(ui('选择可用模型', 'Choose available model'))}</button><button class="button secondary small" type="button" data-bot-act="bot-model-reset">${esc(ui('跟随默认模型', 'Follow default model'))}</button></div></div>`
    : '';
  const buttonText = selectedModel ? `${selectedModel.model} · ${selectedModel.provider}` : ui('跟随默认模型', 'Use default model');
  const provider = selectedModel?.provider || defaultModel?.provider || '';
  return `<div class="bot-field bot-model-field"><label>${esc(ui('默认模型', 'Default model'))}</label>
      <button class="button secondary" type="button" data-bot-act="bot-model" aria-haspopup="menu">${esc(buttonText)}</button>
      <small class="bot-model-default" data-bot-model-default>${defaultModelNote(info, ui)}</small></div>
    <div class="bot-field bot-model-provider"><label>${esc(ui('供应商', 'Provider'))}</label><div>${esc(provider || '—')}</div></div>
    ${unavailable}
    ${thinkingFieldHtml({ thinking, state, info, model: effectiveModel, followsDefault: !selectedModel, ui, prefix })}
    <p class="bot-muted bot-model-note">${esc(ui('此设置用于新建会话，已有会话保持原模型。', 'This applies to new conversations; existing conversations keep their model.'))}</p>`;
}

export function createBotDialog(m, ui, fixedWorkspace = false) {
  const draft = m.draft || {};
  const suggestions = [
    ui('审查代码', 'Review code'), ui('维护文档', 'Maintain docs'), ui('测试验证', 'Check tests'),
  ];
  const project = m.workspace ? workspaceLabel(m.workspace) : ui('无项目（可选）', 'No project (optional)');
  const info = modalCatalogInfo(m);
  const defaultModel = info.workspaceKnown ? (info.catalogData?.default_model ?? null) : null;
  const draftModel = draft.newModel ?? null;
  const effectiveModel = draftModel ?? defaultModel;
  const modelButton = draftModel ? `${draftModel.model} · ${draftModel.provider}` : ui('跟随默认模型', 'Use default model');
  const thinkingState = thinkingStateFor(info.catalogData, effectiveModel);
  return `<div class="bot-modal-backdrop"><div class="bot-modal bot-create">
    <div class="bot-modal-head"><h3>${ui('创建 Bot', 'Create Bot')}</h3></div>
    ${m.created ? `<p>${esc(m.created.name)} · ${ui('已创建', 'Created')}</p>
      <p class="bot-error" role="alert">${esc(m.openError || ui('正在打开对话…', 'Opening chat…'))}</p>` : `
    <div class="bot-field"><label>${ui('你希望它负责什么？', 'What should it do?')}
      <textarea data-bot-field="newDescription" rows="3" placeholder="${ui('选填，留空创建通用助手', 'Optional. Leave blank for a general assistant.')}" autofocus>${esc(draft.newDescription)}</textarea></label></div>
    <div class="bot-actions">${suggestions.map(label => `<button class="button secondary small" data-bot-act="suggest-role" data-value="${esc(label)}">${esc(label)}</button>`).join('')}</div>
    ${field('newName', ui('名称', 'Name'), draft.newName ?? suggestedBotName(draft.newDescription || '', ui('zh', 'en')))}
    <div class="bot-project"><button class="button secondary small" data-bot-act="choose-bot-folder" ${fixedWorkspace ? 'disabled' : ''} title="${esc(m.workspace || '')}">${esc(project)}</button>
      ${!fixedWorkspace ? `<button class="button secondary small" data-bot-act="choose-bot-recent">${ui('最近项目', 'Recent projects')}</button>` : ''}
      ${m.workspace && !fixedWorkspace ? `<button class="button secondary small" data-bot-act="clear-bot-default-workspace">${ui('清除项目', 'Clear project')}</button>` : ''}
      <span>${ui('默认项目仅用于新会话预选，不授予项目权限', 'Default only preselects new sessions; it grants no project access')}</span></div>
    <div class="bot-field bot-model-field"><label>${ui('模型', 'Model')}</label>
      <button class="button secondary" type="button" data-bot-act="bot-model" aria-haspopup="menu">${esc(modelButton)}</button>
      <small class="bot-model-default" data-bot-model-default>${defaultModelNote(info, ui)}</small></div>
    <details class="bot-advanced"><summary>${ui('高级配置：思考', 'Advanced: thinking')}</summary>
      ${thinkingFieldHtml({ thinking: draft.newThinking ?? null, state: thinkingState, info, model: effectiveModel, followsDefault: !draftModel, ui, prefix: 'new' })}
    </details>`}
    <div class="bot-actions bot-create-footer">
      <button class="button secondary" data-bot-act="close-modal">${m.created ? ui('关闭', 'Close') : ui('取消', 'Cancel')}</button>
      <button class="button primary" data-bot-act="create-bot">${m.created ? ui('重新打开对话', 'Reopen chat') : ui('创建并对话', 'Create and chat')}</button>
    </div></div></div>`;
}

export function managerTabLabel(tab, ui) {
  return {
    basics: ui('基本信息', 'Basics'),
    model: ui('模型与权限', 'Model & permissions'),
    identity: ui('身份与职责', 'Identity & instructions'),
    tasks: ui('任务', 'Tasks'),
    automations: ui('自动化', 'Automations'),
    history: ui('历史会话', 'Conversations'),
  }[tab] || ui('基本信息', 'Basics');
}

export function managerEditorHtml(bot, state, ui, tab = 'basics') {
  const s = state.settings;
  const { permLabel } = botDisplay(ui);
  const conflict = (state.configDirty && s.configVersion !== bot.config_version)
    || (state.soulDirty && (s.soulBaseVersion !== bot.config_version || s.soulSha !== bot.soul_sha256));
  const alert = conflict ? `<div class="bot-error warn" role="alert">${ui('其他窗口已更新此 Bot。草稿已保留，请重新加载后再保存。', 'Another window updated this Bot. Your draft is kept. Reload before saving.')}
      <button class="button secondary small" data-bot-act="reload-settings">${ui('重新加载', 'Reload')}</button></div>` : '';
  if (tab === 'basics') return `<div class="bot-pane bot-editor bot-manager-pane" data-manager-tab="basics">
    ${alert}
    ${field('name', ui('名称', 'Name'), s.name)}
    <div class="bot-field"><label>${ui('职责描述', 'Responsibility')}<textarea rows="2" data-bot-field="description">${esc(s.description)}</textarea></label>
      <small>${ui('编辑描述不会覆盖身份指令。要改变工作方式，请修改身份与职责中的 SOUL。', 'The description does not replace instructions. Edit SOUL under Identity & instructions to change behavior.')}</small></div>
    <div class="bot-field"><label>${ui('默认项目', 'Default project')}</label>
      <div class="bot-actions">
        <button class="button secondary" data-bot-act="choose-bot-folder" title="${esc(s.workspace)}">${esc(s.workspace || ui('无项目', 'No project'))}</button>
        ${s.workspace ? `<button class="button secondary" data-bot-act="clear-bot-default-workspace">${ui('清除默认项目', 'Clear default project')}</button>` : ''}
      </div>
      <small>${ui('用于新对话的默认项目；已有会话、任务和自动化保持不变，且不会授予项目权限。', 'Used only to preselect new conversations. Existing sessions, tasks and automations keep their own targets; this grants no project access.')}</small></div>
    <section class="bot-danger-row"><div><strong>${ui('删除 Bot', 'Delete Bot')}</strong>
      <small>${ui('删除记录与 SOUL，保留工作区。', 'Delete records and SOUL. Keep workspace files.')}</small></div>
      <div class="bot-actions">
        ${bot.lifecycle === 'active'
          ? `<button class="button secondary" data-bot-act="pause-bot" data-id="${esc(bot.id)}">${ui('暂停', 'Pause')}</button>`
          : `<button class="button secondary" data-bot-act="resume-bot" data-id="${esc(bot.id)}">${ui('恢复', 'Resume')}</button>`}
        <button class="button danger" data-bot-act="delete-bot" data-id="${esc(bot.id)}">${ui('删除', 'Delete')}</button>
      </div>
    </section>
  </div>`;
  if (tab === 'model') {
    const impact = s.permission === 'full_access'
      ? ui('跳过权限审批和沙箱限制。显式运行限制仍生效。', 'Bypass approvals and sandbox limits. Explicit run limits remain.')
      : s.permission === 'assisted'
        ? ui('常规操作自动批准，高风险操作先询问。', 'Allow routine actions automatically. Ask before high-risk actions.')
        : ui('超出已授权范围时请求批准。', 'Ask for approval outside the granted scope.');
    return `<div class="bot-pane bot-editor bot-manager-pane" data-manager-tab="model">
    ${alert}
    ${modelSectionHtml({ model: s.model ?? null, thinking: s.thinking ?? null, ...catalogInfo(state), ui })}
    <div class="bot-field"><label>${ui('权限', 'Permission')}</label>
      <button class="button secondary" data-bot-act="bot-permission" aria-haspopup="menu">${esc(permLabel(s.permission))}</button>
      <small>${esc(impact)}</small></div>
    <p class="bot-muted">${ui('模型与权限跟随普通 Agent 的能力和准入规则；这里只设置此 Bot 的默认选择。', 'Model and permission follow the ordinary Agent surface; this only sets defaults for this Bot.')}</p>
  </div>`;
  }
  return `<div class="bot-pane bot-editor bot-manager-pane" data-manager-tab="identity">
    ${alert}
    <section><h4>${ui('身份与长期指令', 'Identity & instructions')} · SOUL v${esc(bot.soul_version)}</h4>
      ${bot.soul_error ? `<p class="bot-error">${esc(bot.soul_error)}</p>` : ''}
      <div class="bot-field"><textarea rows="8" aria-label="SOUL" class="bot-code" data-bot-field="soul">${esc(s.soul)}</textarea>
        <small>${ui('SOUL 单独保存，从下次对话轮次生效。', 'Save SOUL separately. It takes effect on the next turn.')}</small></div>
    </section>
  </div>`;
}

export function editorHtml(bot, state, ui) {
  const s = state.settings;
  const { permLabel } = botDisplay(ui);
  const conflict = (state.configDirty && s.configVersion !== bot.config_version)
    || (state.soulDirty && (s.soulBaseVersion !== bot.config_version || s.soulSha !== bot.soul_sha256));
  const impact = s.permission === 'full_access'
    ? ui('跳过权限审批和沙箱限制。显式运行限制仍生效。', 'Bypass approvals and sandbox limits. Explicit run limits remain.')
    : s.permission === 'assisted'
      ? ui('常规操作自动批准，高风险操作先询问。', 'Allow routine actions automatically. Ask before high-risk actions.')
      : ui('超出已授权范围时请求批准。', 'Ask for approval outside the granted scope.');
  return `<div class="bot-pane bot-editor">
    ${conflict ? `<div class="bot-error warn" role="alert">${ui('其他窗口已更新此 Bot。草稿已保留，请重新加载后再保存。', 'Another window updated this Bot. Your draft is kept. Reload before saving.')}
      <button class="button secondary small" data-bot-act="reload-settings">${ui('重新加载', 'Reload')}</button></div>` : ''}
    <fieldset>
      <div class="bot-pane-head"><h3>${ui('基本信息', 'Basics')}</h3>
        <div class="bot-actions"><button class="button secondary" data-bot-act="discard-settings">${ui('撤销修改', 'Discard changes')}</button>
          <button class="button primary" data-bot-act="save-config" data-id="${esc(bot.id)}">${ui('保存配置', 'Save configuration')}</button></div></div>
      ${field('name', ui('名称', 'Name'), s.name)}
      <div class="bot-field"><label>${ui('职责描述', 'Responsibility')}<textarea rows="2" data-bot-field="description">${esc(s.description)}</textarea></label>
      <small>${ui('编辑描述不会覆盖身份指令。要改变工作方式，请修改下方 SOUL。', 'The description does not replace instructions. Edit SOUL below to change behavior.')}</small></div>
      <div class="bot-field"><label>${ui('默认项目', 'Default project')}</label>
        <div class="bot-actions">
          <button class="button secondary" data-bot-act="choose-bot-folder" title="${esc(s.workspace)}">${esc(s.workspace || ui('无项目', 'No project'))}</button>
          ${s.workspace ? `<button class="button secondary" data-bot-act="clear-bot-default-workspace">${ui('清除默认项目', 'Clear default project')}</button>` : ''}
        </div>
        <small>${ui('用于新对话的默认项目；已有会话、任务和自动化保持不变，且不会授予项目权限。', 'Used only to preselect new conversations. Existing sessions, tasks and automations keep their own targets; this grants no project access.')}</small></div>
      ${modelSectionHtml({ model: s.model ?? null, thinking: s.thinking ?? null, ...catalogInfo(state), ui })}
      <div class="bot-field"><label>${ui('权限', 'Permission')}</label>
        <button class="button secondary" data-bot-act="bot-permission" aria-haspopup="menu">${esc(permLabel(s.permission))}</button>
        <small>${esc(impact)}</small></div>
      <section><h4>${ui('身份与长期指令', 'Identity & instructions')} · SOUL v${esc(bot.soul_version)}</h4>
        ${bot.soul_error ? `<p class="bot-error">${esc(bot.soul_error)}</p>` : ''}
        <div class="bot-field"><textarea rows="8" aria-label="SOUL" class="bot-code" data-bot-field="soul">${esc(s.soul)}</textarea>
          <small>${ui('SOUL 单独保存，从下次对话轮次生效。', 'Save SOUL separately. It takes effect on the next turn.')}</small></div>
        <button class="button primary" data-bot-act="save-soul" data-id="${esc(bot.id)}">${ui('保存 SOUL', 'Save SOUL')}</button>
      </section>
      <section class="bot-danger-row"><div><strong>${ui('删除 Bot', 'Delete Bot')}</strong>
        <small>${ui('删除记录与 SOUL，保留工作区。', 'Delete records and SOUL. Keep workspace files.')}</small></div>
        <button class="button danger" data-bot-act="delete-bot" data-id="${esc(bot.id)}">${ui('删除', 'Delete')}</button></section>
    </fieldset>
  </div>`;
}
