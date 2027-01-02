// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: sidebar.
// Factory with explicit live-binding accessors passed through `deps`.
import { sessionInSource } from './bot-sidebar.mjs';
import { botSessionTitle } from './bots.mjs';
import {
  taskDisplayStatus, workspaceLabel, conversationMarkdown, relativeActivity, renameCommand, splitPinnedTasks, togglePinnedIds, workspaceTaskGroups,
} from './presentation.mjs';
import { commandEnvelope } from './state.mjs';
import { el, iconNode, iconButton, toast, openMenu, confirmDialog, copyText, openDialog } from './ui.mjs';
export function createSidebarModule(deps) {
/* --------------------------------------------------------------- sidebar */

function workspacePreference(path) {
  const key = deps.workspaceKey(path);
  return Object.hasOwn(deps.settings.workspacePreferences, key) ? deps.settings.workspacePreferences[key] : null;
}

function workspaceDisplayName(path) {
  const name = workspacePreference(path)?.name;
  return typeof name === 'string' && name ? name : workspaceLabel(path);
}

function updateWorkspacePreference(path, changes) {
  deps.settings.workspacePreferences = {
    ...deps.settings.workspacePreferences,
    [deps.workspaceKey(path)]: { ...workspacePreference(path), ...changes },
  };
  deps.saveSettings();
}

function focusSidebarGroup(key) {
  const section = deps.$('workspace-list').querySelector(`[data-group-key="${CSS.escape(key)}"]`);
  section?.querySelector('.group-name')?.focus();
}

function editSidebarName(anchor, { title, field, initial = '', submit = '保存名称', save, focusKey }) {
  const dialog = el('dialog', 'modal confirm-modal');
  const form = el('form', 'modal-card');
  form.method = 'dialog';
  const head = el('div', 'modal-head');
  const heading = el('h2', undefined, title);
  heading.id = 'rename-workspace-title';
  head.append(heading);
  dialog.setAttribute('aria-labelledby', heading.id);
  const label = el('label', 'workspace-rename-field');
  const input = el('input', 'settings-input');
  input.required = true;
  input.maxLength = 120;
  input.value = initial;
  label.append(el('span', undefined, field), input);
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  cancel.addEventListener('click', () => dialog.close());
  const confirm = el('button', 'button primary', submit);
  confirm.type = 'submit';
  actions.append(cancel, confirm);
  form.append(head, label, actions);
  dialog.append(form);
  document.body.append(dialog);
  input.addEventListener('input', () => input.setCustomValidity(''));
  form.addEventListener('submit', event => {
    event.preventDefault();
    const name = input.value.trim();
    const error = name ? save(name) : '请输入' + field;
    if (error) {
      input.setCustomValidity(error);
      input.reportValidity();
      return;
    }
    dialog.close();
    renderSidebar();
    deps.renderComposerMeta();
    focusSidebarGroup(focusKey);
  });
  openDialog(dialog, {
    initialFocus: input,
    returnFocus: () => (anchor?.isConnected ? anchor : document.activeElement),
    removeOnClose: true,
  });
  input.select();
}

function editWorkspace(anchor, space) {
  const id = space?.id ?? crypto.randomUUID();
  editSidebarName(anchor, {
    title: space ? '重命名分区' : '新建分区', field: '分区名称', initial: space?.name,
    submit: space ? '保存名称' : '创建分区', focusKey: 'workspace:' + id,
    save(name) {
      if (['临时会话', '置顶'].includes(name) || deps.settings.sidebarWorkspaces.some(item => item.id !== id && item.name === name)) {
        return '该名称已被使用';
      }
      if (space) space.name = name;
      else {
        deps.settings.sidebarWorkspaces.unshift({ id, name });
        deps.settings.groupMode = 'workspace';
      }
      deps.saveSettings();
    },
  });
}

async function removeWorkspace(space, anchor) {
  const home = deps.settings.sidebarWorkspaces.find(item => item.id === 'default');
  const ok = await confirmDialog({
    title: '删除分区？',
    body: `「${space.name}」中的项目将移到「${home.name}」。文件与会话不会被删除。`,
    confirm: '删除分区', danger: true,
  });
  if (!ok) { anchor.focus(); return; }
  deps.settings.sidebarWorkspaces = deps.settings.sidebarWorkspaces.filter(item => item.id !== space.id);
  for (const preference of Object.values(deps.settings.workspacePreferences)) {
    if (preference?.workspaceId === space.id) preference.workspaceId = home.id;
  }
  deps.foldedGroups.delete('workspace:' + space.id);
  deps.foldedGroups.delete('workspace:' + home.id);
  deps.saveSettings();
  renderSidebar();
  focusSidebarGroup('workspace:' + home.id);
}

function assignProject(path, space) {
  deps.foldedGroups.delete('workspace:' + space.id);
  updateWorkspacePreference(path, { workspaceId: space.id, removed: false });
}

async function removeProject(group, anchor) {
  const ok = await confirmDialog({
    title: '移除项目？',
    body: `将「${group.name}」从侧栏和最近工作区移除。文件与会话记录会保留，仍可在平铺视图或搜索中打开会话。重新打开该文件夹可恢复项目。`,
    confirm: '移除项目',
    danger: true,
  });
  if (!ok) { anchor.focus(); return; }
  deps.foldedGroups.delete(group.path);
  updateWorkspacePreference(group.path, { removed: true });
  renderSidebar();
  deps.$('view-options').focus();
}

function toggleSessionPin(id, focusSelector) {
  deps.settings.pinnedSessions = togglePinnedIds(deps.settings.pinnedSessions, id);
  deps.saveSettings();
  renderSidebar();
  const row = document.querySelector(`.session-row[data-session-id="${CSS.escape(id)}"]`);
  if (row) {
    row.focus();
    row.querySelector(focusSelector)?.focus();
  } else {
    const task = deps.tasks.find(item => item.id === id);
    const key = task?.primary_workspace || '(loose)';
    document.querySelector(`.workspace-group[data-group-key="${CSS.escape(key)}"] .group-overflow`)?.focus();
  }
}

function manualSessionIds() {
  return Array.isArray(deps.settings.manualOrder?.sessions) ? deps.settings.manualOrder.sessions : [];
}

function manualGroupPaths() {
  return Array.isArray(deps.settings.manualOrder?.groups) ? deps.settings.manualOrder.groups : [];
}

function sortedTasks() {
  const mode = deps.settings.sortMode ?? 'updated';
  if (mode === 'manual') {
    const order = manualSessionIds();
    const rank = new Map(order.map((id, index) => [id, index]));
    return [...deps.tasks].sort((a, b) => (rank.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b.id) ?? Number.MAX_SAFE_INTEGER));
  }
  return [...deps.tasks].sort((a, b) => {
    if (mode === 'name') return String(a.title ?? '').localeCompare(String(b.title ?? ''), 'zh-CN');
    const key = mode === 'created' ? 'created_at' : 'last_activity_at';
    const av = Date.parse(a[key] ?? a.updated_at ?? '') || 0;
    const bv = Date.parse(b[key] ?? b.updated_at ?? '') || 0;
    return bv - av;
  });
}

