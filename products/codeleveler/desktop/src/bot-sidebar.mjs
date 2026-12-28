/* global document, localStorage */
import { el, iconButton, iconNode, openMenu, toast, confirmDialog } from './ui.mjs';
import { RUNTIME_BLOCKING_STATES } from './connection-state.mjs';

const $ = id => document.getElementById(id);
const prefsKey = 'codeleveler.botNavigation.v1';
function preferences() {
  let value;
  try { value = JSON.parse(localStorage.getItem(prefsKey)); } catch { /* optional view state */ }
  const ids = list => Array.isArray(list) ? [...new Set(list.filter(id => typeof id === 'string'))] : [];
  return { pins: ids(value?.pins), recent: ids(value?.recent), folded: value?.folded === true };
}

export function orderedEntries(bots, groups, { pins, recent }) {
  const entries = [...bots.filter(bot => bot.accessible_here && bot.lifecycle !== 'archived'), ...groups];
  const byId = new Map(entries.map(entry => [entry.id, entry]));
  const ordered = [];
  for (const id of [...pins, ...recent]) {
    if (byId.has(id)) ordered.push(byId.get(id));
    byId.delete(id);
  }
  return ordered.concat([...byId.values()].sort((a, b) => b.created_at.localeCompare(a.created_at)));
}

