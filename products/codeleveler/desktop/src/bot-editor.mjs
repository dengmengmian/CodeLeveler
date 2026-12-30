// The draft mirrors the complete BotUpdate. A Bot has no capability allowlists:
// tools, Skills, MCP and knowledge follow the ordinary Agent surface.
import { esc, botDisplay, field } from './bot-display.mjs';
import { workspaceLabel } from './presentation.mjs';

export function suggestedBotName(description, locale = 'zh') {
  const first = description.trim().split(/[\n\r，。！？；,!?;]|\.\s/u)[0]
    .replace(/[\p{Cc}]+/gu, ' ').trim().replace(/^帮我\s*|^please\s+/iu, '');
  if (!first) return locale === 'en' ? 'General assistant' : '通用助手';
  const chars = [...first];
  if (/\p{Script=Han}/u.test(first)) return chars.slice(0, 12).join('').trim();
  const prefix = chars.slice(0, 32).join('');
  return chars.length > 32 && !/\s/u.test(chars[32])
    ? prefix.replace(/\s+\S*$/u, '').trim()
    : prefix.trim();
}

export function createBotInput(draft, workspace, locale) {
  const description = (draft.newDescription || '').trim();
  // The host supplies SOUL, tools, model, permission and sharing defaults.
  // A project is optional and is only a mutable default for new sessions.
  return {
    name: draft.newName?.trim() || suggestedBotName(description, locale),
    description,
    default_workspace: workspace || null,
  };
}

export function settingsFor(bot) {
  const c = bot.config;
  const workspace = c.default_workspace ?? '';
  return {
    id: bot.id, name: bot.name, description: bot.description, workspace,
    workspaceOriginal: workspace,
    permission: c.permission_mode, model: c.model ?? null,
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
  return {
    name: s.name.trim(), description: s.description.trim(),
    config: {
      default_workspace: workspace || null,
      model: s.model, permission_mode: s.permission,
    },
    default_workspace_change,
  };
}

export function createBotDialog(m, ui, fixedWorkspace = false) {
  const draft = m.draft || {};
  const suggestions = [
    ui('审查代码', 'Review code'), ui('维护文档', 'Maintain docs'), ui('测试验证', 'Check tests'),
  ];
  const project = m.workspace ? workspaceLabel(m.workspace) : ui('无项目（可选）', 'No project (optional)');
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
      <span>${ui('默认项目仅用于新会话预选，不授予项目权限', 'Default only preselects new sessions; it grants no project access')}</span></div>`}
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
    <div class="bot-field-row">
      <div class="bot-field"><label>${ui('模型', 'Model')}</label>
        <button class="button secondary" data-bot-act="bot-model" aria-haspopup="menu">${esc(s.model ? s.model.model + ' · ' + s.model.provider : ui('跟随默认模型', 'Use default model'))}</button></div>
      <div class="bot-field"><label>${ui('权限', 'Permission')}</label>
        <button class="button secondary" data-bot-act="bot-permission" aria-haspopup="menu">${esc(permLabel(s.permission))}</button>
        <small>${impact}</small></div>
    </div>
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
      <div class="bot-field-row">
        <div class="bot-field"><label>${ui('模型', 'Model')}</label>
          <button class="button secondary" data-bot-act="bot-model" aria-haspopup="menu">${esc(s.model ? s.model.model + ' · ' + s.model.provider : ui('跟随默认模型', 'Use default model'))}</button></div>
        <div class="bot-field"><label>${ui('权限', 'Permission')}</label>
          <button class="button secondary" data-bot-act="bot-permission" aria-haspopup="menu">${esc(permLabel(s.permission))}</button>
          <small>${impact}</small></div>
      </div>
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