function selectedTask(task) {
  return task.id === deps.current?.session.id && task.source_id === deps.currentSource;
}
function isBotTaskSession(task) {
  return task.identity_kind === 'bot' || (task.source_id === deps.botNav.source() && deps.botNav.isBotSession(task.id));
}
function visibleTasks() {
  const archived = deps.settings.archivedFilter ?? 'default';
  return sortedTasks().filter(task => {
    if (!task.archived && !task.archived_at && ((task.source_id === deps.botNav.source() && deps.botNav.isGroupSession(task.id)) || (!deps.sidebarQuery && isBotTaskSession(task)))) return false;
    const isArchived = task.archived === true || !!task.archived_at;
    if (archived === 'default' && isArchived) return false;
    if (archived === 'only' && !isArchived) return false;
    if (deps.sidebarQuery && !`${botSessionTitle(task.title) ?? ''} ${task.primary_workspace ?? ''} ${task.primary_workspace ? workspaceDisplayName(task.primary_workspace) : ''}`.toLowerCase().includes(deps.sidebarQuery.toLowerCase())) return false;
    return true;
  });
}

const SIDEBAR_SESSION_LIMIT = 5;
const groupLimits = new Map();
// The selected session has a live task projection. A directory read can
// predate it, and session.status can remain running during a user wait.
function displayedTaskStatus() {
  return taskDisplayStatus(deps.current);
}

function childIsSettled(child) {
  return child?.done === true || child?.state === 'settled';
}

function treeGroups(tasks) {
  const pathOrder = [];
  const byPath = new Map();
  for (const task of tasks) {
    const path = typeof task.primary_workspace === 'string' && task.primary_workspace ? task.primary_workspace : null;
    if (!path) continue;
    if (!byPath.has(path)) {
      byPath.set(path, { path, name: workspaceDisplayName(path), depth: 0, tasks: [], children: [], parent: null });
      pathOrder.push(path);
    }
    byPath.get(path).tasks.push(task);
  }
  const nodes = pathOrder.map(path => byPath.get(path));
  for (const node of nodes) {
    let parent = null;
    for (const candidate of nodes) {
      if (candidate.path === node.path) continue;
      if (node.path.startsWith(`${candidate.path}/`) && (!parent || candidate.path.length > parent.path.length)) parent = candidate;
    }
    node.parent = parent;
    if (parent) parent.children.push(node);
  }
  const roots = nodes.filter(node => !node.parent);
  const out = [];
  const walk = (node, depth) => {
    node.depth = depth;
    out.push(node);
    for (const child of node.children) walk(child, depth + 1);
  };
  for (const root of roots) walk(root, 0);
  return out;
}

function applyManualSessionOrder(ids) {
  deps.settings.manualOrder = { ...(deps.settings.manualOrder ?? {}), sessions: ids };
  deps.settings.sortMode = 'manual';
  deps.saveSettings();
}

function reorderManualSession(draggedId, targetId, groupTasks) {
  const groupIds = groupTasks.map(task => task.id);
  const ids = manualSessionIds().filter(id => groupIds.includes(id));
  for (const id of groupIds) if (!ids.includes(id)) ids.push(id);
  const from = ids.indexOf(draggedId);
  const to = ids.indexOf(targetId);
  if (from < 0 || to < 0 || from === to) return;
  ids.splice(to, 0, ids.splice(from, 1)[0]);
  // Keep tasks from other groups in their existing relative order.
  const others = manualSessionIds().filter(id => !groupIds.includes(id));
  applyManualSessionOrder([...others, ...ids]);
}

function moveSidebarItem(items, source, target, after) {
  const ordered = items.filter(item => item !== source);
  const index = target == null ? ordered.length : ordered.indexOf(target) + Number(after);
  ordered.splice(index, 0, source);
  return ordered;
}

function groupToggle(key, name, path, collapsed) {
  const toggle = el('button', 'group-name group-fold');
  toggle.type = 'button';
  toggle.setAttribute('aria-expanded', String(!collapsed));
  toggle.setAttribute('aria-label', path ? `${name} 项目` : name);
  if (path) toggle.setAttribute('aria-description', path);
  else toggle.dataset.tooltip = name;
  if (path) toggle.append(iconNode(collapsed ? 'projectFolder' : 'projectFolderOpen', { size: 15, stroke: 1.35 }));
  toggle.append(el('span', 'group-name-text', name));
  if (!path) toggle.append(iconNode(collapsed ? 'chevronRight' : 'chevronDown', { size: 13 }));
  toggle.addEventListener('click', () => toggleGroup(key));
  return toggle;
}

function appendPinnedGroup(list, tasks) {
  if (!tasks.length) return;
  const key = '(pinned)';
  const collapsed = deps.foldedGroups.has(key);
  const section = el('section', 'workspace-group pinned-group');
  section.setAttribute('role', 'treeitem');
  section.setAttribute('aria-label', '置顶');
  section.setAttribute('aria-expanded', String(!collapsed));
  section.dataset.groupKey = key;
  const head = el('div', 'workspace-group-head');
  head.append(groupToggle(key, '置顶', null, collapsed));
  section.append(head);
  if (!collapsed) {
    const sessions = el('div', 'workspace-sessions');
    for (const task of tasks) sessions.append(sessionRow(task, null));
    section.append(sessions);
  }
  list.append(section);
}

