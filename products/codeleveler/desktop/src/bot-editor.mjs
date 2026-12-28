// The draft mirrors the complete BotUpdate. Missing discovery data must not
// turn a previously granted capability into an implicit revocation.
import { esc, botDisplay, field } from './bot-display.mjs';
import { commandEnvelope } from './state.mjs';
import { mcpAnswer, mcpRows, mcpResponseError, mcpStateView } from './mcp-settings.mjs';
import { skillStatusView } from './skills-settings.mjs';
import { toolLabel, workspaceLabel } from './presentation.mjs';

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
    tools: c.allowed_tools ?? [], skills: c.allowed_skills ?? [], mcp: c.allowed_mcp ?? [],
    read: c.knowledge_read ?? [], write: c.knowledge_write ?? [],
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
      allowed_tools: s.tools, allowed_skills: s.skills, allowed_mcp: s.mcp,
      knowledge_read: s.read, knowledge_write: s.write,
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

// Keep choices as exact strings. Directory names can contain commas.
export function capabilityFields(key, label, values, selected, ui) {
  const rows = new Map(values.map(v => typeof v === 'string' ? [v, { name: v }] : [v.name, v]));
  for (const name of selected) if (!rows.has(name)) rows.set(name, { name, note: ui('未发现，已保留', 'Unavailable, kept') });
  const checked = new Set(selected);
  return `<details class="bot-choices" data-choice="${key}">
    <summary>${esc(label)} · <span data-count>${selected.length}</span> ${ui('已选', 'selected')}</summary>
    ${rows.size > 6 ? `<div class="bot-field"><input type="search" autocomplete="off" data-grant-search aria-label="${ui('搜索', 'Search')} ${esc(label)}" placeholder="${ui('搜索', 'Search')}"></div>` : ''}
    <div class="bot-grants">${[...rows.values()].map(({ name, note, fixed }) => {
      let title = name;
      if (key === 'tools' || key === 'workerRequiredTools') {
        const zh = toolLabel({ name });
        const plain = name.replaceAll('_', ' ');
        title = ui(zh === '工具调用' ? plain : zh, plain);
      } else if (key === 'read' || key === 'write') {
        title = name === '*' ? ui('整个知识空间', 'Entire MindSpace') : name.replace(/\/$/, '');
      }
      return `<label class="bot-check-line" title="${esc(name)}">
        <input type="checkbox" data-grant="${key}" value="${esc(name)}" ${checked.has(name) ? 'checked' : ''} ${fixed ? 'disabled' : ''}>
        <span>${esc(title)}${note ? ` <small>${esc(note)}</small>` : ''}</span></label>`;
    }).join('') || `<span class="bot-muted">${ui('暂无可选项', 'No choices available')}</span>`}</div></details>`;
}

export function handleCapabilityInput(event, draft) {
  const node = event.target;
  const choices = node.closest?.('.bot-choices');
  if (!choices) return false;
  if (node.hasAttribute('data-grant-search')) {
    const query = node.value.trim().toLowerCase();
    for (const row of choices.querySelectorAll('label')) row.hidden = ![row.title, row.textContent].join(' ').toLowerCase().includes(query);
  } else if (node.dataset.grant) {
    const key = node.dataset.grant;
    if (node.checked && (key === 'read' || key === 'write')) {
      for (const input of choices.querySelectorAll('input:checked')) {
        if (input !== node && (input.value === '*' || node.value === '*')) input.checked = false;
      }
    }
    draft[key] = [...choices.querySelectorAll('input:checked')].map(input => input.value);
    choices.querySelector('[data-count]').textContent = String(draft[key].length);
  }
  return true;
}