// A selected member is a durable session binding, never a parsed display name.
export function groupRecipient(groups, sessionId) {
  if (!sessionId) return null;
  for (const group of groups) {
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

export function botSidebar({ api, locale, session, openSession, manage, repaint, busy, directoryChanged, consumeMention }) {
  const ui = (zh, en) => locale() === 'en' ? en : zh;
  const prefs = preferences();
  const quick = $('bot-shortcuts');
  let shortcutRecent = prefs.recent;
  let sourceId, attaching = false, opening;
  let choice;
  let bots = [], groups = [], transcript = null, selected = null;
  let epoch = 0, navigating = 0, refreshTimer, connected = false, sessionId;
  let liveDialog, listRender, requestVersion = 0;
  const membersById = new Map(), duplicateNames = new Set();
  const bot = id => membersById.get(id);
  const memberName = id => bot(id)?.name || ui('已移除', 'Removed');
  const display = id => {
    const name = memberName(id);
    return duplicateNames.has(name) ? name + ' · ' + id.slice(-6) : name;
  };
  function setDirectory(items) {
    bots = items;
    membersById.clear();
    duplicateNames.clear();
    const seen = new Set();
    for (const item of items) {
      membersById.set(item.id, item);
      if (!item.accessible_here || item.lifecycle === 'archived') continue;
      if (seen.has(item.name)) duplicateNames.add(item.name);
      seen.add(item.name);
    }
  }
  const entries = () => orderedEntries(bots, groups, prefs);
  const error = e => toast(e.message, { tone: 'error', holdMs: 4000 });
  const active = () => groupRecipient(groups, session());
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
  async function visit(entry, recipient) {
    if (!connected || attaching || busy()) return;
    if (!entry.members && entry.lifecycle !== 'active') return manage({ selectedBot: entry.id });
    const member = entry.members ? recipient || entry.leader || entry.members.find(id => bot(id)?.lifecycle === 'active') : entry.id;
    const target = bot(member);
    if (!target?.accessible_here || target.lifecycle !== 'active') {
      error(new Error(entry.leader && !recipient
        ? ui('负责人不可用，请在群组设置中重新选择。', 'Leader unavailable. Choose another in group settings.')
        : ui('当前没有可用成员', 'No available member')));
      return;
    }
    const version = ++navigating, scope = epoch;
    try {
      const result = await request(entry.members
        ? { type: 'group_open', group_id: entry.id, member }
        : { type: 'open_chat', bot_ref: entry.id, new_session: false, request_id: crypto.randomUUID() });
      if (version !== navigating || scope !== epoch) return;
      const sid = result.group ? result.group.sessions[member] : result.session_id;
      if (!sid) throw new Error(ui('会话不可用', 'Session unavailable'));
      if (result.group) {
        groups = groups.map(g => g.id === entry.id ? result.group : g);
        transcript = result.group;
        // A thread opened just to read the timeline isn't a manual mention.
        choice = recipient ? { sid, version: result.group.version } : null;
      }
      // The session can open before a newly created Home reaches the directory.
      opening = { sid, id: entry.id };
      const opened = await openSession(sid, target.config.workspace, {
        label: entry.name, view: { selectedBot: member }, shortcut: true,
        valid: () => version === navigating && scope === epoch,
      });
      if (!opened || version !== navigating) return;
      selected = entry.id;
      prefs.recent = [selected, ...prefs.recent.filter(id => id !== selected)].slice(0, 200);
      // Keep visible targets under the pointer. Promote a directory-only
      // entry immediately, and use the full recent order on the next launch.
      if (![...quick.children].some(row => row.dataset.entryId === selected)) shortcutRecent = prefs.recent;
      save();
      if (result.group) renderRecipient(active());
      draw();
      $(needsRecipient() ? 'group-recipient' : 'message').focus();
    } catch (e) { error(e); }
    finally { if (version === navigating) opening = null; }
  }
  const cancellationNote = _group =>
    ui(' 系统将请求取消仍由 Bot 管理的活动交接 Worker。已接管的 Worker 不受影响。',
      ' Cancellation will be requested for active handoffs managed by Bots. Workers you took over are unaffected.');
  function menu(anchor, entry) {
    const pinned = prefs.pins.includes(entry.id);
    const items = [{
      label: pinned ? ui('取消置顶', 'Unpin') : ui('置顶', 'Pin'), icon: 'pin',
      onSelect() {
        prefs.pins = pinned ? prefs.pins.filter(id => id !== entry.id) : [entry.id, ...prefs.pins];
        save(); draw();
      },
    }];
    if (entry.members) {
      items.push({ label: ui('群组设置', 'Group settings'), icon: 'settings', onSelect: () => edit(entry) });
      items.push({ label: ui('解散群组', 'Dissolve group'), danger: true, onSelect: async () => {
        if (!await confirmDialog({
          title: ui('解散群组？', 'Dissolve group?'),
          body: ui('将关闭该群组，不会删除成员 Bot 和私聊。', 'The group will close. Member Bots and private chats are kept.') + cancellationNote(entry),
          confirm: ui('解散', 'Dissolve'), danger: true,
        })) return;
        try { await request({ type: 'group_dissolve', group_id: entry.id, expected_version: entry.version }); await refresh(); }
        catch (e) { error(e); }
      } });
    } else {
      items.push({ label: ui('管理 Bot', 'Manage Bot'), icon: 'settings', onSelect: () => manage({ selectedBot: entry.id }) });
      items.push({ label: ui('邀请其他 Bot 建群', 'Create group with Bots'), icon: 'plus', onSelect: () => edit(null, entry.id) });
    }
    openMenu({ anchor, items, width: 188 });
  }

  function row(entry, dialog, existing) {
    const wrapper = existing || el('div', 'bot-quick-row');
    wrapper.dataset.entryId = entry.id;
    const button = wrapper.firstElementChild || el('button', 'bot-quick');
    button.type = 'button';
    const name = entry.members ? entry.name : display(entry.id);
    button.dataset.tooltip = name;
    button.setAttribute('aria-label', name);
    if (entry.id === selected) wrapper.setAttribute('aria-current', 'true');
    else wrapper.removeAttribute('aria-current');
    const contents = [avatar(entry), el('span', 'bot-quick-name', name)];
    if (prefs.pins.includes(entry.id)) contents.push(iconNode('pin', { size: 13 }));
    const members = entry.members ? entry.members.map(bot).filter(Boolean) : [entry];
    const sessions = new Set(entry.members ? Object.values(entry.sessions) : groups.flatMap(g => Object.values(g.sessions)));
    const matches = sid => entry.members ? sessions.has(sid) : !sessions.has(sid);
    const pending = members.flatMap(b => b.pending || []).filter(n => n.state === 'pending' && matches(n.session_id)).length;
    if (pending) {
      const badge = el('span', 'bot-mini warn', String(pending));
      badge.setAttribute('aria-label', ui('待处理 ', 'Pending ') + pending);
      contents.push(badge);
    } else if (members.some(b => b.sessions?.some(s => matches(s.session_id) && s.runtime_state === 'running'))) {
      const dot = el('span', 'bot-dot working');
      dot.setAttribute('aria-label', ui('工作中', 'Working'));
      contents.push(dot);
    }
    if (button.children.length !== contents.length || contents.some((node, i) => !node.isEqualNode(button.children[i]))) {
      button.replaceChildren(...contents);
    }
    if (!existing) {
      wrapper.append(button);
      if (!dialog) wrapper.append(iconButton('more', ui('更多操作', 'More'), { size: 14 }));
    }
    if (!dialog) {
      wrapper.lastElementChild.setAttribute('aria-label', ui('更多操作', 'More'));
      wrapper.lastElementChild.onclick = () => menu(wrapper, entry);
    }
    button.onclick = () => { dialog?.close(); void visit(entry); };
    button.oncontextmenu = event => { event.preventDefault(); if (!dialog) menu(wrapper, entry); };
    return wrapper;
  }

  function draw() {
    $('nav-bots').dataset.tooltip = ui('管理 Bots', 'Manage Bots');
    $('bot-add').dataset.tooltip = ui('新建', 'New');
    $('bot-add').setAttribute('aria-label', $('bot-add').dataset.tooltip);
    const fold = $('bot-fold');
    if (fold.getAttribute('aria-expanded') !== String(!prefs.folded)) {
      fold.setAttribute('aria-expanded', String(!prefs.folded));
      fold.replaceChildren(iconNode('bot'), el('span', '', 'Bots'), iconNode(prefs.folded ? 'chevronRight' : 'chevronDown', { size: 13 }));
    }
    quick.hidden = prefs.folded;
    const all = orderedEntries(bots, groups, { pins: prefs.pins, recent: shortcutRecent });
    const existing = new Map([...quick.children].map(node => [node.dataset.entryId, node]));
    const rows = all.slice(0, 6).map(entry => row(entry, null, existing.get(entry.id)));
    if (all.length > 6) {
      const more = quick.querySelector('.bot-show-all') || el('button', 'bot-show-all');
      const label = ui('查看全部', 'View all') + ' (' + all.length + ')';
      if (more.textContent !== label) more.textContent = label;
      more.onclick = showAll;
      rows.push(more);
    }
    if (rows.length !== quick.children.length || rows.some((node, i) => node !== quick.children[i])) {
      quick.replaceChildren(...rows);
    }
    listRender?.();
  }

  function dialogBox(id, title) {
    liveDialog?.close();
    const dialog = el('dialog', 'bot-sheet');
    dialog.id = id;
    dialog.setAttribute('aria-label', title);
    const head = el('div', 'bot-modal-head');
    head.append(el('h3', '', title), iconButton('close', ui('关闭', 'Close'), { onClick: () => dialog.close() }));
    dialog.append(head);
    dialog.addEventListener('close', () => {
      if (liveDialog === dialog) { liveDialog = null; listRender = null; }
      dialog.remove();
    });
    dialog.addEventListener('keydown', event => {
      if (event.key === 'Escape' && !event.isComposing) {
        event.preventDefault();
        event.stopPropagation();
        dialog.close();
      }
    });
    liveDialog = dialog;
    document.body.append(dialog);
    return dialog;
  }
  function showAll() {
    const dialog = dialogBox('bot-directory', 'Bots');
    const search = el('input');
    search.type = 'search';
    search.placeholder = ui('搜索名称或职责', 'Search names or responsibilities');
    search.setAttribute('aria-label', search.placeholder);
    const filter = el('select');
    filter.setAttribute('aria-label', ui('类型', 'Type'));
    for (const label of [ui('全部', 'All'), 'Bot', ui('群组', 'Groups')]) filter.append(el('option', '', label));
    const list = el('div', 'bot-sheet-list');
    const bar = el('div', 'bot-nav');
    bar.append(search, filter);
    dialog.append(bar, list);
    listRender = () => {
      const q = search.value.trim().toLowerCase();
      const matches = entries().filter(item => (!filter.selectedIndex || !!item.members === (filter.selectedIndex === 2)) &&
        [item.name, item.description, ...Object.values(item.roles || {})].join(' ').toLowerCase().includes(q));
      list.replaceChildren(...matches.map(item => row(item, dialog)));
      if (!matches.length) list.textContent = ui('没有匹配项', 'No matches');
    };
    search.oninput = filter.onchange = listRender;
    listRender();
    dialog.showModal();
    search.focus();
  }
  function edit(group, invite) {
    const dialog = dialogBox('bot-group-create', group ? ui('群组设置', 'Group settings') : ui('创建群组', 'Create group'));
    const form = el('form');
    const name = el('input');
    name.type = 'text'; name.required = true; name.maxLength = 80;
    name.placeholder = ui('群组名称', 'Group name');
    name.setAttribute('aria-label', name.placeholder);
    name.value = group?.name || '';
    const request_id = crypto.randomUUID();
    const members = new Map();
    const list = el('div', 'bot-sheet-list');
    // A budget or role edit must not reorder members based on recent Bot activity.
    const current = new Set(group?.members);
    const candidates = [...current].map(bot).filter(Boolean).concat(bots.filter(b => !current.has(b.id)));
    for (const item of candidates.filter(b => b.accessible_here && (b.lifecycle === 'active' || current.has(b.id)))) {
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
      if (group) line.append(role);
      list.append(line);
      members.set(item.id, { check, role });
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
    if (group) {
      const fields = el('div', 'group-budget-fields');
      for (const [key, label, max] of [
        ['max_model_requests', ui('请求阈值', 'Request threshold'), 400],
        ['max_model_tokens', ui('Token 阈值', 'Token threshold'), 50000000],
        ['max_duration_secs', ui('有效执行时长（秒）', 'Active duration (s)'), 86400],
      ]) {
        const input = el('input');
        Object.assign(input, { type: 'number', name: key, min: '1', max, placeholder: ui('未设置', 'Not set'), value: group.budget?.[key] ?? '' });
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
      submit.disabled = !!invalid || !name.value.trim() || ids.length < 2 || ids.length > 12 || (!leader.hidden && !leader.value);
      note.textContent = ui('选择 2–12 个同项目成员。群聊内容向群成员共享，私聊独立。', 'Choose 2–12 project members. Group messages are shared. Private chats stay separate.');
      if (mode.value === 'leader') note.textContent += ui(' 仅负责人可向其他成员派发协作。', ' Only the leader may delegate to other members.');
      else if (mode.value === 'collaborative') note.textContent += ui(' 允许群内按任务派发协作 Worker。', ' Allows task-bound Worker delegation within the group.');
      else if (group && group.mode !== 'manual') note.textContent += ui(' 保存后停止新协作。', ' Saving stops new handoffs.');
      if (group && group.mode !== 'manual' && (
        mode.value !== group.mode || leader.value !== (group.leader || '') || ids.length !== current.size
        || ids.some(id => !current.has(id) || members.get(id).role.value.trim() !== (group.roles?.[id] || ''))
      )) note.textContent += cancellationNote(group);
    }
    form.append(name, note, list);
    if (group) form.append(mode, leader);
    if (group) form.append(budget);
    form.append(message, submit);
    form.oninput = update;
    form.onsubmit = async event => {
      event.preventDefault();
      if (submit.disabled) return;
      const payload = { name: name.value.trim(), members: chosen() };
      if (group) {
        const values = Object.fromEntries(budgetInputs.map(input => [
          input.name,
          input.value.trim() === '' ? null : input.valueAsNumber,
        ]));
        const baseline = group.budget || {};
        if (budgetInputs.some(input => values[input.name] !== (baseline[input.name] ?? null))) {
          const limits = Object.fromEntries(Object.entries(values).filter(([, value]) => value !== null));
          if (Object.keys(limits).length) payload.budget = limits;
          else payload.clear_budget = true;
        }
      }
      submit.disabled = true;
      form.inert = true;
      try {
        const result = await request(group ? { ...payload, type: 'group_update', group_id: group.id, expected_version: group.version,
          roles: Object.fromEntries(payload.members.map(id => [id, members.get(id).role.value.trim()]).filter(([, value]) => value)),
          mode: mode.value, leader: leader.hidden ? null : leader.value,
        } : { ...payload, type: 'group_create', request_id });
        if (!dialog.open) return;
        dialog.close();
        prefs.folded = false;
        await refresh();
        if (!group) await visit(result.group);
      } catch (e) {
        message.textContent = e.message;
        message.hidden = false;
      } finally { form.inert = false; update(); }
    };
    dialog.append(form);
    update();
    dialog.showModal();
    name.focus();
  }

  async function refresh() {
    if (attaching) return;
    const token = ++requestVersion;
    try {
      const [directory, membership] = await Promise.all([request({ type: 'list' }), request({ type: 'group_list' })]);
      if (token !== requestVersion) return;
      const priorSessions = new Set(groups.flatMap(g => Object.values(g.sessions)));
      setDirectory(directory.bots);
      groups = membership.groups;
      connected = true;
      const sessions = groups.flatMap(g => Object.values(g.sessions));
      if (sessions.length !== priorSessions.size || sessions.some(id => !priorSessions.has(id))) directoryChanged();
      syncSession(true);
    } catch (e) {
      if (token === requestVersion) {
        clear();
        quick.hidden = prefs.folded;
        const retry = el('button', 'bot-show-all', ui('重新连接 Bots', 'Reconnect Bots'));
        retry.onclick = connect;
        quick.append(retry);
        retry.dataset.tooltip = e.message;
      }
    }
  }
  function clear() {
    ++epoch; ++requestVersion; ++navigating;
    clearTimeout(refreshTimer);
    connected = false;
    choice = null;
    opening = null;
    sourceId = undefined;
    attaching = false;
    liveDialog?.close();
    setDirectory([]);
    groups = []; transcript = null;
    quick.replaceChildren();
    $('group-recipient').hidden = true;
  }
  async function connect() {
    try { await api.botsSubscribe(); await refresh(); }
    catch (e) { clear(); error(e); }
  }
  function invalidate(frame) {
    const reason = frame.data?.reason || frame.state;
    if (['disconnected', 'reconnecting', 'connecting', 'restore_failed', 'failed', 'closed'].includes(reason)) { clear(); return; }
    if (frame.event === 'connection') {
      const runtime = frame.runtime;
      if (RUNTIME_BLOCKING_STATES.includes(runtime?.state)) { clear(); return; }
      // Opening any session reattaches the bridge. Its resync arrives before
      // ready identifies the source, even when the database hasn't changed.
      if (runtime?.state === 'handshaking') {
        attaching = true;
        ++requestVersion;
        clearTimeout(refreshTimer);
        return;
      }
      if (runtime?.state === 'ready' && (attaching || runtime.source_id !== sourceId)) {
        if (!sourceId || sourceId !== runtime.source_id) clear();
        sourceId = runtime.source_id;
        attaching = false;
        void refresh();
        return;
      }
      if (reason === 'connected' && (frame.resumed || !frame.runtime || frame.runtime.state === 'unverified')) void connect();
      return;
    }
    if (attaching) return;
    if (reason === 'resync') clear();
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
    trigger.dataset.tooltip = group.name + ' · ' + choose;
  }
  function syncSession(force = false) {
    if (!force && sessionId === session()) return;
    sessionId = session();
    const binding = active();
    renderRecipient(binding);
    selected = binding?.group.id || (opening?.sid === sessionId && opening?.id)
      || bots.find(b => b.sessions?.some(s => s.session_id === sessionId))?.id;
    if (!binding) {
      if (transcript) {
        transcript = null;
        repaint();
      }
    }
    // group_open already returned this timeline. Keep the forced refresh
    // after the bridge reattaches to reconcile events in the handoff window.
    else if (force || opening?.sid !== sessionId || transcript?.id !== binding.group.id) {
      const { group } = binding;
      if (transcript?.id !== group.id) transcript = null;
      const token = requestVersion;
      void request({ type: 'group_get', group_id: group.id }).then(result => {
        if (requestVersion !== token || active()?.group.id !== group.id) return;
        transcript = result.group;
        repaint();
      }).catch(error);
    }
    draw();
  }
  function handoffs() {
    if (!transcript || transcript.id !== active()?.group.id || !transcript.handoffs?.length) return [];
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
      { heading: group.name + ' · ' + mode },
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
  function init() {
    $('nav-bots').append(iconNode('grid', { size: 14 }));
    $('bot-add').append(iconNode('plus', { size: 16 }));
    $('bot-add').onclick = event => openMenu({ anchor: event.currentTarget, align: 'end', width: 160, items: [
      { label: ui('创建 Bot', 'Create Bot'), icon: 'bot', onSelect: () => manage({ modal: { type: 'new-bot' } }) },
      { label: ui('创建群组', 'Create group'), icon: 'plus', onSelect: () => edit(null) },
      { label: ui('查看全部', 'View all'), icon: 'grid', onSelect: showAll },
    ] });
    $('bot-fold').onclick = () => { prefs.folded = !prefs.folded; save(); draw(); };
    $('group-recipient').onclick = pickRecipient;
    draw();
    void connect();
  }
  return { init, draw, invalidate, syncSession, active, needsRecipient, pickRecipient, memberName: display, edit, handoffs,
    isGroupSession: id => !!groupRecipient(groups, id),
    messages: () => transcript?.id === active()?.group.id ? transcript?.messages || [] : [] };
}