// A repaint replaces every row node, so keyboard focus on a session action
// would fall back to the document body. Remember only focus that was on a
// session row inside the sidebar list, and restore it on the rebuilt row.
function captureSidebarFocus(list) {
  if (document.querySelector('.sidebar-rename-input')) return null;
  const active = document.activeElement;
  if (!active || !list.contains(active)) return null;
  if (active.matches('input, textarea, select, [contenteditable="true"]')) return null;
  const row = active.closest('.session-row');
  if (!row || !list.contains(row) || !row.dataset.sessionId || !row.dataset.sourceId) return null;
  let control;
  if (active === row) control = null;
  else if (active.classList.contains('session-more')) control = '.session-more';
  else if (active.classList.contains('session-pin')) control = '.session-pin';
  else if (active.matches('.session-row-actions .session-action')) control = '.session-row-actions .session-action:not(.session-pin)';
  else return null;
  return { sessionId: row.dataset.sessionId, sourceId: row.dataset.sourceId, control };
}

function restoreSidebarFocus(list, focus) {
  if (!focus || document.querySelector('.sidebar-rename-input')) return;
  // Never pull focus from another control, dialog or input that took it.
  const current = document.activeElement;
  if (current && current !== document.body && current.isConnected) return;
  const rows = list.querySelectorAll(`.session-row[data-session-id="${CSS.escape(focus.sessionId)}"][data-source-id="${CSS.escape(focus.sourceId)}"]`);
  // Missing, ambiguous or cross-source rows never receive focus.
  if (rows.length !== 1) return;
  const row = rows[0];
  row.focus({ preventScroll: true });
  if (!focus.control) return;
  // The pin and archive controls are display:none until the row has focus.
  row.querySelector(focus.control)?.focus({ preventScroll: true });
}

function renderSidebar() {
  if (deps.sideMode) return;
  const list = deps.$('workspace-list');
  const focus = captureSidebarFocus(list);
  try {
    renderSidebarList(list);
  } finally {
    restoreSidebarFocus(list, focus);
  }
}

