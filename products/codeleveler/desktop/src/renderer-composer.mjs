// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: composer.
// Factory with explicit live-binding accessors passed through `deps`.
import { telemetryProjection } from './telemetry.mjs';
import {
  recentWorkspaces, slashMenuCandidates, orderCommandGroups, collaborationLabel, validCollaboration, collaborationCommand, collaborationConfirmed, btwEntryInput,
} from './presentation.mjs';
import { workspaceDraftText, permissionCommand, permissionConfirmed, sessionModelState, sameModel } from './state.mjs';
import { el, iconNode, toast, openMenu, closeMenu, copyText } from './ui.mjs';
import { thinkingLevelLabel } from './provider-settings.mjs';
import { skillCommandEntries } from './skills-settings.mjs';
export function createComposerModule(deps) {
/* --------------------------------------------------------------- composer */

// The native picker is the only directory browser. An in-app shell with
// disabled navigation overstated what the bridge can read.
function openDirectoryPicker(onPicked = selectWorkspace) {
  deps.action(async () => {
    const folder = await deps.api.chooseFolder();
    if (folder) onPicked(folder);
  });
}

function openBotProjectMenu(anchor) {
  if (!deps.current) return;
  const active = deps.botNav.active();
  const owner = (active && deps.botNav.bots().find(b => b.id === active.member))
    || deps.botNav.sessionOwner(deps.current.session.id);
  if (!owner) return;
  const group = active?.group || null;
  const entry = group || owner;
  const recipient = group ? active.member : null;
  const target = (workspace, extra = {}) => ({
    workspace: workspace || null,
    workspaceKind: workspace ? 'project' : 'projectless',
    ...extra,
  });
  const visitTarget = (workspace, extra) => deps.botNav.visit(entry, recipient, undefined, false, target(workspace, extra));
  const spaces = recentWorkspaces(deps.tasks).filter(space => !deps.workspacePreference(space.path)?.removed);
  const checkedPath = deps.current.session.repository || null;
  const managed = !!deps.current.session.execution_workspace || deps.currentExecutionKind === 'managed';
  const items = [{ heading: deps.botText('当前对话的执行范围', 'Execution scope of this conversation') }];
  items.push({
    label: deps.botText('无项目', 'No project'), icon: 'chat',
    checked: !checkedPath && !managed,
    onSelect: () => { void visitTarget(null); },
  });
  if (!managed) {
    items.push({
      label: deps.botText('在当前范围新建对话', 'New conversation in current scope'), icon: 'plus',
      onSelect: () => { void visitTarget(checkedPath, { newSession: true, newConversation: true }); },
    });
  }
  for (const space of spaces.slice(0, 12)) {
    const name = deps.workspaceDisplayName(space.path);
    items.push({
      label: name, icon: 'folder', checked: checkedPath === space.path,
      onSelect: () => { void visitTarget(space.path); },
    });
    if (checkedPath === space.path) {
      items.push({
        label: deps.botText(`在 ${name} 新建对话`, `New conversation in ${name}`), icon: 'plus',
        onSelect: () => { void visitTarget(space.path, { newSession: true, newConversation: true }); },
      });
    }
  }
  items.push({ divider: true });
  items.push({
    label: deps.botText('打开其他项目…', 'Open another project folder…'), icon: 'folderPlus',
    onSelect: () => deps.action(async () => {
      const folder = await deps.api.chooseFolder();
      if (!folder) return;
      deps.chosenWorkspaces.set(deps.workspaceKey(folder.path), folder);
      await visitTarget(folder.path);
    }),
  });
  if (!group) {
    items.push({
      label: deps.botText('选择会话工作目录…', 'Choose a session folder…'), icon: 'folder',
      onSelect: () => deps.action(async () => {
        const folder = await deps.api.chooseFolder();
        if (!folder) return;
        await deps.botNav.visit(entry, recipient, undefined, false, {
          workspace: null, workspaceKind: 'managed', managedBase: folder.path,
        });
      }),
    });
  }
  items.push({ divider: true });
  items.push({
    label: deps.botText('查看历史会话…', 'View conversation history…'), icon: 'history',
    onSelect: () => deps.botNav.manage({ selectedBot: owner.id, view: 'history' }),
  });
  openMenu({ anchor, items, width: 320, side: 'top' });
}

function openWorkspaceMenu(anchor) {
  const spaces = recentWorkspaces(deps.tasks).filter(space => !deps.workspacePreference(space.path)?.removed);
  const items = [];
  if (spaces.length) {
    items.push({ heading: '最近工作区' });
    for (const space of spaces.slice(0, 12)) {
      items.push({
        label: deps.workspaceDisplayName(space.path),
        icon: 'folder',
        checked: deps.current?.session.repository === space.path,
        onSelect: () => deps.action(async () => {
          const folder = await deps.api.chooseRecentWorkspace(space.path);
          if (folder) selectWorkspace(folder);
        }),
      });
    }
    items.push({ divider: true });
  }
  items.push({ label: '打开本地文件夹…', icon: 'folderPlus', onSelect: () => openDirectoryPicker() });
  items.push({ label: '使用会话工作目录', icon: 'chat', checked: !deps.selection && !deps.hasWorkspace(), onSelect: () => { deps.selection = null; if (deps.current && deps.isHome()) deps.current = null; deps.requestHomeSkills({ force: true }); deps.render(); } });
  openMenu({ anchor, items, width: 280, side: 'top' });
}

function selectWorkspace(folder) {
  const text = workspaceDraftText({ isHome: document.body.classList.contains('home'), text: deps.$('message').value, homeDraft: deps.drafts.get('new-session') });
  deps.stashDraft();
  if (deps.current) {
    deps.drafts.set('new-session', text);
    deps.leaveActiveSession(deps.current, deps.currentSource);
    deps.current = null;
    deps.history = [];
    deps.resetTranscriptSurface();
    deps.$('conversation').replaceChildren();
  }
  deps.selection = folder;
  deps.requestHomeSkills({ force: true });
  if (folder?.path) {
    deps.chosenWorkspaces.set(deps.workspaceKey(folder.path), folder);
    if (deps.workspacePreference(folder.path)?.removed) deps.updateWorkspacePreference(folder.path, { removed: false });
  }
  deps.currentSource = null;
  void deps.refreshProviders();
  deps.$('message').value = text;
  deps.drafts.set('new-session', text);
  deps.queueDraftScan('new-session', text);
  deps.composerError('');
  deps.render();
  deps.$('message').focus();
}

function modelChoices(models, selected, choose) {
  return models.map(model => ({
    label: model.model, badge: model.provider, checked: sameModel(selected, model),
    onSelect: () => choose(model),
  }));
}

function openModelMenu(anchor) {
  if (deps.current) {
    const models = deps.current.session.available_models ?? [];
    const items = [];
    if (!models.length) {
      items.push({ heading: '暂无可用模型' });
      items.push({ label: '打开模型设置', icon: 'settings', onSelect: () => deps.openSettings('models') });
    } else {
      items.push({ heading: '模型' });
      const configured = sessionModelState(deps.current.session).configured;
      const owner = deps.botNav.sessionOwner?.(deps.current.session.id);
      const botDefault = owner?.config?.model ?? null;
      if (botDefault && !sameModel(botDefault, configured)) {
        items.push({ heading: `Bot 默认模型：${botDefault.model} · ${botDefault.provider}（仅新建会话；当前会话保持自己的模型）` });
      }
      for (const model of models) {
        items.push({
          label: model.model,
          badge: model.provider,
          checked: sameModel(configured, model),
          onSelect: () => deps.action(async () => {
            if (deps.uploadPending()) throw new Error('附件处理尚未完成，暂不能切换模型');
            await deps.deliver({ type: 'select_model', session_id: deps.current.session.id, model });
            await deps.refreshMetadata();
            // The runtime's committed row is the confirmation; the model the
            // live turn is still sending to is NOT evidence the row moved.
            const selected = sessionModelState(deps.current.session);
            if (!sameModel(selected.configured, model)) throw new Error('Runtime 尚未确认模型切换');
            if (selected.rejected) {
              // The running turn could not apply this committed choice; the
              // runtime's own notification carries the detailed result.
              deps.awaitingSwitch = null;
            } else if (selected.waiting) {
              // Committed mid-turn: say what will happen, not what did.
              deps.awaitingSwitch = { sessionId: deps.current.session.id, model };
              toast(`将在下一次模型请求时切换至 ${model.model}`, { tone: 'info', holdMs: 2600 });
            } else {
              deps.awaitingSwitch = null;
              toast(`已切换模型：${model.model}`, { tone: 'info', holdMs: 1800 });
            }
          }),
        });
      }
    }
    openMenu({ anchor, items, width: 280, side: 'top', align: 'end' });
    return;
  }
  // No session: read the configured models from the host. Selecting one is a
  // pending choice; the session is created only when the person actually
  // sends (or explicitly starts a new session).
  void (async () => {
    let models;
    try {
      models = (await deps.api.listModels(deps.selection?.id ?? null))?.models ?? [];
    } catch (error) {
      toast(`无法读取模型配置：${error?.message ?? '未知错误'}`, { tone: 'error', holdMs: 4200 });
      return;
    }
    const items = [];
    if (!models.length) {
      items.push({ heading: '暂无可用模型' });
      items.push({ label: '配置 Provider', icon: 'settings', onSelect: () => deps.openProviderEditor({ mode: 'add' }) });
    } else {
      items.push({ heading: '模型（新会话使用）' });
      items.push(...modelChoices(models, deps.pendingModel ?? deps.providerState.data?.resolved_default_model, model => {
        deps.pendingModel = { provider: model.provider, model: model.model };
        deps.renderComposerMeta();
        deps.controls();
        toast(`新会话将使用${model.model}`, { tone: 'info', holdMs: 1800 });
      }));
    }
    openMenu({ anchor, items, width: 280, side: 'top', align: 'end' });
  })();
}

function permissionChoices(selected, choose, localize) {
  return deps.PERMISSION_MODES.map(([mode, label]) => ({
    label: localize ? localize(mode) : label,
    icon: mode === 'full_access' ? 'shieldCheck' : 'shield',
    checked: selected === mode, onSelect: () => choose(mode),
  }));
}

async function applyPermission(id, mode) {
  const source = deps.currentSource;
  await deps.deliver(permissionCommand(id, mode));
  if (deps.current?.session.id !== id || deps.currentSource !== source) throw new Error('会话已切换，请重新选择访问模式');
  await deps.refreshMetadata();
  if (deps.currentSource !== source || !permissionConfirmed(deps.current, id, mode)) throw new Error('Runtime 尚未确认权限模式切换');
}

function openPermissionMenu(anchor) {
  const id = deps.current?.session.id;
  const source = deps.currentSource;
  const workspace = deps.selection?.id;
  openMenu({
    anchor, width: 300, side: 'top',
    items: permissionChoices(deps.current ? deps.current.session.mode : deps.settings.defaultPermission, mode => deps.action(async () => {
      if (deps.uploadPending() || deps.uncertain) throw new Error('请先处理当前未完成的操作');
      if (deps.current?.session.id !== id || deps.currentSource !== source || deps.selection?.id !== workspace) {
        throw new Error('会话或工作区已切换，请重新选择访问模式');
      }
      if (!deps.current) await deps.createTask({ permission: mode });
      else await applyPermission(id, mode);
    })),
  });
}

const COLLABORATION_MODES = [['chat', '对话'], ['plan', '计划'], ['goal', '目标']];
const COLLABORATION_HINTS = {
  chat: '对话：普通回合，回答即结束',
  plan: '计划：只读规划，写入需要审批；回答即结束',
  goal: '目标：由 Runtime 持续执行到完成或阻塞',
};
function collaborationIcon(axis) {
  return axis === 'goal' ? 'compass' : axis === 'plan' ? 'list' : 'chat';
}

/**
 * The execution-mode picker. Browsing is inert: it creates no session, starts
 * no Goal, clears no plan and does not interrupt a running turn. The choice
 * becomes a fact only through the create request (no session yet) or the
 * Runtime's snapshot after `set_product_axes`.
 */
function openCollaborationMenu(anchor) {
  const sessionAxis = deps.current ? (deps.current.session.collaboration ?? 'chat') : deps.pendingCollaboration;
  const items = COLLABORATION_MODES.map(([axis, label]) => ({
    label,
    icon: collaborationIcon(axis),
    checked: axis === sessionAxis,
    title: COLLABORATION_HINTS[axis],
    onSelect: () => {
      if (!deps.current) {
        deps.pendingCollaboration = axis;
        deps.renderComposerMeta();
        deps.controls();
        toast(`新会话将使用${label}模式`, { tone: 'info', holdMs: 1800 });
        return;
      }
      if (axis === (deps.current.session.collaboration ?? 'chat')) return;
      applyCollaboration(axis);
    },
  }));
  items.push({ divider: true });
  items.push({ label: deps.current ? '切换只影响之后的回合' : '创建会话时生效', disabled: true });
  openMenu({ anchor, items, width: 260, side: 'top', align: 'start' });
}

/**
 * Ask the Runtime to change the session's axis and require its snapshot to
 * confirm. A refusal keeps the Runtime's value on screen; nothing here is
 * optimistically applied.
 */
function applyCollaboration(axis) {
  deps.action(async () => {
    if (!deps.current || !validCollaboration(axis)) return;
    if (deps.uncertain) throw new Error('上一个操作结果未知，请先刷新确认');
    const id = deps.current.session.id;
    const from = deps.current.session.collaboration ?? 'chat';
    if (from === axis) return;
    deps.collaborationSwitch = { sessionId: id, target: axis };
    deps.renderComposerMeta();
    try {
      await deps.deliver(collaborationCommand(id, axis));
      await deps.refreshMetadata();
      if (!collaborationConfirmed(deps.current, id, axis)) throw new Error('Runtime 尚未确认执行模式切换');
    } finally {
      if (deps.collaborationSwitch?.sessionId === id) deps.collaborationSwitch = null;
      deps.renderComposerMeta();
      deps.controls();
    }
  }, { onError: deps.composerError, clearGlobal: false });
}


function skillRowsForSession() {
  const sessionId = deps.current?.session.id;
  if (!sessionId || deps.skillRead?.owner !== sessionId || deps.skillRead.status !== 'confirmed') return [];
  return deps.skillRead.data?.skills ?? [];
}

function composerSkillRows() {
  if (deps.current?.session.id) return skillRowsForSession();
  return deps.homeSkills.key === (deps.selection?.id ?? '') ? deps.homeSkills.skills : [];
}

function lastToolWithOutput() {
  return deps.current?.tools.findLast(item => item.output || item.status === 'completed' || item.status === 'failed');
}

function thinkingUnavailableReason() {
  if (!deps.current) return '请先选择或新建会话';
  const thinking = deps.current.session.thinking;
  if (!thinking) return 'Runtime 未返回 Thinking 状态';
  if (thinking.access === 'unsupported') return '当前模型不进行思考';
  if (thinking.access === 'fixed' || !thinking.choices?.length) return '当前模型不能调整思考强度';
  return null;
}

function commandCatalog() {
  const session = !!deps.current;
  const workspace = deps.hasWorkspace();
  const running = ['running', 'waiting_user'].includes(deps.current?.status);
  const review = deps.reviewEntry();
  const thinkingReason = thinkingUnavailableReason();
  const sessionReason = '请先选择或新建会话';
  const idleReason = '等当前回合结束或停止后再试';
  const workspaceReason = session ? '当前会话没有工作区' : '请先打开有工作区的会话';
  const frozenReason = deps.uncertain ? '上一个操作结果未知，请先刷新确认'
    : deps.uploadPending() ? '请先处理当前的附件上传'
    : deps.loading ? '请等待当前操作完成' : null;
  const usage = {
    goal: '/goal <任务> · /goal status · /goal clear',
    btw: '/btw 或 /btw <问题>',
    remember: '/remember <笔记>',
    dream: '/dream [batch]',
    jump: '/jump <轮次>',
    'permission-contract': '/permission-contract v2',
  };
  // Commands implemented here remain discoverable even when their context
  // requirements are unmet. Terminal-only commands keep their instructions.
  const entries = [
    ...(deps.sideMode ? [
      ['add', 'side-parent', '发送到主会话', !!deps.current, 'arrowUp', null, sessionReason],
      ['add', 'side-latest', '附加最新主进展', !!deps.current, 'layers', null, sessionReason],
      ['add', 'side-context', '移除引用上下文', !!deps.current, 'close', null, sessionReason],
    ] : []),
    ...(!deps.botNav.owner() && !deps.botNav.active() && deps.current?.session.repository ? [
      ['add', 'bot-transfer', deps.botText('交给 Bot', 'Hand off to a Bot'), true, 'bot', null, null],
    ] : []),
    ['add', 'file', '添加图片', true, 'paperclip', null, null, ['image', 'attach']],
    ['add', 'reference', '引用工作区文件', !!deps.sessionFileRoot(), 'file', null, '请先打开有工作目录的会话'],
    ['add', 'secret', '安全粘贴凭据', session, 'shield', null, '请先选择或新建会话'],
    ['agent', 'model', '模型', true, 'layers', null, null],
    ['agent', 'btw', '侧边聊天', session, 'chat', null, sessionReason, [], true],
    ['agent', 'permission', '权限', session, 'shield', null, '请先选择会话，或在设置中调整新会话的默认权限', ['mode']],
    ['agent', 'thinking', 'Thinking', !thinkingReason, 'sparkle', null, thinkingReason],
    ['agent', 'plan', '协作模式', true, 'compass', null, null, ['collab']],
    ['agent', 'goal', '目标', session, 'compass', null, '请先选择会话，或在协作模式中选择「目标」后发送首条任务', [], true],
    ['agent', 'review', '审查', review.enabled, 'review', null, review.reason],
    ['agent', 'compact', '压缩', session && !running, 'archive', null, session ? idleReason : sessionReason],
    ['agent', 'skills', '技能', true, 'sparkle', null, null],
    ['view', 'diff', '工作区变更', workspace, 'diff', null, workspaceReason],
    ['view', 'trace', '执行轨迹', session, 'pulse', null, sessionReason],
    ['view', 'context', '上下文占用', session, 'layers', null, sessionReason],
    ['view', 'usage', 'Token 用量', !!deps.current?.usage, 'pulse', null, session ? '当前会话还没有用量数据' : sessionReason],
    ['view', 'find', '查找对话', session, 'search', null, sessionReason, ['search']],
    ['view', 'tasks', '会话列表', true, 'list', null, null, ['sessions']],
    ['session', 'new', '新会话', true, 'plus', null, null],
    ['session', 'rename', '重命名会话', session, 'edit', null, '请先选择或新建会话'],
    ['session', 'fork', '分叉会话', session, 'branch', null, '请先选择或新建会话'],
    ['session', 'copy', '复制最后回答', session, 'copy', null, '请先选择或新建会话'],
    ['session', 'output', '完整工具输出', !!lastToolWithOutput(), 'terminal', null, session ? '当前会话还没有可查看的工具输出' : sessionReason],
    ['session', 'export', '导出会话', false, 'download', true, '在设置 → 存储管理选择会话的「导出当前文本」', ['save']],
    ['system', 'settings', '设置', true, 'settings', null, null],
    ['system', 'mcp', 'MCP 服务', true, 'plugins', null, null],
    ['system', 'schedules', '自动化任务', true, 'automation', null, null],
    ['system', 'theme', '外观', true, 'sun', null, null],
    ['system', 'reload', '重新加载配置', true, 'refresh', null, null],
    ['system', 'help', '命令与快捷键', true, 'question', null, null],
    ['system', 'feedback', '意见反馈', true, 'feedback', null, null],
    ['system', 'recap', '目标回顾', session, 'history', null, sessionReason],
    ['system', 'restore', '恢复检查点', !running && !!deps.current?.session.checkpoints?.length, 'history', null,
      !session ? sessionReason : running ? idleReason : '当前会话没有可恢复的检查点', ['checkpoint', 'rewind']],
    ['system', 'recover', '确认中断调用', !running && !!session, 'refresh', null,
      !session ? sessionReason : running ? idleReason : null],
    ['system', 'doctor', '诊断', session, 'pulse', null, sessionReason],
    ['system', 'clean', '清理本地存储', false, 'trash', true, '在终端运行 leveler clean 查看清理计划'],
    ['system', 'trust', '定义信任', true, 'shield', null, null],
    // Cross-session memory. The runtime owns the store, the capture queue and
    // Dream; this page only projects its answers and sends typed commands.
    ['view', 'memory', '长期记忆', session, 'fileText', null, sessionReason],
    ['session', 'remember', '记住一条笔记', session, 'edit', null, sessionReason, [], true],
    ['session', 'dream', '立即整理记忆', session && !running, 'sparkle', null,
      session ? '回合运行中不能运行记忆整理，请先等待或停止' : sessionReason, [], true],
    ['session', 'flush', '刷新记忆索引', session && !running, 'refresh', null,
      session ? '回合运行中不能刷新记忆索引，请先等待或停止' : sessionReason],
    ['system', 'update', '检查 Runtime 更新', true, 'download', null, null, ['upgrade']],
    ['system', 'jump', '跳转回合', session, 'arrowDown', null, sessionReason, [], true],
    ['system', 'resume-claude', '继续 Claude 会话', false, 'download', true, '在 CodeLeveler 终端界面运行 /resume-claude [session-id]'],
    ['system', 'resume-codex', '继续 Codex 会话', false, 'download', true, '在 CodeLeveler 终端界面运行 /resume-codex [session-id]'],
    ['system', 'permission-contract', '权限契约', session, 'shield', null, sessionReason, [], true],
    ['system', 'exit', '退出桌面', true, 'logout', null, null, ['quit']],
  ];
  const base = entries.map(([group, id, label, available, icon, terminalOnly, reason, aliases, takesArgument]) => ({
    group, id, label, icon, terminalOnly: terminalOnly === true, badge: terminalOnly ? '终端专属' : null,
    aliases: aliases ?? [], takesArgument: !!takesArgument,
    optionalArgument: id === 'dream', usage: usage[id],
    enabled: available && !frozenReason,
    reason: available ? frozenReason : reason,
  }));
  // Skills come from the Runtime's own registry. A disabled Skill keeps its
  // reason so a typed `/name` is refused with the fact that made it unusable,
  // never with a generic "unknown command".
  const owned = new Set(base.flatMap(entry => [entry.id, ...entry.aliases]));
  const skills = skillCommandEntries(composerSkillRows(), owned).map(skill => ({
    ...skill,
    aliases: skill.aliases ?? [],
    // The composer is frozen while another send is unresolved, exactly like
    // every product command; the Runtime still re-resolves on submit.
    enabled: skill.enabled && !frozenReason,
    reason: skill.enabled ? frozenReason : skill.reason,
  }));
  return [...base, ...skills];
}

let commandPaletteEvents = null;
let composingCommand = false;

function positionCommandMenu(node) {
  const card = deps.$('composer-card').getBoundingClientRect();
  const gap = 6;
  const viewportInset = 8;
  const above = Math.max(0, card.top - gap - viewportInset);
  const below = Math.max(0, innerHeight - card.bottom - gap - viewportInset);
  const placeBelow = above < 140 && below > above;
  const width = Math.min(364, card.width - 16, innerWidth - viewportInset * 2);
  node.style.width = `${Math.floor(width)}px`;
  node.style.maxHeight = `${Math.floor(Math.min(320, innerHeight * .44, placeBelow ? below : above))}px`;
  const left = Math.max(viewportInset, Math.min(card.left + 8, innerWidth - width - viewportInset));
  const top = placeBelow ? card.bottom + gap : card.top - gap - node.offsetHeight;
  node.style.left = `${Math.round(left)}px`;
  node.style.top = `${Math.round(top)}px`;
}

function completeCommandToken(command, withArgument) {
  closeComposerPopovers();
  const input = deps.$('message');
  input.value = `/${command.id}${withArgument ? ' ' : ''}`;
  input.focus({ preventScroll: true });
  input.setSelectionRange(input.value.length, input.value.length);
  deps.syncComposerDraft();
}

function openSideChatEntry({ preserveDraft = false } = {}) {
  if (deps.sideMode || !deps.current) return false;
  closeComposerPopovers();
  if (!preserveDraft) {
    deps.$('message').value = '';
    deps.clearDraft();
    deps.resizeComposer();
  }
  deps.composerError('');
  deps.controls();
  deps.openSideChat();
  return true;
}

function desktopCommandCandidates() {
  return commandCatalog().filter(command => !command.terminalOnly && command.kind !== 'skill');
}

function slashCandidates(query) {
  return slashMenuCandidates(query, commandCatalog(), { hasSession: !!deps.current });
}

function commandMenuSignature(candidates) {
  return JSON.stringify(candidates.map(command => [command.id, command.enabled, command.reason]));
}

function commandToken(command, query) {
  const canonical = `/${command.id}`;
  const prefix = query && query.length > 1 ? query : '';
  const alias = prefix && !canonical.startsWith(prefix)
    ? command.aliases?.find(name => `/${name}`.startsWith(prefix))
    : null;
  const value = alias ? `/${alias}` : canonical;
  const token = el('code', 'command-token');
  if (prefix && value.startsWith(prefix)) {
    token.append(el('mark', undefined, value.slice(0, prefix.length)), value.slice(prefix.length));
  } else token.textContent = value;
  return token;
}

function openCommandMenu(candidates = desktopCommandCandidates(), { query = null, previousId = null } = {}) {
  closeComposerPopovers({ notify: false });
  closeMenu();
  const input = deps.$('message');
  const node = el('div', 'menu command-popover');
  node.id = 'command-popover';
  node.dataset.signature = commandMenuSignature(candidates);
  candidates = orderCommandGroups(candidates);
  if (query !== null) node.dataset.query = query;
  const list = el('div', 'command-options');
  list.id = 'command-options';
  list.setAttribute('role', 'listbox');
  list.setAttribute('aria-label', '指令候选');
  list.setAttribute('aria-keyshortcuts', 'ArrowUp ArrowDown Home End');
  const footer = el('div', 'command-footer');
  const detail = el('div', 'command-detail');
  detail.setAttribute('role', 'status');
  const shortcuts = el('div', 'command-shortcuts');
  const navigate = el('span', undefined, '↑↓ 选择');
  const accept = el('span');
  shortcuts.append(navigate, accept, el('span', undefined, 'Esc 关闭'));
  footer.append(detail, shortcuts);
  node.append(list, footer);

  const exact = candidates.find(command => query === `/${command.id}` || command.aliases?.some(alias => query === `/${alias}`));
  let selected = candidates.find(command => command.id === previousId) ?? exact ?? candidates.find(command => command.enabled) ?? candidates[0];
  const buttons = new Map();
  let section;
  let group;
  const requiresArgument = command => command.kind === 'skill' || (command.takesArgument && !command.optionalArgument);
  const directOpen = command => command.id === 'btw' && !deps.sideMode;
  const apply = (command, keyboard) => {
    if (!command.enabled) return;
    if (directOpen(command)) {
      openSideChatEntry({ preserveDraft: query === null });
      return;
    }
    const matchedName = command.id === exact?.id;
    if (requiresArgument(command) || (command.takesArgument && !(keyboard && matchedName))) {
      completeCommandToken(command, true);
      return;
    }
    closeComposerPopovers();
    void executeCommand(command.id, '', { preserveDraft: query === null });
  };

  for (const command of candidates) {
    if (command.group !== group) {
      group = command.group;
      const label = ({ add: '添加', agent: 'Agent', view: '查看', session: '会话', system: '系统', skills: '技能' })[group] ?? '指令';
      section = el('div');
      section.setAttribute('role', 'group');
      section.setAttribute('aria-label', label);
      const heading = el('div', 'menu-heading', label);
      heading.setAttribute('aria-hidden', 'true');
      section.append(heading);
      list.append(section);
    }
    const button = el('button', 'menu-item');
    button.type = 'button';
    button.tabIndex = -1;
    button.id = `command-option-${buttons.size}`;
    button.dataset.commandId = command.id;
    if (command.id === 'bot-transfer') button.id = command.id;
    button.setAttribute('role', 'option');
    button.setAttribute('aria-label', command.label);
    button.disabled = !command.enabled;
    const copy = el('span', 'command-copy');
    const label = el('span', 'command-label');
    const token = commandToken(command, query);
    token.id = `${button.id}-token`;
    button.setAttribute('aria-describedby', token.id);
    label.append(el('span', 'menu-label', command.label), token);
    copy.append(label);
    if (!command.enabled) {
      button.title = command.reason ?? '当前不可用';
      button.setAttribute('aria-disabled', 'true');
      const reason = el('span', 'command-unavailable', button.title);
      reason.id = `${button.id}-reason`;
      button.setAttribute('aria-describedby', `${token.id} ${reason.id}`);
      copy.append(reason);
      if (command.badge) label.append(el('span', 'badge-unconnected', command.badge));
    }
    button.append(iconNode(command.icon ?? 'command', { size: 14 }), copy);
    button.addEventListener('mousedown', event => event.preventDefault());
    button.addEventListener('pointermove', () => {
      if (selected !== command) select(command);
    });
    button.addEventListener('click', () => apply(command, false));
    section.append(button);
    buttons.set(command, button);
  }
  if (!candidates.length) list.append(el('p', 'command-empty', '没有匹配的指令'));

  function select(command, scroll = false) {
    selected = command;
    const active = buttons.get(command);
    node.dataset.selected = command?.id ?? '';
    for (const button of buttons.values()) button.setAttribute('aria-selected', String(button === active));
    if (active) input.setAttribute('aria-activedescendant', active.id);
    else input.removeAttribute('aria-activedescendant');
    detail.textContent = command?.enabled
      ? command.description || command.usage || (requiresArgument(command) ? `补全 /${command.id} 后输入内容` : `已选中 ${command.label}`)
      : command ? `/${command.id} 当前不可用` : '输入命令名称以搜索全部指令';
    accept.textContent = command?.enabled
      ? directOpen(command) ? 'Tab / Enter 打开侧边聊天'
        : requiresArgument(command) ? 'Tab / Enter 补全' : 'Tab 补全 · Enter 执行'
      : '';
    navigate.hidden = candidates.length < 2;
    positionCommandMenu(node);
    if (scroll && command === candidates[0]) list.scrollTop = 0;
    else if (scroll) active?.scrollIntoView({ block: 'nearest' });
  }

  commandPaletteEvents = new AbortController();
  const { signal } = commandPaletteEvents;
  document.addEventListener('keydown', event => {
    if (event.target !== input || composingCommand || event.isComposing || event.keyCode === 229) return;
    if (document.querySelector('dialog[open]')) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeComposerPopovers();
      return;
    }
    if (event.shiftKey && event.key === 'Tab') { closeComposerPopovers(); return; }
    if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return;
    if (candidates.length && ['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
      event.preventDefault();
      const index = candidates.indexOf(selected);
      const offset = event.key === 'ArrowUp' ? -1 : 1;
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? candidates.length - 1
        : (index + offset + candidates.length) % candidates.length;
      select(candidates[next], true);
      return;
    }
    if (event.key === 'Tab' && !selected?.enabled) { closeComposerPopovers(); return; }
    if (!selected && event.key === 'Enter') { closeComposerPopovers(); return; }
    if (!selected || !['Tab', 'Enter'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.key === 'Tab' && !directOpen(selected)) completeCommandToken(selected, requiresArgument(selected));
    else if (selected.enabled) apply(selected, true);
    else {
      deps.composerError(selected.reason ?? '当前不可用');
      positionCommandMenu(node);
    }
  }, { capture: true, signal });
  window.addEventListener('resize', () => positionCommandMenu(node), { signal });
  document.body.append(node);
  input.setAttribute('aria-autocomplete', 'list');
  input.setAttribute('aria-controls', list.id);
  input.focus({ preventScroll: true });
  select(selected, true);
  window.dispatchEvent(new Event('ui-overlay-change'));
}

function openSlashMenu() {
  const input = deps.$('message');
  const raw = input.value;
  if (!deps.sideMode && deps.current && btwEntryInput(raw)) {
    openSideChatEntry();
    return;
  }
  const query = raw.trimStart();
  if (!/^\/[A-Za-z0-9._:-]*$/.test(query)) { closeComposerPopovers(); return; }
  const palette = deps.$('command-popover');
  const previousId = palette?.dataset.query === query ? palette.dataset.selected : null;
  openCommandMenu(slashCandidates(query), { query, previousId });
  if (deps.current) deps.requestSkills({ quiet: true });
  else deps.requestHomeSkills();
}

function refreshCommandMenu() {
  deps.paintComposerCommand();
  const palette = deps.$('command-popover');
  const input = deps.$('message');
  if (!palette || document.activeElement !== input) return;
  const query = palette.dataset.query ?? null;
  if (query !== null && query !== input.value.trimStart()) return;
  const candidates = query === null ? desktopCommandCandidates() : slashCandidates(query);
  if (commandMenuSignature(candidates) === palette.dataset.signature) return;
  openCommandMenu(candidates, { query, previousId: palette.dataset.selected });
}

function closeComposerPopovers({ notify = true } = {}) {
  const node = deps.$('command-popover');
  if (!node) return;
  commandPaletteEvents?.abort();
  commandPaletteEvents = null;
  const input = deps.$('message');
  input.removeAttribute('aria-controls');
  input.removeAttribute('aria-activedescendant');
  input.removeAttribute('aria-autocomplete');
  node.remove();
  if (notify) window.dispatchEvent(new Event('ui-overlay-change'));
}

async function executeCommand(id, argument = '', { preserveDraft = false } = {}) {
  const command = commandCatalog().find(item => item.id === id);
  if (!command?.enabled) { deps.composerError(command?.reason ?? '命令当前不可用'); return; }
  closeComposerPopovers();
  if (id === 'bot-transfer') {
    deps.botNav.transferDraft({ id: deps.current.session.id, source: deps.currentSource, workspace: deps.current.session.repository,
      text: preserveDraft ? deps.$('message').value : argument, scroll: deps.$('conversation-scroll').scrollTop, rightbarOpen: deps.rightbarOpen });
    return;
  }
  if (command.kind === 'skill') {
    // A Skill takes optional arguments; insert the command and let the person
    // finish the instruction instead of sending a bare `/name` immediately.
    deps.$('message').value = `/${id} `;
    deps.$('message').focus();
    deps.controls();
    return;
  }
  if (id === 'goal') {
    // A bare `/goal` edits the composer; `/goal <task>` is the Runtime's typed
    // RunGoal command, never a prose message that only looks like a command.
    const objective = argument.trim();
    if (!objective) { deps.$('message').value = '/goal '; deps.$('message').focus(); return; }
    const head = objective.split(/\s+/)[0].toLowerCase();
    if (head === 'status') {
      const execution = deps.current.session.execution_task;
      const state = execution
        ? execution.user_paused ? '已暂停 · 等待你的指令' : execution.running ? '执行中' : '待继续'
        : collaborationLabel(deps.current.session.collaboration);
      toast(`目标状态：${state}`, { tone: 'info', holdMs: 3200 });
      return;
    }
    if (['clear', 'cancel', 'stop'].includes(head)) {
      deps.action(async () => {
        const wasGoal = (deps.current.session.collaboration ?? 'chat') === 'goal';
        if (wasGoal) await deps.deliver(collaborationCommand(deps.current.session.id, 'chat'));
        if (deps.current.session.execution_task || ['running', 'waiting_user'].includes(deps.current.status)) {
          await deps.deliver({ type: 'cancel_task', session_id: deps.current.session.id });
        }
        await deps.refreshMetadata();
        toast(wasGoal ? '已结束目标模式' : '当前没有进行中的目标', { tone: 'info', holdMs: 2400 });
      }, { onError: deps.composerError, clearGlobal: false });
      return;
    }
    if (deps.botNav.needsRecipient()) { deps.botNav.pickRecipient(); return; }
    deps.action(async () => {
      // A goal may open with pictures; they belong to its opening message.
      if (deps.uploadPending()) { deps.composerError('请先等待图片上传完成'); return; }
      const refs = deps.attachments().filter(item => item.status === 'ready').map(item => item.attachment);
      await deps.deliver({
        type: 'run_goal', session_id: deps.current.session.id, content: objective,
        attachments: refs, require_new_turn: false,
      });
      const sent = new Set(refs.map(ref => ref.id));
      deps.attachmentDrafts.set(deps.draftKey(), deps.attachments().filter(item => !sent.has(item.attachment?.id)));
      deps.renderAttachments();
      deps.pendingSubmit = true;
      deps.$('message').value = '';
      deps.clearDraft();
      deps.resizeComposer();
      await deps.refreshMetadata();
    }, { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (id === 'btw' && deps.botNav.needsRecipient()) { deps.botNav.pickRecipient(); return; }
  if (id === 'side-parent') {
    deps.openSideParentPreview(deps.$('message').value.trim());
    return;
  }
  if (id === 'side-latest') {
    deps.action(async () => {
      await deps.api.includeLatest();
      toast('下次发送将附带最新主进展', { tone: 'success', holdMs: 2200 });
    }, { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (id === 'side-context') {
    deps.action(async () => {
      const context = await deps.api.sideContext();
      await deps.api.removeSideContext();
      toast(context?.quote || context?.summary ? '已移除引用上下文' : '当前没有引用上下文', { tone: 'info', holdMs: 2200 });
    }, { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (!preserveDraft) {
    deps.$('message').value = '';
    deps.clearDraft();
    deps.resizeComposer();
  }
  deps.composerError('');
  deps.controls();
  if (id === 'file') { deps.uploadAttachment(); return; }
  if (id === 'reference') { deps.openRightbarTab('files'); return; }
  if (id === 'secret') { deps.openSecretPaste(); return; }
  if (id === 'btw') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    const question = String(argument ?? '').trim();
    if (!question) {
      if (deps.sideMode) { deps.composerError('用法：/btw <问题>'); return; }
      openSideChatEntry({ preserveDraft });
      return;
    }
    deps.action(async () => {
      await deps.deliver({ type: 'btw', session_id: deps.current.session.id, question });
      toast('侧边提问已发送（只读，不影响主任务）', { tone: 'info', holdMs: 2200 });
    }, { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (id === 'recap') {
    deps.action(() => deps.deliver({ type: 'recap', session_id: deps.current.session.id }), {
      onError: deps.composerError, clearGlobal: false,
    });
    return;
  }
  if (id === 'restore') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(deps.current.status)) { deps.composerError('回合运行中不能恢复检查点，请先停止或等待结束'); return; }
    deps.openCheckpointDialog();
    return;
  }
  if (id === 'recover') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(deps.current.status)) { deps.composerError('回合运行中不能确认中断调用，请先停止或等待结束'); return; }
    deps.action(() => deps.openRecoveryDialog(), { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (id === 'doctor') {
    deps.action(async () => {
      const report = await deps.requestDiagnostics();
      deps.openDiagnosticsDialog(report);
    }, { onError: deps.composerError, clearGlobal: false });
    return;
  }
  // Cross-session memory: one read-only page plus the runtime's typed
  // management commands. None of these becomes a message to the model.
  if (id === 'memory') { deps.openMemoryDialog(); return; }
  if (id === 'remember') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    const note = String(argument ?? '').trim();
    if (!note) {
      // A bare `/remember` primes the composer; the argument is the note.
      deps.$('message').value = '/remember ';
      deps.$('message').focus();
      deps.controls();
      return;
    }
    if (new TextEncoder().encode(note).length > 64 * 1024) { deps.composerError('内容超过 64 KiB 上限'); return; }
    deps.sendMemoryAction({ type: 'remember_memory', content: note }, '记忆写入');
    return;
  }
  if (id === 'dream') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(deps.current.status)) { deps.composerError('回合运行中不能运行记忆整理，请先等待或停止'); return; }
    const mode = String(argument ?? '').trim().toLowerCase();
    if (mode && mode !== 'batch') { deps.composerError('用法：/dream 或 /dream batch'); return; }
    if (mode === 'batch' && deps.memoryView.status && !deps.memoryView.status.batch_dream_enabled) {
      deps.composerError('当前配置未启用批量整理');
      return;
    }
    deps.sendMemoryAction({ type: 'run_memory_dream', batch: mode === 'batch' }, mode === 'batch' ? '批量记忆整理' : '记忆整理');
    return;
  }
  if (id === 'flush') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    if (['running', 'waiting_user'].includes(deps.current.status)) { deps.composerError('回合运行中不能刷新记忆索引，请先等待或停止'); return; }
    deps.sendMemoryAction({ type: 'flush_memory' }, '记忆捕获刷新');
    return;
  }
  if (id === 'trust') { deps.presetPane = 'skills'; deps.openSettings('presets'); return; }
  if (id === 'jump') {
    const requested = String(argument ?? '').trim();
    const turn = /^\d+$/.test(requested) ? Number(requested) : 0;
    const nodes = [...document.querySelectorAll('#conversation .message.user[data-message-id]')];
    if (!Number.isInteger(turn) || turn < 1 || turn > nodes.length) {
      deps.composerError(nodes.length ? `用法：/jump <1-${nodes.length}>` : '当前对话还没有可跳转的回合');
      return;
    }
    nodes[turn - 1].scrollIntoView({ block: 'start', behavior: 'smooth' });
    return;
  }
  if (id === 'permission-contract') {
    if (!deps.current) { deps.composerError('请先选择或新建会话'); return; }
    const argumentText = String(argument ?? '').trim().toLowerCase();
    if (argumentText !== 'v2') { deps.composerError('用法：/permission-contract v2'); return; }
    deps.action(deps.confirmPermissionContract, { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (id === 'feedback') { deps.openFeedbackDialog(); return; }
  if (id === 'diff') {
    if (!deps.current?.session.repository) { deps.composerError('当前会话没有工作区'); return; }
    deps.openRightbarTab('changes');
    deps.requestDiff();
    return;
  }
  if (id === 'review') { deps.openReviewDialog(); return; }
  if (id === 'permission') { openPermissionMenu(deps.$('permission-picker')); return; }
  if (id === 'model') { openModelMenu(deps.$('model-picker')); return; }
  if (id === 'compact') {
    deps.action(async () => {
      await deps.deliver({ type: 'compact_context', session_id: deps.current.session.id });
      toast('已请求压缩上下文', { tone: 'info', holdMs: 2200 });
    });
    return;
  }
  if (id === 'thinking') { openThinkingMenu(deps.$('model-picker')); return; }
  if (id === 'plan') { openCollaborationMenu(deps.$('mode-picker')); return; }
  if (id === 'skills') { deps.presetPane = 'skills'; deps.openSettings('presets'); return; }
  if (id === 'settings' || id === 'theme') { deps.openSettings('general'); return; }
  if (id === 'update') {
    deps.checkForUpdate();
    deps.openSettings('general');
    deps.$('settings-content').querySelector('.desktop-update-indicator')?.scrollIntoView({ block: 'nearest' });
    return;
  }
  if (id === 'exit') { window.close(); return; }
  if (id === 'mcp') { deps.openSettings('mcp'); return; }
  if (id === 'schedules') { deps.openSchedulesPage(); return; }
  if (id === 'help') { openCommandMenu(); return; }
  if (id === 'trace') { document.querySelector('#view-tabs [data-view="trajectory"]')?.click(); return; }
  if (id === 'context') { deps.openTokenStats('context'); return; }
  if (id === 'usage') {
    if (!deps.current?.usage && !(deps.current?.sessionUsage?.requests > 0) && !telemetryProjection(deps.current).goal) { deps.composerError('当前会话还没有用量数据'); return; }
    deps.openTokenStats('usage');
    return;
  }
  if (id === 'find') { deps.openFind(); return; }
  if (id === 'tasks') { deps.openSidebarSearch(); return; }
  if (id === 'new') { void deps.newSession(); return; }
  if (id === 'rename') { deps.beginTitleEdit(); return; }
  if (id === 'fork') {
    const task = deps.tasks.find(deps.selectedTask);
    if (!task) { deps.composerError('当前会话尚未进入任务列表'); return; }
    await deps.action(() => deps.forkTask(task), { onError: deps.composerError, clearGlobal: false });
    return;
  }
  if (id === 'copy') {
    const answers = [...document.querySelectorAll('#conversation .message.assistant .markdown')];
    const text = answers.at(-1)?.innerText ?? '';
    if (!text) { deps.composerError('当前会话还没有可复制的回答'); return; }
    deps.action(() => copyText(deps.api, text));
    return;
  }
  if (id === 'output') {
    const tool = lastToolWithOutput();
    if (!tool) { deps.composerError('当前会话还没有可查看的工具输出'); return; }
    deps.openToolOutput(tool);
    return;
  }
  if (id === 'reload') {
    deps.action(async () => {
      const result = await deps.api.reloadRuntime();
      if (result?.requested) toast('已请求 Runtime 重新加载配置', { tone: 'success', holdMs: 2200 });
      else if (result?.reason === 'no_runtime') toast('当前没有运行中的 Runtime', { tone: 'info', holdMs: 2200 });
      else toast(`重新加载失败：${result?.message ?? '未知原因'}`, { tone: 'error', holdMs: 3600 });
    });
    return;
  }
  deps.composerError(command.reason ?? '命令当前不可用');
}

// Sonnet 5.5's `off` is `between_tools`: only up-front thinking is off while
// thinking between tool calls remains available. Label it from the runtime's
// structured off mode instead of claiming a true disabled state.
function thinkingLabel(thinking, level) {
  return thinkingLevelLabel(level, thinking?.off_mode ?? null);
}

function openThinkingMenu(anchor) {
  // Thinking is session metadata from the Runtime snapshot; the projection
  // never keeps a second copy at the top level.
  const reason = thinkingUnavailableReason();
  if (reason) { deps.composerError(reason); return; }
  const thinking = deps.current.session.thinking;
  openMenu({
    anchor, align: 'end', width: 220,
    items: [
      { heading: 'Thinking' },
      ...thinking.choices.map(level => ({
        label: thinkingLabel(thinking, level),
        checked: thinking.current === level,
        onSelect: () => deps.action(async () => {
          await deps.deliver({ type: 'set_thinking_level', session_id: deps.current.session.id, level });
          await deps.refreshMetadata();
          toast(`Thinking：${thinkingLabel(thinking, level)}`, { tone: 'success', holdMs: 1800 });
        }),
      })),
    ],
  });
}
  return {
    openDirectoryPicker,
    openBotProjectMenu,
    openWorkspaceMenu,
    selectWorkspace,
    modelChoices,
    openModelMenu,
    permissionChoices,
    applyPermission,
    openPermissionMenu,
    collaborationIcon,
    openCollaborationMenu,
    commandCatalog,
    get composingCommand() { return composingCommand; },
    set composingCommand(nextValue) { composingCommand = nextValue; },
    openCommandMenu,
    openSlashMenu,
    refreshCommandMenu,
    closeComposerPopovers,
    executeCommand,
  };
}