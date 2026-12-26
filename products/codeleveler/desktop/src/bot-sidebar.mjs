/* global document, localStorage */
import { el, iconButton, iconNode, openMenu, toast, confirmDialog } from './ui.mjs';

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

export function botSidebar({ api, locale, session, openSession, manage, repaint, busy, directoryChanged, consumeMention }) {
  const ui = (zh, en) => locale() === 'en' ? en : zh;
  const prefs = preferences();
  const quick = $('bot-shortcuts');
  let bots = [], groups = [], transcript = null, selected = null;
  let epoch = 0, navigating = 0, refreshTimer, connected = false, sessionId;
  let liveDialog, listRender, requestVersion = 0;
  const bot = id => bots.find(item => item.id === id);
  const memberName = id => bot(id)?.name || ui('已移除', 'Removed');
  const display = id => {
    const name = memberName(id);
    return bots.filter(b => b.name === name).length > 1 ? name + ' · ' + id.slice(-6) : name;
  };
  const entries = () => orderedEntries(bots, groups, prefs);
  const error = e => toast(e.message, { tone: 'error', holdMs: 4000 });
  const active = () => groupRecipient(groups, session());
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
    if (!connected || busy()) return;
    if (!entry.members && entry.lifecycle !== 'active') return manage({ selectedBot: entry.id });
    const member = entry.members ? recipient || [entry.leader, ...entry.members].find(id => bot(id)?.lifecycle === 'active') : entry.id;
    const target = bot(member);
    if (!target?.accessible_here || target.lifecycle !== 'active') {
      error(new Error(ui('当前没有可用成员', 'No available member')));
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
      }
      const opened = await openSession(sid, target.config.workspace, {
        label: entry.name, view: { selectedBot: member }, shortcut: true,
        valid: () => version === navigating && scope === epoch,
      });
      if (!opened || version !== navigating) return;
      selected = entry.id;
      prefs.recent = [selected, ...prefs.recent.filter(id => id !== selected)].slice(0, 200);
      save();
      draw();
      $('message').focus();
    } catch (e) { error(e); }
  }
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
        if (!await confirmDialog({ title: ui('解散群组？', 'Dissolve group?'), body: ui('将关闭该群组，不会删除成员 Bot 和私聊。', 'The group will close. Member Bots and private chats are kept.'), confirm: ui('解散', 'Dissolve'), danger: true })) return;
        try { await request({ type: 'group_dissolve', group_id: entry.id, expected_version: entry.version }); await refresh(); }
        catch (e) { error(e); }
      } });
    } else {
      items.push({ label: ui('管理 Bot', 'Manage Bot'), icon: 'settings', onSelect: () => manage({ selectedBot: entry.id }) });
      items.push({ label: ui('邀请其他 Bot 建群', 'Create group with Bots'), icon: 'plus', onSelect: () => edit(null, entry.id) });
    }
    openMenu({ anchor, items, width: 188 });
  }

  function row(entry, dialog) {
    const wrapper = el('div', 'bot-quick-row');
    const button = el('button', 'bot-quick');
    button.type = 'button';
    button.dataset.tooltip = entry.name;
    button.setAttribute('aria-label', entry.name);
    if (entry.id === selected) wrapper.setAttribute('aria-current', 'true');
    button.append(avatar(entry), el('span', 'bot-quick-name', entry.name));
    if (prefs.pins.includes(entry.id)) button.append(iconNode('pin', { size: 13 }));
    const members = entry.members ? entry.members.map(bot).filter(Boolean) : [entry];
    const sessions = new Set(entry.members ? Object.values(entry.sessions) : groups.flatMap(g => Object.values(g.sessions)));
    const matches = sid => entry.members ? sessions.has(sid) : !sessions.has(sid);
    const pending = members.flatMap(b => b.pending || []).filter(n => n.state === 'pending' && matches(n.session_id)).length;
    if (pending) {
      const badge = el('span', 'bot-mini warn', String(pending));
      badge.setAttribute('aria-label', ui('待处理 ', 'Pending ') + pending);
      button.append(badge);
    } else if (members.some(b => b.sessions?.some(s => matches(s.session_id) && s.runtime_state === 'running'))) {
      const dot = el('span', 'bot-dot working');
      dot.setAttribute('aria-label', ui('工作中', 'Working'));
      button.append(dot);
    }
    wrapper.append(button);
    if (!dialog) wrapper.append(iconButton('more', ui('更多操作', 'More'), { size: 14, onClick: () => menu(wrapper, entry) }));
    button.addEventListener('click', () => { dialog?.close(); void visit(entry); });
    button.addEventListener('contextmenu', event => { event.preventDefault(); if (!dialog) menu(wrapper, entry); });
    return wrapper;
  }

  function draw() {
    $('nav-bots').dataset.tooltip = ui('管理 Bots', 'Manage Bots');
    $('bot-add').dataset.tooltip = ui('新建', 'New');
    $('bot-add').setAttribute('aria-label', $('bot-add').dataset.tooltip);
    $('bot-fold').setAttribute('aria-expanded', String(!prefs.folded));
    $('bot-fold').replaceChildren(iconNode('bot'), el('span', '', 'Bots'), iconNode(prefs.folded ? 'chevronRight' : 'chevronDown', { size: 13 }));
    quick.hidden = prefs.folded;
    const all = entries();
    const rows = all.slice(0, 6).map(entry => row(entry));
    if (all.length > 6) {
      const more = el('button', 'bot-show-all', ui('查看全部', 'View all') + ' (' + all.length + ')');
      more.onclick = showAll;
      rows.push(more);
    }
    quick.replaceChildren(...rows);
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
    for (const item of bots.filter(b => b.accessible_here && (b.lifecycle === 'active' || group?.members.includes(b.id)))) {
      const line = el('div', 'bot-nav');
      const label = el('label', 'bot-quick');
      const check = el('input');
      check.type = 'checkbox';
      check.checked = group?.members.includes(item.id) || invite === item.id;
      label.append(check, avatar(item), el('span', 'bot-quick-name', display(item.id)));
      const role = el('input');
      role.placeholder = ui('群内职责（可选）', 'Role (optional)');
      role.setAttribute('aria-label', item.name + ' · ' + role.placeholder);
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
    const chosen = () => [...members.keys()].filter(id => members.get(id).check.checked);
    function update() {
      const ids = chosen();
      const prior = leader.value || group?.leader;
      leader.hidden = mode.value !== 'leader';
      leader.replaceChildren(...ids.map(id => {
        const option = el('option', '', display(id));
        option.value = id; option.selected = prior === id; return option;
      }));
      for (const { check, role } of members.values()) role.disabled = !check.checked;
      submit.disabled = !name.value.trim() || ids.length < 2 || ids.length > 12;
      note.textContent = ui('选择 2–12 个同项目成员。群聊内容向群成员共享，私聊独立。', 'Choose 2–12 project members. Group messages are shared. Private chats stay separate.');
      if (mode.value !== 'manual') note.textContent += ui(' 允许群内按任务派发协作 Worker。', ' Allows task-bound Worker delegation within the group.');
    }
    form.append(name, note, list);
    if (group) form.append(mode, leader);
    form.append(message, submit);
    form.oninput = update;
    form.onsubmit = async event => {
      event.preventDefault();
      if (submit.disabled) return;
      const payload = { name: name.value.trim(), members: chosen() };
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
        if (!group) await visit(result.group, payload.members[0]);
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
    const token = ++requestVersion;
    try {
      const [directory, membership] = await Promise.all([request({ type: 'list' }), request({ type: 'group_list' })]);
      if (token !== requestVersion) return;
      bots = directory.bots; groups = membership.groups;
      connected = true;
      directoryChanged();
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
    liveDialog?.close();
    bots = []; groups = []; transcript = null;
    quick.replaceChildren();
    $('group-recipient').hidden = true;
  }
  async function connect() {
    try { await api.botsSubscribe(); await refresh(); }
    catch (e) { clear(); error(e); }
  }
  function invalidate(frame) {
    const reason = frame.data?.reason || frame.state;
    if (['disconnected', 'reconnecting', 'connecting'].includes(reason)) { clear(); return; }
    if (frame.event === 'connection') {
      if (reason === 'connected' && (frame.resumed || !frame.runtime || frame.runtime.state === 'unverified')) void connect();
      return;
    }
    if (reason === 'resync') clear();
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(refresh, 100);
  }
  function syncSession(force = false) {
    if (!force && sessionId === session()) return;
    sessionId = session();
    const binding = active();
    const trigger = $('group-recipient');
    trigger.hidden = !binding;
    selected = binding?.group.id || bots.find(b => b.sessions?.some(s => s.session_id === sessionId))?.id;
    if (!binding) {
      if (transcript) {
        transcript = null;
        repaint();
      }
    }
    else {
      const { group, member } = binding;
      trigger.replaceChildren(el('span', 'bot-quick-name', '@' + display(member)), iconNode('chevronDown', { size: 12 }));
      trigger.dataset.tooltip = group.name + ' · ' + ui('选择回复成员', 'Choose a recipient');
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
      line.append(iconNode('bot', { size: 13 }), el('span', 'bot-quick-name',
        display(item.sender) + ' → ' + display(item.recipient) + ' · ' + state));
      line.dataset.tooltip = ui('查看协作 Worker', 'View delegated Worker') + ' · ' + (item.base_commit?.slice(0, 8) || item.worker_id);
      line.onclick = () => manage({ selectedBot: item.sender, view: 'tasks', taskId: item.task_id, workerId: item.worker_id });
      return line;
    });
  }
  function pickRecipient(typed = false) {
    const binding = active();
    if (!binding) return;
    const { group } = binding;
    openMenu({ anchor: $('group-recipient'), side: 'top', items: [
      { heading: group.name },
      ...group.members.map(id => ({
        label: display(id), badge: group.roles?.[id] || undefined, disabled: bot(id)?.lifecycle !== 'active',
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
  return { init, draw, invalidate, syncSession, active, pickRecipient, memberName: display, edit, handoffs,
    isGroupSession: id => !!groupRecipient(groups, id),
    messages: () => transcript?.id === active()?.group.id ? transcript?.messages || [] : [] };
}