function renderSidebarList(list) {
  list.replaceChildren();
  hideHoverCard();
  deps.$('create-workspace').hidden = !!deps.sidebarQuery;
  if (deps.tasksLoading && !deps.tasks.length) {
    const status = el('p', 'workspace-empty', '正在加载分区和会话…');
    status.setAttribute('role', 'status');
    list.append(status);
    return;
  }
  const visible = visibleTasks();
  const mode = deps.settings.groupMode ?? 'workspace';
  if (deps.sidebarQuery) {
    const q = deps.sidebarQuery.trim().toLowerCase();
    const projects = [...new Set([...deps.tasks.map(t => t.primary_workspace), ...[...deps.chosenWorkspaces.values()].map(w => w.path)])].filter(path =>
      path && workspaceDisplayName(path).toLowerCase().includes(q));
    for (const path of projects.slice(0, 8)) {
      const button = el('button', 'bot-search-result');
      button.append(iconNode('folder'), el('span', 'bot-quick-name', workspaceDisplayName(path)), el('small', '', deps.botText('项目', 'Project')));
      button.onclick = () => {
        document.querySelector('.sidebar-search-input')?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
        deps.revealSidebarProject(path); renderSidebar(); focusSidebarGroup(path);
        const item = deps.tasks.find(t => t.primary_workspace === path && !t.archived && !t.archived_at && !isBotTaskSession(t));
        if (item) deps.action(() => deps.openTask(item));
        else deps.action(async () => {
          const folder = deps.chosenWorkspaces.get(deps.workspaceKey(path)) || await deps.api.chooseRecentWorkspace(path);
          if (folder) { deps.dismissPage(); deps.selectWorkspace(folder); }
        });
      };
      list.append(button);
    }
    deps.botNav.search(list, q);
    const titleMatches = visible.slice(0, 20);
    if (titleMatches.length) {
      list.append(el('p', 'sidebar-search-note', '会话'));
      for (const task of titleMatches) list.append(sessionRow(task, null));
    }
    if (visible.length > 20) list.append(el('p', 'sidebar-search-note', `标题匹配仅显示前 20 条，请缩小搜索范围。`));
    if (deps.contentSearch.query === q) {
      if (deps.contentSearch.status === 'searching') {
        list.append(el('p', 'sidebar-search-note', `正在搜索会话内容…（${deps.contentSearch.scanned}/${deps.contentSearch.total}）`));
      } else if (deps.contentSearch.status === 'done') {
        if (deps.contentSearch.results.length) {
          list.append(el('p', 'sidebar-search-note', '内容'));
          for (const result of deps.contentSearch.results) list.append(contentResultRow(result));
        }
        list.append(el('p', 'sidebar-search-note', '内容搜索仅覆盖当前会话；其他会话内容未读取。'));
      }
    }
    if (!titleMatches.length && deps.contentSearch.query === q && deps.contentSearch.status === 'done' && !deps.contentSearch.results.length) {
      list.append(el('p', 'workspace-empty', '无匹配会话'));
    }
    return;
  }
  const { pinned: pinnedTasks } = splitPinnedTasks(visible, deps.settings.pinnedSessions);
  const pinnedIds = new Set(pinnedTasks.map(task => task.id));
  if (mode === 'flat') {
    appendPinnedGroup(list, pinnedTasks);
    appendGroup(list, { flat: true, name: '全部会话', tasks: visible });
    return;
  }

  const groupedTasks = visible.filter(task => !workspacePreference(task.primary_workspace)?.removed);
  // Only folder choices are persisted. A saved path never grants access to a directory.
  const extraPaths = [];
  if (mode === 'workspace' && deps.settings.archivedFilter !== 'only') {
    const indexed = new Set(groupedTasks.map(task => deps.workspaceKey(task.primary_workspace)));
    if (!deps.sidebarQuery) for (const task of deps.tasks) {
      const path = deps.workspaceKey(task.primary_workspace);
      if (!path || indexed.has(path) || task.archived_at || task.archived || workspacePreference(path)?.removed) continue;
      if (isBotTaskSession(task)) {
        extraPaths.push(path);
        indexed.add(path);
      }
    }
    for (const [path, preference] of Object.entries(deps.settings.workspacePreferences)) {
      if (preference?.workspaceId && !preference.removed && !indexed.has(path)) extraPaths.push(path);
    }
  }
  // Only accept drags from this render of the sidebar, never an externally supplied path.
  let dragged = null;
  const { loose, spaces } = workspaceTaskGroups(groupedTasks, extraPaths);
  appendGroup(list, { temporary: true, name: '临时会话', tasks: loose });
  appendPinnedGroup(list, pinnedTasks);
  const groups = mode === 'tree' ? treeGroups(groupedTasks) : spaces;
  const manual = manualGroupPaths();
  if (manual.length) {
    const rank = new Map(manual.map((path, index) => [path, index]));
    groups.sort((a, b) => (rank.get(a.path) ?? Infinity) - (rank.get(b.path) ?? Infinity));
  }
  if (mode === 'tree') {
    for (const group of groups) {
      if (![...deps.foldedGroups].some(key => group.path.startsWith(key + '/'))) appendGroup(list, group);
    }
    return;
  }
  const projectsByWorkspace = new Map(deps.settings.sidebarWorkspaces.map(space => [space.id, []]));
  for (const group of groups) {
    const id = workspacePreference(group.path)?.workspaceId;
    const parent = projectsByWorkspace.get(id) ?? projectsByWorkspace.get('default');
    group.name = workspaceDisplayName(group.path);
    parent.push(group);
  }
  for (const space of deps.settings.sidebarWorkspaces) {
    appendGroup(list, { space, name: space.name, projects: projectsByWorkspace.get(space.id) });
  }

  function appendGroup(parent, group, owner) {
    const { space } = group;
    const section = el('section', space ? 'sidebar-workspace' : 'workspace-group');
    section.setAttribute('role', 'treeitem');
    section.setAttribute('aria-label', group.name);
    if (group.path) section.dataset.workspacePath = group.path;
    if (group.depth) section.style.paddingLeft = `${Math.min(group.depth, 6) * 14}px`;
    const key = space ? 'workspace:' + space.id : group.path ?? (group.flat ? '(flat)' : '(loose)');
    section.dataset.groupKey = key;
    const collapsed = deps.foldedGroups.has(key);
    section.setAttribute('aria-expanded', String(!collapsed));
    const head = el('div', 'workspace-group-head');
    head.draggable = !!(space || group.path);
    const groupButton = groupToggle(key, group.name, group.path, collapsed);
    head.append(groupButton);
    if (!group.flat) {
      const create = el('button', 'group-new');
      create.type = 'button';
      const title = space ? `在 ${group.name} 添加项目` : group.path ? `在 ${group.name} 新建会话` : '新建临时会话';
      create.setAttribute('aria-label', title);
      create.dataset.tooltip = title;
      create.append(iconNode('plus', { size: 16 }));
      create.addEventListener('click', () => {
        if (space) {
          deps.openDirectoryPicker(folder => {
            assignProject(folder.path, space);
            deps.selectWorkspace(folder);
          });
          return;
        }
        if (group.temporary) void deps.newSession();
        else deps.action(() => deps.createTaskInWorkspace(group.path));
      });
      head.append(create);
    }
    if (space || group.path) {
      const more = el('button', 'group-more');
      more.type = 'button';
      more.dataset.tooltip = space ? '分区操作' : '项目操作';
      more.setAttribute('aria-label', more.dataset.tooltip + '：' + group.name);
      more.append(iconNode('more', { size: 16 }));
      more.addEventListener('click', () => {
        const items = [];
        if (space) {
          items.push({ label: '重命名分区', icon: 'edit', onSelect: () => editWorkspace(more, space) });
          if (space.id !== 'default') items.push({ label: '删除分区', icon: 'trash', danger: true, onSelect: () => removeWorkspace(space, more) });
        } else {
          items.push(
            { label: '复制项目路径', icon: 'copy', onSelect: () => copyText(deps.api, group.path) },
            { label: '重命名项目', icon: 'edit', onSelect: () => editSidebarName(more, {
              title: '重命名项目', field: '项目名称', initial: group.name,
              focusKey: key, save: name => updateWorkspacePreference(group.path, { name }),
            }) },
          );
          if (mode === 'workspace' && deps.settings.sidebarWorkspaces.length > 1) {
            items.push({ label: '移至分区…', icon: 'layers', onSelect: () => openMenu({
              anchor: more, align: 'end',
              items: deps.settings.sidebarWorkspaces.filter(item => item !== owner).map(item => ({
                label: item.name, onSelect: () => {
                  assignProject(group.path, item);
                  renderSidebar();
                  focusSidebarGroup(key);
                },
              })),
            }) });
          }
          items.push({ label: '移除项目', icon: 'trash', danger: true, onSelect: () => removeProject(group, more) });
        }
        openMenu({ anchor: more, width: 240, align: 'end', items });
      });
      head.insertBefore(more, head.lastChild);
    }
    if (group.path) {
      groupButton.addEventListener('mouseenter', () => showHoverCard(head, () => ({
        title: group.name,
        lines: [homeAbbreviated(group.path)],
        copy: group.path,
      })));
      groupButton.addEventListener('mouseleave', hideHoverCard);
    }
    if (head.draggable) {
      head.addEventListener('dragstart', event => {
        hideHoverCard();
        dragged = group;
        event.dataTransfer.setData('text/leveler-group', key);
        event.dataTransfer.effectAllowed = 'move';
        section.classList.add('dragging');
      });
      head.addEventListener('dragend', () => {
        dragged = null;
        section.classList.remove('dragging');
        list.querySelectorAll('[data-drop]').forEach(node => delete node.dataset.drop);
      });
      const dropPosition = event => {
        if (!dragged || (dragged.space && !space)) return null;
        event.stopPropagation();
        if (dragged === group) return null;
        event.preventDefault();
        if (dragged.path && space) return 'inside';
        const rect = head.getBoundingClientRect();
        return event.clientY < rect.top + rect.height / 2 ? 'before' : 'after';
      };
      section.addEventListener('dragover', event => {
        const position = dropPosition(event);
        if (position) section.dataset.drop = position;
      });
      section.addEventListener('dragleave', event => {
        if (section.dataset.drop === 'inside' || !section.contains(event.relatedTarget)) delete section.dataset.drop;
      });
      section.addEventListener('drop', event => {
        const position = dropPosition(event);
        if (!position) return;
        const after = position === 'after';
        if (dragged.space) {
          deps.settings.sidebarWorkspaces = moveSidebarItem(deps.settings.sidebarWorkspaces, dragged.space, space, after);
          deps.saveSettings();
        } else {
          const paths = [...new Set([...manual, ...groups.map(item => item.path)])];
          const ordered = moveSidebarItem(paths, dragged.path, group.path, after);
          deps.settings.manualOrder = { ...deps.settings.manualOrder, groups: ordered };
          if (mode === 'workspace') assignProject(dragged.path, space ?? owner);
          else deps.saveSettings();
        }
        renderSidebar();
      });
    }
    section.append(head);
    if (!collapsed && space) {
      for (const project of group.projects) appendGroup(section, project, space);
      if (!group.projects.length) section.append(el('p', 'workspace-empty', '暂无项目'));
    } else if (!collapsed) {
      const sessions = el('div', 'workspace-sessions');
      const unpinned = group.tasks.filter(task => !pinnedIds.has(task.id));
      const limit = groupLimits.get(key) ?? SIDEBAR_SESSION_LIMIT;
      const expanded = limit >= unpinned.length;
      const shown = unpinned.slice(0, limit);
      for (const task of shown) sessions.append(sessionRow(task, group));
      if (!unpinned.length && !group.tasks.length && group.depth === undefined) sessions.append(el('p', 'workspace-empty', '暂无会话'));
      if (unpinned.length > SIDEBAR_SESSION_LIMIT) {
        const rest = el('button', 'group-overflow');
        rest.type = 'button';
        rest.setAttribute('aria-expanded', String(expanded));
        rest.textContent = expanded ? '收起' : `展开其余 ${unpinned.length - limit} 个会话`;
        rest.addEventListener('click', () => {
          if (expanded) groupLimits.delete(key);
          else groupLimits.set(key, limit + SIDEBAR_SESSION_LIMIT);
          renderSidebar();
        });
        sessions.append(rest);
      }
      section.append(sessions);
    }
    parent.append(section);
  }
}

