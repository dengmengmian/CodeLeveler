/* global document, localStorage */
import { el, iconButton, iconNode, openMenu, toast, confirmDialog, openDialog, closeDialog } from './ui.mjs';
import { RUNTIME_BLOCKING_STATES } from './connection-state.mjs';
import { botModelSummary, createModelCatalog } from './bot-display.mjs';

const $ = id => document.getElementById(id);
const prefsKey = 'codeleveler.botNavigation.v1';
function preferences() {
  let value;
  try { value = JSON.parse(localStorage.getItem(prefsKey)); } catch { /* optional view state */ }
  const ids = list => Array.isArray(list) ? [...new Set(list.filter(id => typeof id === 'string'))] : [];
  const contexts = {};
  if (value?.groupContext && typeof value.groupContext === 'object' && !Array.isArray(value.groupContext)) {
    for (const [id, context] of Object.entries(value.groupContext)) {
      if (typeof id !== 'string' || !context || typeof context !== 'object') continue;
      contexts[id] = {
        workspace: typeof context.workspace === 'string' && context.workspace ? context.workspace : null,
        ...(typeof context.conversationId === 'string' && context.conversationId ? { conversationId: context.conversationId } : {}),
      };
    }
  }
  // Client-local recent navigation. It never writes Bot defaults or Host state
  // and is only updated when the person opens a chat or group conversation.
  const botContexts = {};
  if (value?.botContext && typeof value.botContext === 'object' && !Array.isArray(value.botContext)) {
    for (const [id, context] of Object.entries(value.botContext)) {
      if (typeof id !== 'string' || !context || typeof context !== 'object') continue;
      if (typeof context.sessionId !== 'string' || !context.sessionId
        || typeof context.source !== 'string' || !context.source
        || !['project', 'projectless', 'managed'].includes(context.kind)) continue;
      botContexts[id] = {
        sessionId: context.sessionId, source: context.source, kind: context.kind,
        workspace: typeof context.workspace === 'string' && context.workspace ? context.workspace : null,
      };
    }
  }
  return { pins: ids(value?.pins), recent: ids(value?.recent), folded: value?.folded === true, groupContext: contexts, botContext: botContexts };
}

// Main tags structured IPC failures; contextBridge copies thrown Errors by
// message only, so connectBotProject returns the tag as plain data. Rebuild
// the typed Error in the page so navigation can classify machine codes.
export function restoreBotProjectResult(value) {
  if (!value || typeof value !== 'object' || !Object.hasOwn(value, '__levelerIpcError')) return value;
  const info = value.__levelerIpcError;
  const error = new Error(String(info?.message ?? ''));
  for (const key of ['kind', 'code', 'state', 'nextStep']) {
    if (info?.[key] !== undefined && info?.[key] !== null) error[key] = info[key];
  }
  throw error;
}

export function botConnectionBlocked(frame, switching = false) {
  if (switching && frame.event === 'bots_changed' && frame.data?.reason === 'disconnected') return false;
  const reason = frame.data?.reason || frame.state;
  return ['disconnected', 'reconnecting', 'connecting', 'restore_failed', 'failed', 'closed'].includes(reason)
    || (frame.event === 'connection' && RUNTIME_BLOCKING_STATES.includes(frame.runtime?.state));
}

export function orderedEntries(bots, groups, { pins, recent }) {
  const entries = [...bots.filter(bot => bot.lifecycle !== 'archived'), ...groups];
  const byId = new Map(entries.map(entry => [entry.id, entry]));
  const ordered = [];
  for (const id of [...pins, ...recent]) {
    if (byId.has(id)) ordered.push(byId.get(id));
    byId.delete(id);
  }
  return ordered.concat([...byId.values()].sort((a, b) => b.created_at.localeCompare(a.created_at)));
}

// Labels never serve as routing keys. Extend a short suffix when two
// same-named entries also share the last six characters of their IDs.
export function directoryLabels(entries) {
  const names = new Map();
  for (const entry of entries) {
    if (!names.has(entry.name)) names.set(entry.name, []);
    names.get(entry.name).push(entry.id);
  }
  return entry => {
    const ids = names.get(entry.name);
    if (!ids || ids.length < 2) return entry.name;
    let length = 6;
    while (length < entry.id.length && ids.some(id => id !== entry.id && id.slice(-length) === entry.id.slice(-length))) length++;
    return entry.name + ' · ' + entry.id.slice(-length);
  };
}

export function shortcutSections(bots, groups, prefs) {
  const items = orderedEntries(bots, groups, prefs);
  return { items: items.slice(0, 6), total: items.length };
}

// Host supplies eligibility, group attribution and stable keys. Never infer an
// action from a status, a member name or an old Bot's interaction history.
export function attentionIndex(bots) {
  const rows = [], counts = new Map(), seen = new Set();
  let complete = true;
  for (const bot of bots) {
    if (!Array.isArray(bot.attention)) { complete = false; continue; }
    for (const item of bot.attention) {
      if (!item?.key) { complete = false; continue; }
      if (seen.has(item.key)) continue;
      seen.add(item.key);
      const owner = item.group_id || bot.id;
      rows.push({ ...item, bot, owner });
      counts.set(owner, (counts.get(owner) || 0) + 1);
    }
  }
  return { rows, counts, complete };
}

export function sessionInSource(rows, id, source) {
  if (!source || !id) return undefined;
  return rows.find(row => row.id === id && row.source_id === source);
}

export function transferTargets(bots, groups, workspace) {
  if (!workspace) return [];
  // A transfer target is chosen by the user for THIS confirmed origin
  // project; the target Bot's own default project is irrelevant.
  const active = bots.filter(bot => bot.lifecycle === 'active');
  const ids = new Set(active.map(bot => bot.id));
  return [...active, ...groups.filter(g => g.leader ? ids.has(g.leader) : g.members.some(id => ids.has(id)))];
}

// A selected member is a durable session binding, never a parsed display name.
export function groupRecipient(groups, sessionId, source) {
  if (!sessionId) return null;
  for (const group of groups) {
    if (group.conversations?.length) {
      for (const c of group.conversations) {
        if (!source || c.source_id !== source) continue;
        const member = group.members.find(id => c.member_sessions?.[id] === sessionId);
        if (member) return { group: { ...group, sessions: c.member_sessions }, member };
      }
      continue;
    }
    const member = group.members.find(id => group.sessions[id] === sessionId);
    if (member) return { group, member };
  }
  return null;
}

// Budgets belong to the task at creation. The current group settings may have
// changed, and cached input is already part of the ledger's input total.
export function groupTaskUsage(group, taskId, locale) {
  const task = group.task_usage?.find(row => row.task_id === taskId);
  if (!task?.usage) return null;
  const { usage, budget } = task;
  const estimated = usage.estimated_tokens || 0;
  const tokens = usage.input_tokens + usage.output_tokens + estimated;
  const incomplete = (usage.unmeasured_requests || 0) + (usage.unknown_requests || 0);
  const en = locale === 'en';
  const requests = budget?.max_model_requests != null
    ? usage.requests + '/' + budget.max_model_requests + (en ? ' requests' : ' 次请求')
    : usage.requests + (en ? ' requests (no explicit limit)' : ' 次请求（未设显式上限）');
  const tokenText = budget?.max_model_tokens != null
    ? tokens + '/' + budget.max_model_tokens + ' tokens'
    : tokens + ' tokens';
  const duration = budget?.max_duration_secs != null
    ? task.elapsed_secs + '/' + budget.max_duration_secs + 's' + (en ? ' active' : ' 有效执行')
    : task.elapsed_secs + 's' + (en ? ' active' : ' 有效执行');
  const rows = [
    task.exhausted ? (en ? 'Budget exhausted' : '预算耗尽') : (en ? 'Task usage' : '任务用量'),
    requests,
    tokenText,
    duration,
    task.active_workers + '/' + task.workers + (en ? ' Workers active' : ' 个 Worker 活跃'),
    task.handoffs + (en ? ' handoffs' : ' 次交接'),
  ];
  if ((task.exhausted_dimensions || []).length) {
    rows.push((en ? 'exhausted: ' : '耗尽维度: ') + task.exhausted_dimensions.join(', '));
  }
  if (incomplete > 0) rows.push(en ? 'usage incomplete' : '用量不完整');
  return rows.join(' · ');
}