// Match responses by stream and query identity, never by content. The two
// read-only requests own no subscription after the editor closes.
function queryCatalog(api, sid, kind, signal) {
  const query_id = crypto.randomUUID();
  const command = kind === 'mcp'
    ? { type: 'manage_mcp', requester_session_id: sid, query_id, request: { action: 'list' } }
    : { type: 'query_mind_space', session_id: sid, query_id };
  return new Promise((resolve, reject) => {
    const abort = () => finish(null, new Error('Catalog unavailable'));
    const timer = setTimeout(abort, 8000);
    const off = api.onEvent(frame => {
      if (kind === 'mcp') {
        const answer = mcpAnswer(frame, sid);
        if (answer?.queryId === query_id) finish(mcpRows(answer.response), mcpResponseError(answer.response));
      } else if (frame.event === 'runtime' && frame.session_id === sid && frame.data?.type === 'mind_space_loaded' && frame.data.query_id === query_id) {
        finish(frame.data.status?.directories || [], frame.data.status?.error);
      }
    });
    function finish(value, error) {
      clearTimeout(timer);
      off();
      signal.removeEventListener('abort', abort);
      if (error) reject(error);
      else resolve(value);
    }
    signal.addEventListener('abort', abort, { once: true });
    api.deliver(commandEnvelope(sid, command, 0)).then(ack => { if (!ack?.ok) abort(); }, abort);
  });
}

export async function discoverEditor(ctx, workspace, signal) {
  const { api } = ctx;
  const session = ctx.session();
  const sid = session?.repository === workspace && session.id;
  const folder = ctx.folder(workspace);
  const project = !workspace
    ? Promise.resolve(null)
    : folder ? Promise.resolve(folder) : api.chooseRecentWorkspace(workspace).catch(() => null);
  const [models, skills, mcp, space] = await Promise.allSettled([
    api.listModels(folder?.id || null),
    project.then(selection => !selection || signal.aborted ? { skills: [] } : api.skillCatalog(selection.id)),
    sid ? queryCatalog(api, sid, 'mcp', signal) : null,
    sid ? queryCatalog(api, sid, 'space', signal) : null,
  ]);
  return {
    tools: models.value?.bot_tools, controls: models.value?.bot_controls || [],
    models: models.value?.models || [], skills: skills.value?.skills || [],
    mcp: mcp.value || [], space: space.value || [], needsSession: !sid,
    unavailable: [models, skills, mcp, space].some(r => r.status === 'rejected') || !models.value?.bot_tools,
  };
}

function grants(s, catalog, ui) {
  if (!catalog) return `<p class="bot-muted">${ui('正在读取可用能力…', 'Loading available capabilities…')}</p>`;
  const controls = s.tools.filter(key => catalog.controls.includes(key));
  const tools = [...(catalog.tools || []), ...controls.map(name => ({ name, fixed: true, note: ui('始终启用', 'Always enabled') }))];
  const skills = catalog.skills.map(skill => ({ name: skill.name, note: ui(skillStatusView(skill).label, skill.status) }));
  const mcp = catalog.mcp.map(server => ({ name: server.name, note: [ui(mcpStateView(server).label, server.state.replaceAll('_', ' ')), server.tool_count].filter(v => v != null).join(' · ') }));
  const scopes = ['*', ...catalog.space.map(dir => dir.path.replace(/\/?$/, '/'))];
  const hint = catalog.needsSession ? ui('请打开该项目的会话以浏览 MCP 和知识目录。', 'Open a chat in this project to browse MCP and MindSpace.')
    : catalog.unavailable ? ui('部分清单不可用，已保留现有选择。', 'Some catalogs are unavailable. Current selections are kept.') : '';
  return `${hint ? `<p class="bot-muted">${hint}</p>` : ''}
    ${capabilityFields('tools', ui('工具', 'Tools'), tools, s.tools, ui)}
    ${capabilityFields('skills', 'Skills', skills, s.skills, ui)}
    ${capabilityFields('mcp', 'MCP', mcp, s.mcp, ui)}
    <p class="bot-muted">${ui('知识空间的写入目录必须在读取范围内。', 'Write folders must be within the read scope.')}</p>
    ${capabilityFields('read', ui('可读取', 'Read'), scopes, s.read, ui)}
    ${capabilityFields('write', ui('可写入', 'Write'), scopes, s.write, ui)}`;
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
      <section><h4>${ui('能力与共享知识', 'Capabilities & shared knowledge')}</h4>
        ${grants(s, state.catalog, ui)}</section>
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