function contentResultRow(result) {
  const row = el('button', 'sidebar-content-result');
  row.type = 'button';
  row.append(el('span', 'sidebar-content-title', result.title || '当前会话'), el('span', 'session-snippet', result.snippet));
  row.addEventListener('click', () => {
    deps.revealTranscriptMessage(result.messageId);
  });
  return row;
}

function runContentSearch(query) {
  const q = query.trim().toLowerCase();
  deps.contentSearchSeq += 1;
  if (!q) {
    void deps.botNav.searchTasks('');
    deps.contentSearch = { query: '', status: 'idle', results: [], scanned: 0, total: 0 };
    return;
  }
  const results = [];
  const title = deps.current?.session?.title || '当前会话';
  for (const message of deps.current?.messages ?? []) {
    const text = String(message.text ?? '');
    const at = text.toLowerCase().indexOf(q);
    if (at < 0) continue;
    const start = Math.max(0, at - 40);
    const end = Math.min(text.length, at + q.length + 60);
    results.push({ messageId: message.id, title, snippet: `${start ? '…' : ''}${text.slice(start, end)}${end < text.length ? '…' : ''}` });
    if (results.length >= 20) break;
  }
  void deps.botNav.searchTasks(q);
  deps.contentSearch = { query: q, status: 'done', results, scanned: deps.current ? 1 : 0, total: deps.current ? 1 : 0 };
  renderSidebar();
}

function toggleGroup(key) {
  if (deps.foldedGroups.has(key)) deps.foldedGroups.delete(key); else deps.foldedGroups.add(key);
  deps.saveSettings();
  renderSidebar();
  focusSidebarGroup(key);
}

let hoverCardTimer = null;
let hoverCardNode = null;

function hideHoverCard() {
  clearTimeout(hoverCardTimer);
  hoverCardTimer = null;
  if (hoverCardNode) { hoverCardNode.remove(); hoverCardNode = null; }
}

function homeAbbreviated(path) {
  return String(path ?? '').replace(/^\/Users\/[^/]+/, '~');
}

function showHoverCard(anchor, build) {
  hideHoverCard();
  if (document.querySelector('.menu, .header-popover')) return;
  hoverCardTimer = setTimeout(() => {
    const content = build();
    if (!content) return;
    const card = el('div', 'sidebar-hover-card');
    card.setAttribute('role', 'button');
    card.tabIndex = 0;
    if (content.copy) card.setAttribute('aria-label', `复制: ${content.copy}`);
    card.append(el('div', 'hover-card-title', content.title));
    for (const line of content.lines ?? []) card.append(el('div', 'hover-card-line', line));
    if (content.copy) {
      const copy = async () => {
        if (window.getSelection()?.toString()) return;
        await copyText(deps.api, content.copy, { quiet: true });
        card.replaceChildren(el('div', 'hover-card-copied', '已复制'));
      };
      card.addEventListener('click', copy);
      card.addEventListener('keydown', event => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        copy();
      });
    }
    document.body.append(card);
    const rect = anchor.getBoundingClientRect();
    card.style.left = `${Math.round(Math.min(innerWidth - card.offsetWidth - 8, rect.left + rect.width + 8))}px`;
    card.style.top = `${Math.round(Math.max(8, Math.min(innerHeight - card.offsetHeight - 8, rect.top)))}px`;
    hoverCardNode = card;
  }, 800);
}