export async function taskSearch(request, bots, query) {
  try {
    return (await request({ type: 'task_search', query })).tasks;
  } catch (error) {
    // Only an older local bridge can reject the request at deserialization.
    // Authorization, transport and Host errors must remain visible.
    if (!/unknown variant .task_search./.test(error.message)) throw error;
    const pages = await Promise.all(bots.map(b => request({ type: 'task_list', bot_ref: b.id, include_closed: true })));
    return pages.flatMap(page => page.tasks).filter(t =>
      [t.title, t.description].join(' ').toLowerCase().includes(query));
  }
}

export function botSidebar({ api, locale, session, sessionScope, openSession, manage, repaint, busy, openingSession, directoryChanged, consumeMention, syncTasks, onDirectory, switchProject, appendDraft, headerChanged, workspace, catalog: sharedCatalog = null, folder = null, defaultModel = null }) {
  const ui = (zh, en) => locale() === 'en' ? en : zh;
  const modelCatalog = sharedCatalog || (typeof api?.listModels === 'function' ? createModelCatalog(api) : null);
  let modelCatalogRequested = false;
  const prefs = preferences();
  const quick = $('bot-shortcuts');
  let shortcutRecent = prefs.recent;
  let sourceId, attaching = false, opening;
  let deferredDisconnect = false;
  let choice;
  let bots = [], groups = [], transcript = null, selected = null;
  let epoch = 0, navigating = 0, refreshTimer, sessionId;
  let directoryState = 'idle';
  let liveDialog, listRender, requestVersion = 0;
  let attention = attentionIndex([]);
  const membersById = new Map();
  let label = directoryLabels([]);
  const bot = id => membersById.get(id);
  const display = id => bot(id) ? label(bot(id)) : ui('已移除', 'Removed');
  function setDirectory(items, teams) {
    bots = items;
    attention = attentionIndex(items);
    groups = teams;
    membersById.clear();
    for (const item of items) membersById.set(item.id, item);
    label = directoryLabels([...bots.filter(b => b.lifecycle !== 'archived'), ...groups]);
  }
  const entries = () => orderedEntries(bots, groups, prefs);
  const error = e => toast(e.message, { tone: 'error', holdMs: 4000 });
  const active = () => groupRecipient(groups, session(), sourceId);
  const sessionOwner = id => sourceId && bots.find(b => b.sessions?.some(s => s.session_id === id && s.source_id === sourceId));
  const conversation = binding => binding?.group.conversations?.find(c =>
    c.source_id === sourceId && c.member_sessions?.[binding.member] === session());
  const currentTranscript = (binding = active()) => transcript && transcript.id === binding?.group.id &&
    transcript.sessions?.[binding.member] === session() &&
    (!conversation(binding) || transcript.conversations?.[0]?.id === conversation(binding).id);
  const needsRecipient = (binding = active()) => {
    if (!binding) return false;
    const { group, member } = binding;
    if (bot(member)?.lifecycle !== 'active') return true;
    if (group.mode === 'collaborative' || (group.mode === 'leader' && group.leader === member)) return false;
    return !choice || choice.sid !== group.sessions[member] || choice.version !== group.version;
  };
  const save = () => {
    try { localStorage.setItem(prefsKey, JSON.stringify(prefs)); }
    catch { toast(ui('未能保存导航偏好', 'Navigation preferences were not saved'), { tone: 'error' }); }
  };
  async function request(command) {
    const result = await api.bots({ request: command, query_id: crypto.randomUUID() });
    if (!result || result.type === 'error') throw new Error(result?.message || ui('Bot 请求失败', 'Bot request failed'));
    return result;
  }
  function avatar(entry) {
    if (entry.members) {
      const pair = el('span', 'bot-pair');
      for (const id of entry.members.slice(0, 2)) pair.append(avatar(bot(id) || { name: '?', id }));
      return pair;
    }
    const node = el('span', 'bot-initial', Array.from(entry.name.trim())[0]?.toUpperCase() || '?');
    node.dataset.hue = String([...entry.id].reduce((a, b) => a + b.charCodeAt(0), 0) % 4);
    node.setAttribute('aria-hidden', 'true');
    return node;
  }
  let visiting = false;
  function syncNavigation() {
    const disabled = attaching || visiting || openingSession();
    $('nav-bots').disabled = disabled;
    for (const button of document.querySelectorAll('#bot-shortcuts .bot-quick, #bot-directory .bot-quick')) {
      button.disabled = disabled;
    }
  }
  let routedTarget = null;
  function noteRuntimeSwitch(targetWorkspace, source) {
    if (!source) return;
    sourceId = source;
    routedTarget = { target: targetWorkspace, source };
  }
  async function visit(entry, recipient, transfer, newSession = false, options = {}) {
    if (directoryState !== 'ready' || attaching || visiting || busy()) return;
    // A click during navigation must never edit the previous group or Bot.
    visiting = true;
    syncNavigation();
    $('bot-controls').inert = $('header-crumbs').inert = true;
    try { return await openEntry(entry, recipient, transfer, newSession, options); }
    finally {
      visiting = false;
      syncNavigation();
      $('bot-controls').inert = $('header-crumbs').inert = false;
    }
  }
  const runtimeWorkspace = (workspace, kind) => kind === 'projectless' || kind === 'managed' ? null : (workspace || null);
  const placementFor = (ws, kind) => kind === 'projectless' || kind === 'managed'
    ? { kind: 'projectless' } : ws ? { kind: 'project', path: ws } : { kind: 'projectless' };
  async function routeRuntime(targetWorkspace, force = false) {
    if (!force && sourceId && routedTarget?.source === sourceId && routedTarget.target === targetWorkspace) return sourceId;
    if (!force && (workspace() || null) === targetWorkspace && sourceId) return sourceId;
    let source;
    try { source = await switchProject(targetWorkspace); }
    catch (e) {
      // Main preserves the Host's structured errno as a machine code.
      if (e?.code !== 'EACCES') throw e;
      throw new Error(ui('连接被拒绝，请检查本地目录的访问权限后重试。',
        'Access denied. Check local folder permissions and try again.'), { cause: e });
    }
    if (!source) return null;
    noteRuntimeSwitch(targetWorkspace, source);
    await refreshAttachment();
    return source;
  }
  async function openEntry(entry, recipient, transfer, newSession = false, options = {}) {
    if (!entry.members && entry.lifecycle !== 'active') return manage({ selectedBot: entry.id, view: 'settings' });
    const member = entry.members ? recipient || entry.leader || entry.members.find(id => bot(id)?.lifecycle === 'active') : entry.id;
    const target = bot(member);
    if (!target || target.lifecycle !== 'active') {
      error(new Error(entry.leader && !recipient
        ? ui('负责人不可用，请在群组设置中重新选择。', 'Leader unavailable. Choose another in group settings.')
        : ui('当前没有可用成员', 'No available member')));
      return;
    }
    const version = ++navigating, scope = epoch;
    const explicitWorkspace = Object.hasOwn(options, 'workspace');
    try {
      const groupOpen = !!entry.members;
      let targetWorkspace;
      let targetKind = 'project';
      let source = sourceId;
      let directSession = null;
      let requestedConversationId = options.newConversation ? undefined : options.conversationId;
      let groupConversation = null;
      if (transfer?.workspace !== undefined) {
        // A handoff executes in the origin project the user explicitly
        // confirmed, never silently in the target Bot's default project.
        targetWorkspace = transfer.workspace || null;
        targetKind = targetWorkspace ? 'project' : 'projectless';
        // Switching the already active Host would detach the origin session
        // before openSession can revalidate it and append the confirmed draft.
        if (!source || source !== transfer.source || session() !== transfer.id || workspace() !== targetWorkspace) {
          throw new Error(ui('来源会话已更改，请重新交接。', 'The source session changed. Start the handoff again.'));
        }
      } else if (groupOpen) {
        if (options.workspaceKind === 'managed') {
          error(new Error(ui('群聊不支持会话工作目录，请选择项目或无项目。', 'Groups use a project or no-project context, not a session folder.')));
          return;
        }
        if (options.managedBase) {
          error(new Error(ui('群聊不支持会话工作目录，请选择项目或无项目。', 'Groups use a project or no-project context, not a session folder.')));
          return;
        }
        if (explicitWorkspace) {
          targetWorkspace = options.workspace || null;
          targetKind = options.workspaceKind || (targetWorkspace ? 'project' : 'projectless');
          source = await routeRuntime(runtimeWorkspace(targetWorkspace, targetKind), !session() || (workspace() || null) !== runtimeWorkspace(targetWorkspace, targetKind) || !sourceId);
          if (!source) return;
        } else {
          const recent = prefs.groupContext?.[entry.id];
          groupConversation = recent?.conversationId
            ? entry.conversations?.find(c => c.id === recent.conversationId) : null;
          const preferred = groupConversation ? (groupConversation.workspace ?? null)
            : recent ? recent.workspace : (workspace() || null);
          const preferredKind = groupConversation?.workspace_kind || (preferred ? 'project' : 'projectless');
          if (recent?.conversationId) requestedConversationId = recent.conversationId;
          try {
            source = await routeRuntime(runtimeWorkspace(preferred, preferredKind), !session() || recent !== undefined || !sourceId);
          } catch (e) {
            if (!recent) throw e;
            throw new Error(ui('原项目当前不可用，请恢复项目后重试。', 'The original project is unavailable. Restore the folder and try again.'));
          }
          if (!source) return;
          targetWorkspace = preferred;
          targetKind = preferredKind;
        }
      } else {
        const recent = !transfer && !newSession && !explicitWorkspace ? prefs.botContext?.[entry.id] : null;
        if (recent) {
          const known = entry.sessions?.find(s => s.session_id === recent.sessionId
            && s.source_id === recent.source && !s.archived);
          if (!known) {
            error(new Error(ui('上次访问的会话已失效，请从历史会话选择或开始新会话。', 'Your last conversation is no longer available. Choose one from history or start a new conversation.')));
            manage({ selectedBot: entry.id, view: 'history' });
            return;
          }
          targetWorkspace = recent.workspace ?? null;
          targetKind = recent.kind;
          try {
            source = await routeRuntime(runtimeWorkspace(targetWorkspace, targetKind), !session() || (workspace() || null) !== runtimeWorkspace(targetWorkspace, targetKind) || !sourceId);
          } catch (e) {
            error(e);
            manage({ selectedBot: entry.id, view: 'history' });
            return;
          }
          if (!source) return;
          if (source !== recent.source) {
            error(new Error(ui('原项目当前不可用，无法恢复上次会话。', 'The original project is unavailable, so the last conversation cannot be restored.')));
            manage({ selectedBot: entry.id, view: 'history' });
            return;
          }
          directSession = recent;
        } else if (explicitWorkspace || options.managedBase) {
          if (options.managedBase) {
            targetWorkspace = null;
            targetKind = 'managed';
          } else {
            targetWorkspace = options.workspace || null;
            targetKind = options.workspaceKind || (targetWorkspace ? 'project' : 'projectless');
          }
          const want = runtimeWorkspace(targetWorkspace, targetKind);
          source = await routeRuntime(want, !session() || (workspace() || null) !== want || !sourceId);
          if (!source) return;
        } else {
          targetWorkspace = target.config.default_workspace || null;
          targetKind = targetWorkspace ? 'project' : 'projectless';
          const want = runtimeWorkspace(targetWorkspace, targetKind);
          if (!session() || (workspace() || null) !== want || !sourceId) {
            source = await routeRuntime(want, true);
            if (!source) return;
            entry = bot(entry.id);
            if (!entry) throw new Error(ui('Bot 不可用', 'Bot unavailable'));
          }
        }
      }
      const current = bot(member);
      if (!current || current.lifecycle !== 'active') throw new Error(ui('当前没有可用成员', 'No available member'));
      let sid;
      if (!directSession) {
        let result;
        if (groupOpen) {
          const openGroup = conversationId => request({
            type: 'group_open', group_id: entry.id, member,
            ...(conversationId ? { conversation_id: conversationId } : {}),
            placement: placementFor(targetWorkspace, targetKind),
            new_conversation: !!options.newConversation && !conversationId,
          });
          result = await openGroup(requestedConversationId);
        } else {
          result = await request({
            type: 'open_chat', bot_ref: entry.id,
            new_session: newSession || !!options.newConversation || !!options.managedBase,
            placement: options.managedBase
              ? { kind: 'session_workspace', base: options.managedBase }
              : placementFor(targetWorkspace, targetKind),
            request_id: crypto.randomUUID(),
          });
        }
        if (version !== navigating || scope !== epoch) return;
        sid = result.group ? result.group.sessions[member] : result.session_id;
        if (!sid) throw new Error(ui('会话不可用', 'Session unavailable'));
        if (result.group) {
          groups = groups.map(g => g.id === entry.id ? result.group : g);
          transcript = result.group;
          choice = recipient ? { sid, version: result.group.version } : null;
          const picked = result.group.conversations?.find(c => c.source_id === source && c.member_sessions?.[member] === sid)
            || result.group.conversations?.find(c => c.id === requestedConversationId);
          prefs.groupContext[entry.id] = { workspace: targetWorkspace, ...(picked ? { conversationId: picked.id } : {}) };
          save();
        }
      } else {
        sid = directSession.sessionId;
        targetWorkspace = directSession.workspace ?? null;
        targetKind = directSession.kind;
        source = directSession.source;
        if (!source) return;
      }
      const sessionKind = targetKind === 'projectless' ? 'projectless'
        : targetKind === 'managed' ? 'managed' : 'project';
      // The session can open before a newly created Home reaches the directory.
      opening = { sid, id: entry.id };
      const opened = await openSession(sid, targetWorkspace, {
        label: entry.name, view: { selectedBot: member }, shortcut: true, transfer,
        source: source || sourceId || undefined, kind: sessionKind,
        valid: () => version === navigating && scope === epoch && !busy(),
      });
      if (!opened || version !== navigating) return;
      if (!groupOpen) {
        prefs.botContext[entry.id] = {
          sessionId: sid, source: source || sourceId, kind: sessionKind, workspace: targetWorkspace,
        };
      }
      selected = entry.id;
      prefs.recent = [selected, ...prefs.recent.filter(id => id !== selected)].slice(0, 200);
      if (![...document.querySelectorAll('.bot-sections [data-entry-id]')].some(row => row.dataset.entryId === selected)) shortcutRecent = prefs.recent;
      save();
      if (groupOpen) renderRecipient(active());
      draw();
      $(needsRecipient() ? 'group-recipient' : 'message').focus();
      return true;
    } catch (e) { error(e); }
    finally { if (version === navigating) opening = null; }
  }
  const cancellationNote = _group =>
    ui(' 系统将请求取消仍由 Bot 管理的活动交接 Worker。已接管的 Worker 不受影响。',
      ' Cancellation will be requested for active handoffs managed by Bots. Workers you took over are unaffected.');
  function menu(anchor, entry, point) {
    const pinned = prefs.pins.includes(entry.id);
    const items = [{
      label: pinned ? ui('取消置顶', 'Unpin') : ui('置顶', 'Pin'), icon: 'pin',
      onSelect() {
        prefs.pins = pinned ? prefs.pins.filter(id => id !== entry.id) : [entry.id, ...prefs.pins];
        save(); draw();
      },
    }];
    if (entry.members) {
      const member = entry.leader || entry.members.find(id => bot(id)?.lifecycle === 'active');
      items.push({ label: ui('群组任务', 'Group tasks'), icon: 'list', disabled: !member,
        onSelect: () => manage({ selectedBot: member, groupId: entry.id, view: 'tasks' }) });
      items.push({ label: ui('群组设置', 'Group settings'), icon: 'settings', onSelect: () => edit(entry) });
      items.push({ label: ui('解散群组', 'Dissolve group'), danger: true, onSelect: async () => {
        if (!await confirmDialog({
          title: ui('解散群组？', 'Dissolve group?'),
          body: ui('将关闭该群组，不会删除成员 Bot 和私聊。', 'The group will close. Member Bots and private chats are kept.') + cancellationNote(entry),
          confirm: ui('解散', 'Dissolve'), cancel: ui('取消', 'Cancel'), danger: true,
        })) return;
        try { await request({ type: 'group_dissolve', group_id: entry.id, expected_version: entry.version }); await refresh(); }
        catch (e) { error(e); }
      } });
    } else {
      const settings = lifecycleAction => manage({ selectedBot: entry.id, view: 'settings', lifecycleAction });
      const paused = entry.lifecycle !== 'active';
      items.push(
        { label: ui('管理助手', 'Manage assistant'), icon: 'settings', onSelect: () => settings() },
        { label: ui('历史会话', 'History'), icon: 'history', onSelect: () => manage({ selectedBot: entry.id, view: 'history' }) },
        { label: ui('任务', 'Tasks'), icon: 'list', onSelect: () => manage({ selectedBot: entry.id, view: 'tasks' }) },
        { label: ui('自动化', 'Automations'), icon: 'automation', onSelect: () => manage({ selectedBot: entry.id, view: 'automations' }) },
        { label: paused ? ui('恢复', 'Resume') : ui('暂停', 'Pause'), onSelect: () => settings(paused ? 'resume-bot' : 'pause-bot') },
        { label: ui('删除', 'Delete'), danger: true, onSelect: () => settings('delete-bot') },
      );
      items.push({ label: ui('邀请其他 Bot 建群', 'Create group with Bots'), icon: 'plus', onSelect: () => edit(null, entry.id) });
    }
    openMenu({ anchor, items, point, width: 200 });
  }

  async function loadModelCatalog() {
    if (!modelCatalog || modelCatalogRequested) return;
    const current = modelCatalog.state(null);
    if (current.status === 'ready' || current.status === 'loading') return;
    modelCatalogRequested = true;
    try { await modelCatalog.load(null); }
    catch { modelCatalogRequested = false; return; }
    if (directoryState === 'ready') draw();
  }
  function modelCatalogFor(entry) {
    const path = entry.config?.default_workspace || '';
    const shared = typeof defaultModel === 'function' ? defaultModel() : null;
    const fallback = shared ? { models: null, default_model: shared, thinking: [] } : null;
    if (path) {
      const key = folder?.(path)?.id;
      const cached = key && modelCatalog ? modelCatalog.ready(key) : null;
      if (cached) return cached;
      if (shared && workspace?.() === path) return fallback;
      return null;
    }
    return (modelCatalog ? modelCatalog.ready(null) : null) || fallback;
  }

  function row(entry, dialog, existing) {
    const wrapper = existing || el('div', 'bot-quick-row');
    wrapper.dataset.entryId = entry.id;
    wrapper.dataset.entryType = entry.members ? 'group' : 'bot';
    const button = wrapper.firstElementChild || el('button', 'bot-quick');
    button.type = 'button';
    const name = label(entry);
    const modelInfo = entry.members ? null : botModelSummary(entry, modelCatalogFor(entry), ui);
    button.dataset.tooltip = modelInfo ? `${name} · ${modelInfo.tooltip}` : name;
    button.setAttribute('aria-label', name);
    button.setAttribute('aria-description', entry.members ? ui('群组', 'Group') : 'Bot');
    if (entry.id === selected) wrapper.setAttribute('aria-current', 'true');
    else wrapper.removeAttribute('aria-current');
    const contents = [avatar(entry), el('span', 'bot-quick-name', name)];
    if (modelInfo) {
      const model = el('span', 'bot-quick-model' + (modelInfo.unavailable ? ' unavailable' : ''), modelInfo.text);
      model.dataset.model = modelInfo.inherit ? 'inherit' : 'explicit';
      model.title = modelInfo.tooltip;
      contents.push(model);
    }
    if (!entry.members && (entry.lifecycle !== 'active' || !entry.config.default_workspace)) {
      const note = el('span', 'bot-quick-note', entry.lifecycle === 'archived' ? ui('已归档', 'Archived') : entry.lifecycle === 'paused' ? ui('已暂停', 'Paused') : ui('无项目', 'No project'));
      note.title = entry.config.default_workspace || ui('无默认项目', 'No default project');
      contents.push(note);
    }
    if (prefs.pins.includes(entry.id)) contents.push(iconNode('pin', { size: 13 }));
    const members = entry.members ? entry.members.map(bot).filter(Boolean) : [entry];
    const sessions = new Set(entry.members ? Object.values(entry.sessions) : groups.flatMap(g => Object.values(g.sessions)));
    const matches = sid => entry.members ? sessions.has(sid) : !sessions.has(sid);
    const pending = attention.counts.get(entry.id);
    if (!pending && members.some(b => b.sessions?.some(s => matches(s.session_id) && s.runtime_state === 'running'))) {
      const dot = el('span', 'bot-dot working');
      dot.setAttribute('aria-label', ui('工作中', 'Working'));
      contents.push(dot);
    }
    if (button.children.length !== contents.length || contents.some((node, i) => !node.isEqualNode(button.children[i]))) {
      button.replaceChildren(...contents);
    }
    if (!existing) {
      wrapper.append(button);
      wrapper.append(iconButton('more', ui('更多操作', 'More'), { size: 14 }));
    }
    let badge = wrapper.querySelector('.bot-mini');
    if (pending) {
      if (!badge) {
        badge = el('button', 'bot-mini warn');
        badge.type = 'button';
        wrapper.insertBefore(badge, wrapper.lastElementChild);
      }
      setBadge(badge, pending, name);
      badge.onclick = () => { if (dialog) closeDialog(dialog); manage({ view: 'needs', attentionOwner: entry.id }); };
    } else badge?.remove();
    const more = () => {
      const rect = wrapper.getBoundingClientRect();
      if (dialog) closeDialog(dialog);
      menu(wrapper, entry, dialog && { x: rect.left, y: rect.top });
    };
    wrapper.lastElementChild.setAttribute('aria-label', ui('更多操作', 'More'));
    wrapper.lastElementChild.onclick = more;
    button.onclick = () => { if (dialog) closeDialog(dialog); void visit(entry).catch(error); };
    button.oncontextmenu = event => { event.preventDefault(); more(); };
    return wrapper;
  }

  function setBadge(button, count, name) {
    const value = count == null ? '?' : String(count);
    const purpose = count == null ? ui('待处理数量暂不可用', 'Pending count unavailable')
      : ui('待我处理 ', 'Needs you ') + value;
    button.dataset.count = count == null ? 'unknown' : value;
    button.dataset.tooltip = name + ' · ' + purpose;
    button.setAttribute('aria-label', button.dataset.tooltip);
    if (button.textContent !== value) button.textContent = value;
  }

  function draw() {
    const total = bots.length + groups.length;
    const fold = $('bot-fold');
    const expanded = total ? String(!prefs.folded) : null;
    if (!fold.firstElementChild || fold.getAttribute('aria-expanded') !== expanded) {
      fold.disabled = !total;
      fold.replaceChildren(iconNode('bot'), el('span', '', 'Bots'));
      if (total) {
        fold.setAttribute('aria-expanded', expanded);
        fold.append(iconNode(prefs.folded ? 'chevronRight' : 'chevronDown', { size: 13 }));
      } else fold.removeAttribute('aria-expanded');
    }
    if (total) fold.dataset.tooltip = prefs.folded ? ui('展开 Bots', 'Expand Bots') : ui('折叠 Bots', 'Collapse Bots');
    else delete fold.dataset.tooltip;
    fold.dataset.locale = locale();
    const add = $('bot-add');
    add.dataset.tooltip = directoryState === 'failed'
      ? ui('Bots 加载失败，可重试或新建', 'Could not load Bots. Retry or create a Bot or group.')
      : ui('新建 Bot 或群组', 'New Bot or group');
    add.setAttribute('aria-label', add.dataset.tooltip);
    const inbox = $('nav-needs');
    const pending = directoryState === 'ready' && attention.complete ? attention.rows.length : null;
    setBadge(inbox, pending, 'Bots');
    inbox.hidden = !total || pending === 0;
    inbox.disabled = directoryState !== 'ready';
    const { items } = shortcutSections(bots, groups, { pins: prefs.pins, recent: shortcutRecent });
    quick.hidden = prefs.folded || !total;
    const existing = new Map([...quick.children].map(node => [node.dataset.entryId, node]));
    const rows = items.map(entry => row(entry, null, existing.get(entry.id)));
    if (rows.length !== quick.children.length || rows.some((node, i) => node !== quick.children[i])) quick.replaceChildren(...rows);
    const more = $('nav-bots');
    more.hidden = prefs.folded || !total;
    const text = ui('查看全部', 'View all') + ' (' + total + ')';
    if (more.textContent !== text) more.textContent = text;
    listRender?.();
    syncNavigation();
  }

  function createMenu(anchor, dialog) {
    const select = fn => () => { if (dialog) closeDialog(dialog); fn(); };
    const items = [
      { label: ui('新建 Bot', 'New Bot'), icon: 'bot', onSelect: select(() => manage({ modal: { type: 'new-bot', workspace: workspace() || null } })) },
      { label: ui('创建群组', 'Create group'), icon: 'network', onSelect: select(() => edit(null)) },
    ];
    if (directoryState === 'failed') {
      items.push({ divider: true }, { heading: ui('Bots 加载失败', 'Could not load Bots') },
        { label: ui('重试加载', 'Retry loading'), icon: 'refresh', onSelect: () => {
          if (directoryState === 'failed') void connect({ reportFailure: true });
        } });
    } else if (directoryState === 'loading') {
      items.push({ heading: ui('正在加载 Bots…', 'Loading Bots…') });
    }
    openMenu({ anchor, width: 190, items });
  }

  function dialogBox(id, title) {
    if (liveDialog) closeDialog(liveDialog);
    const dialog = el('dialog', 'bot-sheet');
    dialog.id = id;
    dialog.setAttribute('aria-label', title);
    const head = el('div', 'bot-modal-head');
    head.append(el('h3', '', title), iconButton('close', ui('关闭', 'Close'), { onClick: () => closeDialog(dialog) }));
    dialog.append(head);
    liveDialog = dialog;
    return dialog;
  }
  function openSheet(dialog, { initialFocus = null } = {}) {
    openDialog(dialog, {
      initialFocus,
      removeOnClose: true,
      onClose: () => {
        if (liveDialog === dialog) { liveDialog = null; listRender = null; }
      },
    });
  }
  function showAll() {
    const dialog = dialogBox('bot-directory', 'Bots');
    const search = el('input');
    search.type = 'search';
    search.placeholder = ui('搜索名称或职责', 'Search names or responsibilities');
    search.setAttribute('aria-label', search.placeholder);
    const filter = el('select');
    filter.setAttribute('aria-label', ui('类型', 'Type'));
    for (const label of [ui('全部', 'All'), 'Bot', ui('群组', 'Groups'), ui('已暂停', 'Paused'), ui('无默认项目', 'No default project'), ui('已归档', 'Archived'), ui('待我处理', 'Needs you')]) filter.append(el('option', '', label));
    const list = el('div', 'bot-sheet-list');
    const bar = el('div', 'bot-nav');
    bar.append(search, filter);
    const add = el('button', 'button secondary small', ui('新建', 'New'));
    add.setAttribute('aria-haspopup', 'menu');
    add.onclick = () => createMenu(add, dialog);
    bar.append(add);
    const history = el('button', 'button secondary small bot-attention-history', ui('待处理与历史记录', 'Needs you and history'));
    history.onclick = () => { closeDialog(dialog); manage({ view: 'needs' }); };
    dialog.append(bar, list, history);
    listRender = () => {
      const q = search.value.trim().toLowerCase();
      const matches = entries().concat(bots.filter(b => b.lifecycle === 'archived')).filter(item =>
        [true, !item.members, !!item.members, item.lifecycle === 'paused', !item.members && !item.config.default_workspace, item.lifecycle === 'archived', attention.counts.has(item.id)][filter.selectedIndex] &&
        [item.name, item.description, item.config?.default_workspace, ...Object.values(item.roles || {})].join(' ').toLowerCase().includes(q));
      const existing = new Map([...list.children].map(node => [node.dataset.entryId, node]));
      const rows = matches.map(item => row(item, dialog, existing.get(item.id)));
      if (!rows.length || rows.length !== list.children.length || rows.some((node, i) => node !== list.children[i])) list.replaceChildren(...rows);
      if (!matches.length) list.textContent = filter.selectedIndex === 6 && !attention.complete
        ? ui('暂时无法读取全部事项。', 'Some items are unavailable.') : ui('没有匹配项', 'No matches');
    };
    search.oninput = filter.onchange = listRender;
    // A native search input consumes Escape to clear its own value, which
    // would leave the directory open. Close through closeDialog instead so the
    // dialog session cleanup and focus restoration match the close button.
    search.addEventListener('keydown', event => {
      if (event.key !== 'Escape' || event.isComposing || event.keyCode === 229) return;
      // An open menu or an earlier handler already owns this key press.
      if (event.defaultPrevented || !dialog.open) return;
      event.preventDefault();
      event.stopPropagation();
      closeDialog(dialog, 'cancel');
    });
    listRender();
    openSheet(dialog, { initialFocus: search });
  }
  function edit(group, invite) {
    const dialog = dialogBox('bot-group-create', group ? ui('群组设置', 'Group settings') : ui('创建群组', 'Create group'));
    const form = el('form');
    const name = el('input');
    name.type = 'text'; name.required = !!group; name.maxLength = 80;
    name.placeholder = ui('群组名称', 'Group name');
    name.setAttribute('aria-label', name.placeholder);
    name.value = group?.name || '';
    const request_id = crypto.randomUUID();
    const members = new Map();
    const list = el('div', 'bot-sheet-list');
    // A budget or role edit must not reorder members based on recent Bot activity.
    const current = new Set(group?.members);
    const candidates = [...current].map(bot).filter(Boolean).concat(bots.filter(b => !current.has(b.id)));
    for (const item of candidates.filter(b => b.lifecycle === 'active' || current.has(b.id))) {
      const line = el('div', 'bot-nav');
      const label = el('label', 'bot-quick');
      const check = el('input');
      check.type = 'checkbox';
      check.checked = current.has(item.id) || invite === item.id;
      label.append(check, avatar(item), el('span', 'bot-quick-name', display(item.id)));
      const role = el('input');
      role.placeholder = ui('群内职责（可选）', 'Role (optional)');
      role.setAttribute('aria-label', display(item.id) + ' · ' + role.placeholder);
      role.maxLength = 256;
      role.value = group?.roles?.[item.id] || '';
      line.append(label);
      line.append(role);
      list.append(line);
      members.set(item.id, { check, role });
    }
    if (!group && members.size < 2) {
      const explain = el('p', 'bot-muted', ui('创建群组需要至少两个已启用的 Bot。请先新建 Bot 或恢复已暂停的成员。',
        'A group needs at least two active Bots. Create a Bot or resume a paused member first.'));
      const create = el('button', 'button primary bot-create-member', ui('新建 Bot', 'New Bot'));
      create.onclick = () => { closeDialog(dialog); manage({ modal: { type: 'new-bot' } }); };
      dialog.append(explain, create);
      openSheet(dialog, { initialFocus: create });
      return;
    }
    const mode = el('select'), leader = el('select');
    mode.setAttribute('aria-label', ui('协作模式', 'Mode'));
    leader.setAttribute('aria-label', ui('负责人', 'Leader'));
    for (const [key, text] of [['manual', ui('手动指定', 'Manual')], ['collaborative', ui('自主协作', 'Collaborative')], ['leader', ui('负责人协调', 'Leader')]]) {
      const option = el('option', '', text);
      option.value = key;
      mode.append(option);
    }
    mode.value = group?.mode || 'manual';
    const note = el('p', 'bot-muted');
    const submit = el('button', 'button primary', group ? ui('保存', 'Save') : ui('创建', 'Create'));
    const message = el('p', 'bot-error');
    message.hidden = true;
    const budgetInputs = [];
    const budget = el('details', 'group-budget');
    const budgetError = el('p', 'bot-error');
    budgetError.setAttribute('role', 'status');
    {
      const fields = el('div', 'group-budget-fields');
      for (const [key, label, max] of [
        ['max_model_requests', ui('请求阈值', 'Request threshold'), 400],
        ['max_model_tokens', ui('Token 阈值', 'Token threshold'), 50000000],
        ['max_duration_secs', ui('有效执行时长（秒）', 'Active duration (s)'), 86400],
      ]) {
        const input = el('input');
        Object.assign(input, { type: 'number', name: key, min: '1', max, placeholder: ui('未设置', 'Not set'), value: group?.budget?.[key] ?? '' });
        const field = el('label', '', label);
        field.append(input);
        fields.append(field);
        budgetInputs.push(input);
      }
      budget.append(el('summary', '', ui('每个新任务的协作预算（可选）', 'Collaboration budget per new task (optional)')), fields,
        el('p', 'bot-muted', ui('仅影响新任务；留空的维度不设上限，全部留空保存会清除显式预算。主会话与所属 Worker 共享预算，按已记录用量判断，在途请求可能超出阈值；时长只计有效执行，不含未开始与澄清/审批等待。已创建的任务保留其快照，请在其任务中调整或清除。',
          'Only new tasks are affected. Blank dimensions have no limit; saving all blank clears the explicit budget. The main session and its Workers share a budget based on recorded usage; requests in flight can exceed thresholds. Duration counts active execution only, excluding pre-start and clarification/approval waits. Existing tasks keep their snapshot; adjust or clear it on the task.')), budgetError);
    }
    const chosen = () => [...members.keys()].filter(id => members.get(id).check.checked);
    function update() {
      const ids = chosen();
      const prior = leader.options.length ? leader.value : group?.leader;
      leader.hidden = mode.value !== 'leader';
      const prompt = el('option', '', ui('选择负责人', 'Choose a leader'));
      prompt.value = '';
      leader.replaceChildren(prompt, ...ids.map(id => {
        const option = el('option', '', display(id));
        option.value = id;
        option.disabled = bot(id)?.lifecycle !== 'active';
        option.selected = !option.disabled && prior === id;
        return option;
      }));
      for (const { check, role } of members.values()) role.disabled = !check.checked;
      const invalid = budgetInputs.find(input => input.value.trim() !== '' && !input.validity.valid);
      budget.classList.toggle('invalid', !!invalid);
      budgetError.hidden = !invalid;
      if (invalid) budgetError.textContent = ui('请输入 1 到 ' + invalid.max + ' 之间的整数，或留空表示不设该维度。', 'Enter a whole number from 1 to ' + invalid.max + ', or leave blank for no limit.');
      if (!group) name.placeholder = groupName() || ui('群组名称（可选）', 'Group name (optional)');
      submit.disabled = !!invalid || (group && !name.value.trim()) || ids.length < 2 || ids.length > 12 || (!leader.hidden && !leader.value);
      note.textContent = ui('选择 2–12 个成员（默认项目可以不同）。群聊内容向群成员共享，私聊独立。', 'Choose 2–12 members (their default projects may differ). Group messages are shared. Private chats stay separate.');
      if (mode.value === 'leader') note.textContent += ui(' 仅负责人可向其他成员派发协作。', ' Only the leader may delegate to other members.');
      else if (mode.value === 'collaborative') note.textContent += ui(' 允许群内按任务派发协作 Worker。', ' Allows task-bound Worker delegation within the group.');
      else if (group && group.mode !== 'manual') note.textContent += ui(' 保存后停止新协作。', ' Saving stops new handoffs.');
      if (group && group.mode !== 'manual' && (
        mode.value !== group.mode || leader.value !== (group.leader || '') || ids.length !== current.size
        || ids.some(id => !current.has(id) || members.get(id).role.value.trim() !== (group.roles?.[id] || ''))
      )) note.textContent += cancellationNote(group);
    }
    const groupName = () => Array.from(chosen().map(display).join(ui('、', ', '))).slice(0, 64).join('');
    form.append(name, note, list, mode, leader, budget);
    form.append(message, submit);
    form.oninput = update;
    // GroupCreate is idempotent and creates a manual group. Other choices
    // require a versioned GroupUpdate. Never create again after that first ACK.
    let created;
    form.onsubmit = async event => {
      event.preventDefault();
      if (submit.disabled) return;
      const payload = { name: name.value.trim() || groupName(), members: chosen() };
      {
        const values = Object.fromEntries(budgetInputs.map(input => [
          input.name,
          input.value.trim() === '' ? null : input.valueAsNumber,
        ]));
        const baseline = group?.budget || {};
        if (budgetInputs.some(input => values[input.name] !== (baseline[input.name] ?? null))) {
          const limits = Object.fromEntries(Object.entries(values).filter(([, value]) => value !== null));
          if (Object.keys(limits).length) payload.budget = limits;
          else payload.clear_budget = true;
        }
      }
      submit.disabled = true;
      form.inert = true;
      try {
        const roles = Object.fromEntries(payload.members.map(id => [id, members.get(id).role.value.trim()]).filter(([, value]) => value));
        if (!group && !created) {
          created = (await request({ type: 'group_create', name: payload.name, members: payload.members, request_id })).group;
        }
        const target = group || created;
        const change = group || mode.value !== target.mode || Object.keys(roles).length || payload.budget
          || target.name !== payload.name || target.members.join() !== payload.members.join();
        const result = change ? await request({ ...payload, type: 'group_update', group_id: target.id,
          expected_version: target.version, roles, mode: mode.value, leader: leader.hidden ? null : leader.value,
        }) : { group: target };
        if (!dialog.open) return;
        closeDialog(dialog);
        prefs.folded = false; save();
        await refresh();
        if (!group) await visit(result.group);
      } catch (e) {
        message.textContent = (created ? ui('群组已创建，设置未确认。', 'Group created. Settings not confirmed. ') : '') + e.message;
        message.hidden = false;
      } finally { form.inert = false; update(); }
    };
    dialog.append(form);
    update();
    openSheet(dialog, { initialFocus: name });
  }

  // The ready frame and the explicit project switch can report the same
  // attach concurrently. Only coalesce that pair, never later invalidations.
  let attachmentRead;
  function refreshAttachment() {
    if (attachmentRead?.source === sourceId && attachmentRead?.token === requestVersion) {
      return attachmentRead.pending;
    }
    const pending = refresh();
    const read = { source: sourceId, token: requestVersion, pending };
    attachmentRead = read;
    return pending.finally(() => { if (attachmentRead === read) attachmentRead = null; });
  }

  let latestDirectoryRead;
  function beginDirectoryLoad() {
    if (directoryState === 'idle' || directoryState === 'failed') {
      directoryState = 'loading';
      draw();
    }
  }
  function refresh(options) {
    latestDirectoryRead = readDirectory(options);
    return latestDirectoryRead;
  }

  async function readDirectory({ reportFailure = false } = {}) {
    if (attaching) return;
    beginDirectoryLoad();
    const token = ++requestVersion;
    try {
      const [directory, membership] = await Promise.all([request({ type: 'list' }), request({ type: 'group_list' })]);
      if (token !== requestVersion) return;
      const priorSessions = new Set(bots.flatMap(b => b.sessions.map(s => JSON.stringify([s.source_id, s.session_id]))));
      setDirectory(directory.bots, membership.groups);
      directoryState = 'ready';
      onDirectory();
      void loadModelCatalog();
      const sessions = bots.flatMap(b => b.sessions.map(s => JSON.stringify([s.source_id, s.session_id])));
      if (sessions.length !== priorSessions.size || sessions.some(id => !priorSessions.has(id)) || searchQuery) directoryChanged();
      if (searchQuery) {
        clearTimeout(searchTimer);
        searchTimer = setTimeout(() => { searchSnapshot = null; void searchTasks(searchQuery); }, 300);
      }
      syncSession(true);
    } catch (e) {
      if (token === requestVersion) {
        clear('failed');
        if (reportFailure) error(e);
      }
    }
  }
  function clear(state = 'idle') {
    ++epoch; ++requestVersion; ++navigating;
    clearTimeout(refreshTimer);
    directoryState = state;
    selected = null;
    resetSearch();
    choice = null;
    opening = null;
    sourceId = undefined;
    routedTarget = null;
    attaching = false;
    deferredDisconnect = false;
    if (liveDialog) closeDialog(liveDialog);
    setDirectory([], []);
    transcript = null;
    syncTasks({});
    draw();
    quick.replaceChildren();
    $('group-recipient').hidden = true;
  }
  async function connect(options) {
    beginDirectoryLoad();
    try { await api.botsSubscribe(); await refresh(options); }
    catch (e) { clear('failed'); error(e); }
  }
  function invalidate(frame) {
    const reason = frame.data?.reason || frame.state;
    const switching = attaching && visiting;
    if (botConnectionBlocked(frame, switching)) { clear(); return; }
    // The outgoing subscription may close before install publishes the new
    // subscription's resync. A ready bridge alone cannot prove resubscription.
    if (switching && frame.event === 'bots_changed') {
      if (reason === 'disconnected') deferredDisconnect = true;
      if (reason === 'resync') deferredDisconnect = false;
    }
    if (frame.event === 'connection') {
      const runtime = frame.runtime;
      // Opening any session reattaches the bridge. Its resync arrives before
      // ready identifies the source, even when the database hasn't changed.
      if (runtime?.state === 'handshaking') {
        attaching = true;
        syncNavigation();
        ++requestVersion;
        clearTimeout(refreshTimer);
        return;
      }
      if (runtime?.state === 'ready' && (attaching || runtime.source_id !== sourceId)) {
        if (deferredDisconnect) { clear(); return; }
        const sourceChanged = !sourceId || sourceId !== runtime.source_id;
        // A deliberate open routes the bridge and awaits its own refresh. The
        // ready event can race that navigation; do not wipe the global Bot
        // directory out from under a visit that is still opening a session.
        if (sourceChanged && !visiting) clear();
        if (sourceChanged && visiting) {
          transcript = null;
          choice = null;
          opening = null;
        }
        sourceId = runtime.source_id;
        attaching = false;
        syncNavigation();
        void refreshAttachment();
        return;
      }
      if (reason === 'connected' && (frame.resumed || !frame.runtime || frame.runtime.state === 'unverified')) void connect();
      return;
    }
    if (attaching) return;
    if (reason === 'resync') {
      if (!visiting) clear();
      clearTimeout(refreshTimer);
      refreshTimer = setTimeout(refresh, 100);
      return;
    }
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(refresh, 100);
  }
  function renderRecipient(binding) {
    const trigger = $('group-recipient');
    trigger.hidden = !binding;
    if (!binding) return;
    const { group, member } = binding;
    const choose = ui('选择回复成员', 'Choose a recipient');
    trigger.replaceChildren(el('span', 'bot-quick-name', '@' + (needsRecipient(binding) ? choose : display(member))), iconNode('chevronDown', { size: 12 }));
    trigger.dataset.tooltip = label(group) + ' · ' + choose;
  }
  function syncSession(force = false) {
    if (!force && sessionId === session()) return;
    sessionId = session();
    const binding = active();
    renderRecipient(binding);
    selected = binding?.group.id || (opening?.sid === sessionId && opening?.id)
      || sessionOwner(sessionId)?.id;
    headerChanged();
    if (force && selected && $('entry-page').hidden && !$('conversation-viewport').hidden) {
      const hero = $('conversation').querySelector('.bot-welcome');
      const entry = owner();
      if (entry && hero?.dataset.owner === selected && hero.dataset.session === sessionId) {
        updateWelcome(hero, entry, binding?.group);
      }
    }
    const sync = () => syncTasks({ sessionId, sourceId, bots, group: binding && (currentTranscript(binding) ? transcript : binding.group), member: binding?.member });
    const readGroup = binding && (force || opening?.sid !== sessionId || !currentTranscript(binding));
    if (!readGroup) sync();
    if (!binding) {
      if (transcript) {
        transcript = null;
        repaint();
      }
    }
    // group_open already returned this timeline. Keep the forced refresh
    // after the bridge reattaches to reconcile events in the handoff window.
    else if (readGroup) {
      const { group } = binding;
      if (!currentTranscript(binding)) transcript = null;
      const token = requestVersion;
      const selected = conversation(binding)?.id;
      const read = async () => {
        if (selected) {
          try {
            return await request({ type: 'group_conversation_get', group_id: group.id, conversation_id: selected });
          } catch (e) {
            if (!/unknown variant .group_conversation_get./.test(e.message)) throw e;
          }
        }
        return request({ type: 'group_get', group_id: group.id });
      };
      void read().then(result => {
        if (requestVersion !== token || active()?.group.id !== group.id || conversation(active())?.id !== selected) return;
        if (selected && result.group.conversations?.[0]?.id !== selected) {
          throw new Error(ui('此运行时无法读取选中的群聊。', 'This runtime cannot read the selected conversation.'));
        }
        const changed = JSON.stringify(transcript) !== JSON.stringify(result.group);
        transcript = result.group;
        sync();
        if (changed) repaint();
      }).catch(error);
    }
    draw();
  }
  function handoffs() {
    if (!currentTranscript() || !transcript.handoffs?.length) return [];
    const labels = {
      created: '已创建', preparing: '准备中', running: '执行中', waiting_user: '等待处理',
      completed: '已执行', failed: '失败', cancelled: '已取消', interrupted: '已中断', unknown: '结果未知',
    };
    return transcript.handoffs.slice(0, 3).reverse().map(item => {
      const line = el('button', 'group-handoff');
      line.type = 'button';
      const state = ui(labels[item.state] || '结果未知', item.state.replaceAll('_', ' '));
      const body = el('span', 'bot-quick-name', display(item.sender) + ' → ' + display(item.recipient) + ' · ' + state);
      const usage = groupTaskUsage(transcript, item.task_id, locale());
      if (usage) body.append(el('small', '', usage));
      line.append(iconNode('bot', { size: 13 }), body);
      line.dataset.tooltip = ui('查看协作 Worker', 'View delegated Worker') + ' · ' + (item.base_commit?.slice(0, 8) || item.worker_id);
      line.onclick = () => manage({ selectedBot: item.sender, view: 'tasks', taskId: item.task_id, workerId: item.worker_id, handoff: item });
      return line;
    });
  }
  function pickRecipient(typed = false) {
    const binding = active();
    if (!binding) return;
    const { group } = binding;
    const mode = group.mode === 'leader' ? ui('负责人协调', 'Leader') : group.mode === 'collaborative' ? ui('自主协作', 'Collaborative') : ui('手动指定', 'Manual');
    openMenu({ anchor: $('group-recipient'), side: 'top', className: 'group-recipients', items: [
      { heading: label(group) + ' · ' + mode },
      ...group.members.map(id => ({
        label: display(id), badge: [group.leader === id && ui('负责人', 'Leader'), group.roles?.[id]].filter(Boolean).join(' · '),
        title: [display(id), group.roles?.[id]].filter(Boolean).join(' · '),
        disabled: bot(id)?.lifecycle !== 'active',
        onSelect() { if (typed === true) consumeMention(); void visit(group, id); },
      })),
      { divider: true },
      { label: ui('群组设置', 'Group settings'), icon: 'settings', onSelect: () => edit(group) },
    ] });
  }
  const owner = () => bot(active()?.member || selected);
  function recordBotContext(botId, sessionId, workspace, kind, source) {
    if (!botId || !sessionId || !source || !['project', 'projectless', 'managed'].includes(kind)) return;
    prefs.botContext[botId] = {
      sessionId, source, kind,
      workspace: kind === 'projectless' || kind === 'managed' ? (workspace || null) : (workspace || null),
    };
    save();
  }
  async function openCreated(entry, route) {
    prefs.folded = false;
    save();
    // A create acknowledgement and its change signal can race. The older
    // revision is intentionally discarded, so wait for the read that can
    // actually publish the new entry. Never follow a different attachment.
    const scope = epoch;
    let pending = refresh();
    for (;;) {
      await pending;
      if (scope !== epoch || attaching) return false;
      if (pending === latestDirectoryRead) break;
      pending = latestDirectoryRead;
    }
    const target = bot(entry.id);
    if (!target) return false;
    return visit(target, null, route?.transfer, !!route?.newSession);
  }

  function transferDraft(origin) {
    const dialog = dialogBox('bot-transfer-dialog', ui('交给 Bot', 'Hand off to a Bot'));
    const draft = el('textarea');
    draft.rows = 5;
    draft.value = origin.text;
    draft.setAttribute('aria-label', ui('预览任务', 'Preview task'));
    const hint = el('p', 'bot-muted', ui('仅将下方文字追加到目标草稿，由你发送。', 'Only this text is appended to the destination draft. You decide when to send.'));
    const list = el('div', 'bot-sheet-list');
    const warning = el('div', 'bot-error');
    warning.hidden = true;
    const choose = async (entry, recipient) => {
      const text = draft.value;
      if (!text.trim()) { draft.focus(); return; }
      list.inert = true;
      try {
        const scan = await api.scanSecrets(text);
        if (!Array.isArray(scan?.findings) || scan.findings.length)
          throw new Error(ui('无法安全交接。请检查并移除凭据。', 'Check the text and remove any credentials before sharing.'));
        if (!dialog.open || text !== draft.value || origin.id !== session() || origin.workspace !== workspace()) return;
        const transfer = { ...origin, text };
        if (entry) {
          if (!transferTargets(bots, groups, workspace()).some(item => item.id === entry.id))
            throw new Error(ui('目标已不可用', 'Destination unavailable'));
          if (!await visit(entry, recipient, transfer)) return;
        } else manage({ modal: { type: 'new-bot' }, transfer });
        closeDialog(dialog);
        $('message').focus();
      } catch (e) {
        warning.hidden = false;
        warning.textContent = e.message;
      } finally { list.inert = false; }
    };
    for (const entry of transferTargets(bots, groups, origin.workspace)) {
      const recipients = entry.mode === 'manual' ? entry.members.filter(id => bot(id)?.lifecycle === 'active') : [null];
      for (const id of recipients) {
        const button = el('button', 'bot-quick');
        button.append(avatar(entry), el('span', 'bot-quick-name', label(entry) + (id ? ' · @' + display(id) : '')));
        button.onclick = () => choose(entry, id);
        list.append(button);
      }
    }
    const add = el('button', 'button secondary', ui('为该项目创建 Bot', 'Create a Bot for this project'));
    add.onclick = () => choose(null);
    list.append(add);
    dialog.append(hint, draft, el('p', 'bot-muted', origin.workspace), list, warning);
    openSheet(dialog, { initialFocus: draft });
  }

  function updateWelcome(hero, entry, group) {
    const description = group ? group.members.map(display).join(' · ') : entry.description || '';
    const { project, managed } = sessionScope();
    const scope = managed ? ui('会话工作目录', 'Session folder')
      : project ? project.split(/[\\/]/).pop() : ui('无项目', 'No project');
    const values = [label(group || entry), description, scope];
    const fields = hero.querySelectorAll('h2, p');
    fields.forEach((field, index) => {
      if (field.textContent !== values[index]) field.textContent = values[index];
    });
    fields[2].title = project || scope;
    if (fields[1].hidden !== !description) fields[1].hidden = !description;
  }
  function welcome() {
    const entry = owner();
    if (!entry) return null;
    const hero = el('section', 'bot-welcome');
    hero.dataset.owner = selected;
    hero.dataset.session = session();
    hero.append(el('h2'), el('p'), el('p', 'bot-muted'));
    updateWelcome(hero, entry, active()?.group);
    const actions = el('div', 'bot-actions');
    const prompts = sessionScope().project
      ? [ui('介绍这个项目', 'Explain this project'), ui('检查最近的改动', 'Review recent changes'), ui('运行项目测试', 'Run project tests')]
      : [ui('介绍你的职责', 'Describe your role'), ui('梳理下一步', 'Plan next steps')];
    for (const text of prompts) {
      const button = el('button', 'button secondary small', text);
      button.onclick = () => appendDraft(text);
      actions.append(button);
    }
    hero.append(actions);
    return hero;
  }

  // Search is a single local read. Never reuse a previous query's results
  // while a newer query is running, even if the older reply arrives last.
  let searchSnapshot, searchTimer, searchQuery;
  let searchRows = [];
  let searchError = false;
  const resetSearch = () => { clearTimeout(searchTimer); searchSnapshot = null; searchRows = []; searchError = false; };
  async function searchTasks(q) {
    if (q !== searchQuery || !q) resetSearch();
    searchQuery = q;
    if (!q || searchSnapshot) return;
    const snapshot = taskSearch(request, bots, q);
    searchSnapshot = snapshot;
    try {
      const rows = await snapshot;
      if (searchSnapshot !== snapshot) return;
      searchError = false;
      searchRows = rows;
    } catch {
      if (searchSnapshot !== snapshot) return;
      searchRows = [];
      searchError = true;
      searchSnapshot = null;
    }
    directoryChanged();
  }
  function search(list, q) {
    const result = (title, type, icon, onClick) => {
      const button = el('button', 'bot-search-result');
      button.append(iconNode(icon, { size: 14 }), el('span', 'bot-quick-name', title), el('small', '', type));
      button.title = title;
      button.onclick = onClick;
      list.append(button);
    };
    for (const item of entries().filter(x => [x.name,x.description].join(' ').toLowerCase().includes(q)).slice(0, 20)) {
      result(label(item), item.members ? ui('群组', 'Group') : 'Bot', item.members ? 'network' : 'bot', () => visit(item));
    }
    if (q !== searchQuery) return;
    for (const task of searchRows.slice(0, 20)) {
      const owner = bot(task.bot_id);
      if (!owner) continue;
      const source = task.execution_session_source;
      const binding = task.execution_session_id && groups.flatMap(g => g.conversations || []).find(c =>
        c.source_id === source && c.member_sessions?.[owner.id] === task.execution_session_id);
      result(task.title + ' · ' + label(owner), ui('任务', 'Task'), 'list', () => manage({
        view: 'tasks', selectedBot: owner.id, taskId: task.id, groupId: binding?.group_id,
        conversationId: binding?.id, source,
        workspace: task.workspace_kind === 'projectless' ? null : task.workspace,
        workspaceKind: task.workspace_kind,
      }));
    }
    if (searchError) list.append(el('p', 'sidebar-search-note', ui('未能读取任务，请重试。', 'Unable to load tasks. Try again.')));
  }

  function init() {
    $('bot-add').append(iconNode('plus', { size: 16 }));
    $('nav-bots').onclick = showAll;
    $('nav-needs').onclick = () => manage({ view: 'needs' });
    $('bot-add').onclick = () => createMenu($('bot-add'));
    $('bot-fold').onclick = () => { prefs.folded = !prefs.folded; save(); draw(); };
    $('group-recipient').onclick = pickRecipient;
    void connect();
  }
  return { init, draw, syncNavigation, invalidate, openCreated, owner, transferDraft, welcome, visit, request, recordBotContext, noteRuntimeSwitch,
    groupName: id => { const group = groups.find(g => g.id === id); return group && label(group); },
    entries, search, searchTasks, entryName: entry => label(entry), source: () => sourceId, bots: () => bots, manage, refresh,
    sessionOwner, isBotSession: id => !!sessionOwner(id) || !!groupRecipient(groups, id, sourceId),
    syncSession, active, needsRecipient, pickRecipient, memberName: display, edit, handoffs,
    isGroupSession: (id, source = sourceId) => !!groupRecipient(groups, id, source),
    messages: () => currentTranscript() ? transcript.messages || [] : [] };
}