function sessionRow(task, group = null) {
  const row = el('div', 'session-row');
  row.setAttribute('role', 'treeitem');
  row.dataset.sessionId = task.id;
  row.dataset.sourceId = task.source_id ?? '';
  const unconfirmed = !selectedTask(task) && task.status_confirmed === false;
  const status = selectedTask(task) ? displayedTaskStatus() : unconfirmed ? 'unknown' : task.status ?? 'unknown';
  row.dataset.status = status;
  row.setAttribute('aria-selected', String(selectedTask(task)));
  row.tabIndex = 0;
  const archived = task.archived === true || !!task.archived_at;
  row.draggable = !archived;
  const dot = el('span', 'session-status-dot');
  dot.dataset.status = status;
  dot.title = unconfirmed ? '实时状态未确认' : deps.LABELS[status] ?? deps.LABELS.unknown;
  if (unconfirmed) {
    dot.classList.add('unconfirmed');
    dot.textContent = '?';
  }
  const displayName = botSessionTitle(task.title);
  const title = el('span', 'session-title', displayName || '未命名会话');
  if (archived) title.style.color = 'var(--ink-caption)';
  const meta = el('span', 'session-meta', archived ? '已归档' : relativeActivity(task.last_activity_at ?? task.updated_at));
  const pinned = deps.settings.pinnedSessions.includes(task.id);
  row.setAttribute('aria-description', [pinned && '已置顶', dot.title].filter(Boolean).join('，'));
  const actions = el('span', 'session-row-actions');
  const pinLabel = pinned ? '取消置顶' : '置顶会话';
  const pin = iconButton('pin', pinLabel, {
    size: 14, className: 'icon-button session-action session-pin',
    tooltip: pinLabel,
    onClick: event => { event.stopPropagation(); toggleSessionPin(task.id, '.session-pin'); },
  });
  pin.setAttribute('aria-pressed', String(pinned));
  const archive = el('button', 'icon-button session-action');
  archive.type = 'button';
  archive.setAttribute('aria-label', `${archived ? '取消归档' : '归档'} ${displayName || '未命名会话'}`);
  archive.title = archived ? '取消归档' : '归档会话';
  archive.append(iconNode('archive', { size: 14 }));
  archive.addEventListener('click', event => { event.stopPropagation(); archived ? unarchiveTask(task) : archiveTask(task); });
  actions.append(pin, archive);
  const more = el('button', 'icon-button session-more');
  more.type = 'button';
  more.setAttribute('aria-label', `会话操作：${displayName || '未命名会话'}`);
  more.append(iconNode('more', { size: 16 }));
  more.addEventListener('click', event => { event.stopPropagation(); openSessionMenu(task, more); });
  const copy = el('span', 'session-copy');
  copy.append(title);
  if (deps.sidebarQuery && task.primary_workspace) copy.append(el('span', 'session-snippet', [isBotTaskSession(task) ? 'Bot' : '', task.primary_workspace].filter(Boolean).join(' · ')));
  if (deps.sidebarQuery) row.classList.add('search-result');
  row.append(dot, copy, meta, more, actions);
  row.addEventListener('click', () => {
    if (deps.loading || deps.uncertain || deps.uploadPending()) return;
    if (selectedTask(task)) { deps.dismissPage(); deps.render(); deps.closeNarrowSidebar(); return; }
    deps.action(() => deps.openTask(task));
  });
  row.addEventListener('dblclick', event => {
    event.preventDefault();
    event.stopPropagation();
    // The first click of a double click may be opening this (inactive) task,
    // which sets `loading`; retry after that settles and re-query the live
    // title node because opening re-renders the sidebar.
    const begin = () => {
      if (deps.loading || deps.uncertain) { setTimeout(begin, 50); return; }
      const liveRow = [...document.querySelectorAll('#workspace-list .session-row')]
        .find(node => node.dataset.sessionId === task.id);
      const liveTitle = liveRow?.querySelector('.session-title');
      if (liveTitle) beginSidebarRename(task, liveTitle);
    };
    begin();
  });
  row.addEventListener('keydown', event => {
    if (event.target !== row || (event.key !== 'Enter' && event.key !== ' ')) return;
    event.preventDefault();
    row.click();
  });
  row.addEventListener('contextmenu', event => { event.preventDefault(); openSessionMenu(task, more); });
  row.addEventListener('mouseenter', () => showHoverCard(row, () => ({
    title: displayName || '未命名会话',
    lines: [
      relativeActivity(task.last_activity_at ?? task.updated_at),
      unconfirmed || ['running', 'waiting_user'].includes(status) ? dot.title : '',
      archived ? '已归档' : '',
    ].filter(Boolean),
    copy: displayName || '',
  })));
  row.addEventListener('mouseleave', hideHoverCard);
  row.addEventListener('dragstart', event => {
    if (!row.draggable) return;
    event.dataTransfer?.setData('text/leveler-session', task.id);
    event.dataTransfer.effectAllowed = 'move';
    row.classList.add('dragging');
  });
  row.addEventListener('dragend', () => row.classList.remove('dragging'));
  row.addEventListener('dragover', event => {
    if (!row.draggable || !event.dataTransfer.types.includes('text/leveler-session')) return;
    event.preventDefault();
    row.classList.add('drag-over');
  });
  row.addEventListener('dragleave', () => row.classList.remove('drag-over'));
  row.addEventListener('drop', event => {
    row.classList.remove('drag-over');
    const dragged = event.dataTransfer?.getData('text/leveler-session');
    if (dragged && dragged !== task.id && group) {
      event.preventDefault();
      reorderManualSession(dragged, task.id, group.tasks);
      renderSidebar();
    }
  });
  return row;
}

function beginSidebarRename(task, titleNode) {
  if (document.querySelector('.sidebar-rename-input')) return;
  const input = el('input', 'sidebar-rename-input');
  input.value = botSessionTitle(task.title) || '';
  input.maxLength = 256;
  input.setAttribute('aria-label', '会话标题');
  titleNode.replaceWith(input);
  input.focus();
  input.select();
  let finished = false;
  const finish = async commit => {
    if (finished) return;
    finished = true;
    const name = input.value.trim();
    input.replaceWith(titleNode);
    if (!commit || !name || name === botSessionTitle(task.title)) { renderSidebar(); return; }
    try {
      await deps.action(async () => {
        const snapshot = await deps.api.snapshot(task.id);
        const command = renameCommand(task.id, name);
        await deps.api.deliver(commandEnvelope(task.id, command, snapshot.last_sequence ?? 0));
        await deps.refreshTasks();
        if (deps.current?.session.id === task.id) await deps.refreshMetadata();
        // The task index can trail the confirmed rename by one refresh. The
        // Runtime accepted this exact title; show it now rather than leaving
        // the old title until an unrelated refresh.
        const renamed = deps.tasks.find(item => item.id === task.id);
        if (renamed && renamed.title !== name) renamed.title = name;
        renderSidebar();
        toast('标题已更新', { tone: 'success', holdMs: 1600 });
      });
    } catch (error) {
      toast(error.message, { tone: 'error' });
      renderSidebar();
    }
  };
  input.addEventListener('keydown', event => {
    if (event.isComposing) return;
    if (event.key === 'Enter') { event.preventDefault(); finish(true); }
    else if (event.key === 'Escape') { event.preventDefault(); finish(false); }
  });
  input.addEventListener('blur', () => { if (!finished) finish(false); });
}

function openSessionMenu(task, anchor) {
  const archived = task.archived === true || !!task.archived_at;
  openMenu({
    anchor,
    width: 220,
    items: [
      { label: deps.settings.pinnedSessions.includes(task.id) ? '取消置顶' : '置顶', icon: 'pin', onSelect: () => toggleSessionPin(task.id, '.session-more') },
      // The title editor refuses to start while an action owns the loading
      // guard, so open the task first and enter editing only after it clears.
      { label: '重命名', icon: 'edit', onSelect: () => deps.action(async () => { await deps.openTask(task); }).then(() => { if (deps.current?.session.id === task.id) deps.beginTitleEdit(); }) },
      { label: '分叉会话', icon: 'fork', onSelect: () => deps.action(() => forkTask(task)) },
      archived
        ? { label: '取消归档', icon: 'archive', onSelect: () => unarchiveTask(task) }
        : { label: '归档', icon: 'archive', onSelect: () => archiveTask(task) },
      { label: '复制会话 ID', icon: 'copy', onSelect: () => copyText(deps.api, task.id) },
      { label: '删除会话', icon: 'trash', danger: true, disabled: deps.loading || !!deps.uncertain, onSelect: () => deleteTask(task) },
    ],
  });
}

async function forkTask(task) {
  const known = new Set(deps.tasks.map(item => item.id));
  // The runtime addresses commands through the selected session; a sidebar
  // fork of a non-current task must open it rather than fail silently.
  if (!selectedTask(task)) await deps.openTask(task);
  await deps.deliver({
    type: 'fork_session',
    session_id: task.id,
  }, commandEnvelope(task.id, { type: 'fork_session', session_id: task.id }, null));
  await deps.refreshTasks();
  const created = deps.tasks.find(item => !known.has(item.id));
  if (!created) {
    toast('分叉已提交，但任务列表尚未返回副本；请刷新后查看', { tone: 'warning', holdMs: 4200 });
    return;
  }
  toast('已创建分叉会话', { tone: 'success', holdMs: 1800 });
  await deps.openTask(created);
}

async function unarchiveTask(task) {
  await deps.action(async () => {
    if (!selectedTask(task)) await deps.openTask(task);
    await deps.deliver({ type: 'unarchive_session', session_id: task.id });
    await deps.refreshTasks();
    const restored = sessionInSource(deps.tasks, task.id, task.source_id);
    if (!restored || restored.archived === true || restored.archived_at) {
      throw new Error('Runtime 尚未确认取消归档，请刷新列表');
    }
    await deps.refreshMetadata();
    toast('会话已恢复', { tone: 'success', holdMs: 1800 });
  });
}

async function archiveTask(task) {
  const ok = await confirmDialog({
    title: '归档会话？',
    body: '归档后将从默认会话列表隐藏，完整对话记录保留。可在“视图选项 → 仅归档”中恢复。',
    confirm: '归档',
    danger: true,
  });
  if (!ok) return;
  await deps.action(async () => {
    if (!selectedTask(task)) await deps.openTask(task);
    await deps.deliver({ type: 'archive_session', session_id: task.id });
    await deps.refreshTasks();
    if ((deps.settings.archivedFilter ?? 'default') === 'default' && sessionInSource(deps.tasks, task.id, task.source_id)) {
      throw new Error('Runtime 尚未确认会话归档，请刷新列表');
    }
    if (deps.current?.session.id === task.id) {
      deps.current = null;
      deps.history = [];
      deps.resetTranscriptSurface();
      deps.$('conversation').replaceChildren();
      deps.render();
    }
    toast('会话已归档', { tone: 'info', holdMs: 2200 });
  });
}

function archiveCurrent() {
  if (!deps.current) return;
  const task = deps.tasks.find(selectedTask)
    ?? { id: deps.current.session.id, title: deps.current.session.title || deps.current.session.goal, source_id: deps.currentSource };
  archiveTask(task);
}

async function deleteTask(task) {
  if (deps.loading || deps.uncertain) return;
  const ok = await confirmDialog({
    title: '删除会话？',
    body: `将永久删除“${botSessionTitle(task.title) || '未命名会话'}”的会话记录。此操作无法撤销。`,
    confirm: '删除',
    danger: true,
  });
  if (!ok || deps.loading || deps.uncertain) return;
  await deps.action(async () => {
    if (!await removeStoredTask(task)) {
      toast('未收到删除确认。连接恢复后可刷新会话列表。', {
        tone: 'warning',
        holdMs: 6500,
        action: { label: '刷新会话列表', onClick: () => deps.action(deps.refreshTasks) },
      });
      return;
    }
    await deps.refreshTasks();
    toast('已删除会话', { tone: 'success', holdMs: 1800 });
  });
}

async function removeStoredTask(task) {
  const result = await deps.api.deleteTask({ id: task.id, source_id: task.source_id });
  if (result.status !== 'deleted') return false;
  deps.dropWorkspace(task);
  try { localStorage.removeItem('codeleveler.summary.v1:' + deps.draftKeyFor(task.source_id, task.id)); }
  catch { toast('无法清理会话摘要偏好', { tone: 'warning' }); }
  if (deps.settings.pinnedSessions.includes(task.id)) {
    deps.settings.pinnedSessions = deps.settings.pinnedSessions.filter(id => id !== task.id);
    deps.saveSettings();
  }
  deps.drafts.delete(task.id);
  deps.cleanDrafts.delete(task.id);
  deps.legacyDrafts.delete(task.id);
  deps.attachmentDrafts.delete(deps.draftKeyFor(task.source_id, task.id));
  deps.saveDrafts();
  if (deps.current?.session.id === task.id && deps.currentSource === task.source_id) {
    deps.current = null;
    deps.currentSource = null;
    deps.history = [];
    deps.activeView = 'chat';
    deps.resetScheduleProjection();
    deps.resetMcpForSessionChange();
    deps.resetMemoryForSessionChange();
    deps.resetSkillsForSessionChange();
    deps.draftScanSeq += 1;
    deps.$('message').value = deps.drafts.get('new-session') ?? '';
    deps.queueDraftScan('new-session', deps.$('message').value);
    deps.composerError('');
    deps.resetTranscriptSurface();
    deps.$('conversation').replaceChildren();
    deps.render();
  }
  return true;
}

function openAccountMenu(anchor) {
  openMenu({
    anchor, width: 220, side: 'top',
    items: [
      { label: '设置', icon: 'settings', shortcut: '⌘ ,', onSelect: () => deps.openSettings('general') },
      { label: '意见反馈', icon: 'feedback', onSelect: deps.openFeedbackDialog },
    ],
  });
}

function openConversationMenu(anchor) {
  openMenu({
    anchor, width: 232, align: 'end',
    items: [
      { label: '复制会话为 Markdown', icon: 'copy', disabled: !deps.current, onSelect: copyConversationMarkdown },
      { label: '反馈', icon: 'feedback', onSelect: () => deps.openFeedbackDialog() },
    ],
  });
}

async function copyConversationMarkdown() {
  if (!deps.current) return;
  const markdown = conversationMarkdown(deps.current.session, deps.current.messages);
  if (!markdown) {
    toast('当前会话还没有可复制的对话', { tone: 'warning', holdMs: 2200 });
    return;
  }
  await copyText(deps.api, markdown);
}

function openViewOptions(anchor) {
  const archived = deps.settings.archivedFilter ?? 'default';
  const group = deps.settings.groupMode ?? 'workspace';
  const sort = deps.settings.sortMode ?? 'updated';
  openMenu({
    anchor, width: 236, align: 'end',
    items: [
      { heading: '分组' },
      { label: '按分区', checked: group === 'workspace', onSelect: () => { deps.settings.groupMode = 'workspace'; deps.saveSettings(); renderSidebar(); } },
      { label: '按目录树', checked: group === 'tree', onSelect: () => { deps.settings.groupMode = 'tree'; deps.saveSettings(); renderSidebar(); } },
      { label: '平铺', checked: group === 'flat', onSelect: () => { deps.settings.groupMode = 'flat'; deps.saveSettings(); renderSidebar(); } },
      { heading: '排序' },
      { label: '最近更新', checked: sort === 'updated', onSelect: () => { deps.settings.sortMode = 'updated'; deps.saveSettings(); renderSidebar(); } },
      { label: '创建时间', checked: sort === 'created', onSelect: () => { deps.settings.sortMode = 'created'; deps.saveSettings(); renderSidebar(); } },
      { label: '名称', checked: sort === 'name', onSelect: () => { deps.settings.sortMode = 'name'; deps.saveSettings(); renderSidebar(); } },
      { label: '手动排序', checked: sort === 'manual', onSelect: () => {
        deps.settings.sortMode = 'manual';
        if (!manualSessionIds().length) deps.settings.manualOrder = { ...(deps.settings.manualOrder ?? {}), sessions: [...deps.tasks].map(task => task.id) };
        const paths = workspaceTaskGroups(deps.tasks).spaces.map(space => space.path);
        if (!manualGroupPaths().length) deps.settings.manualOrder = { ...(deps.settings.manualOrder ?? {}), groups: paths };
        deps.saveSettings(); renderSidebar();
      } },
      { heading: '归档' },
      { label: '默认（不含归档）', checked: archived === 'default', onSelect: () => setArchivedFilter('default') },
      { label: '包含归档', checked: archived === 'all', onSelect: () => setArchivedFilter('all') },
      { label: '仅归档', checked: archived === 'only', onSelect: () => setArchivedFilter('only') },
    ],
  });
}

function setArchivedFilter(value) {
  deps.settings.archivedFilter = value;
  deps.saveSettings();
  deps.action(deps.refreshTasks);
}

function openSidebarSearch() {
  if (document.querySelector('.sidebar-search-input')) return;
  const head = document.querySelector('.workspace-section-head');
  const label = head.querySelector('.section-label');
  const input = el('input', 'sidebar-search-input');
  input.type = 'search';
  input.placeholder = deps.botText('筛选侧栏：项目、会话、Bot、群组或任务', 'Filter sidebar: projects, chats, Bots, groups or tasks');
  input.setAttribute('aria-label', '筛选侧栏会话');
  label.replaceWith(input);
  input.focus();
  input.addEventListener('input', () => {
    deps.sidebarQuery = input.value;
    renderSidebar();
    clearTimeout(deps.contentSearchTimer);
    deps.contentSearchTimer = setTimeout(() => runContentSearch(deps.sidebarQuery), 60);
  });
  const close = () => {
    clearTimeout(deps.contentSearchTimer);
    deps.sidebarQuery = '';
    deps.botNav.searchTasks('');
    deps.contentSearchSeq += 1;
    deps.contentSearch = { query: '', status: 'idle', results: [], scanned: 0, total: 0 };
    input.replaceWith(label);
    renderSidebar();
  };
  input.addEventListener('keydown', event => { if (event.key === 'Escape') { event.preventDefault(); close(); } });
  input.addEventListener('blur', () => { if (!input.value) close(); });
}
  return {
    workspacePreference,
    workspaceDisplayName,
    updateWorkspacePreference,
    editWorkspace,
    assignProject,
    selectedTask,
    displayedTaskStatus,
    childIsSettled,
    renderSidebar,
    forkTask,
    unarchiveTask,
    archiveTask,
    removeStoredTask,
    openAccountMenu,
    openConversationMenu,
    openViewOptions,
    openSidebarSearch,
  };
}