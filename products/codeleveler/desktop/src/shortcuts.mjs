// Single source of truth for Desktop keyboard shortcuts and the help dialog.
// renderer.mjs dispatches real keydown events through matchShortcut() and
// renderer-settings.mjs renders the same catalog through shortcutRows().
// Pure data and matchers only: no DOM access, so node tests can import it.

/** Two Escape presses within this window stop a running turn (existing behavior). */
export const ESCAPE_STOP_WINDOW_MS = 450;

/** Why a matching key press did not run, in words a person can read. */
export const SHORTCUT_REASONS = {
  composing: '输入法组合输入中，快捷键暂不触发',
  dialog: '弹窗打开时，快捷键让位给弹窗',
  menu: '菜单打开时，快捷键让位给菜单',
  focus: '仅消息输入框聚焦时可用；不会在未聚焦时触发',
  session: '需要打开会话后可用',
  repository: '需要会话所在的项目目录',
};

export const SHORTCUT_HELP_NOTE = '全局快捷键在输入法组合输入、弹窗或菜单打开时不会触发；输入框里的 Enter、Shift+Enter 与 / 由输入框优先处理。';

const MODIFIER_PARTS = ['mod', 'ctrl', 'alt', 'shift'];
const KEY_ALIASES = { esc: 'escape', return: 'enter', spacebar: ' ', del: 'delete' };

/** @param {unknown} value @returns {'darwin'|'win32'|'linux'} */
export function normalizePlatform(value) {
  return value === 'darwin' ? 'darwin' : value === 'win32' ? 'win32' : 'linux';
}

/** Normalize `event.key` so OS aliases ('Esc'/'Escape', uppercase letters) agree. */
export function normalizeKey(raw) {
  const key = String(raw ?? '');
  const lower = key.toLowerCase();
  if (KEY_ALIASES[lower]) return KEY_ALIASES[lower];
  return lower;
}

/**
 * `combo.mod` is the platform primary modifier (Meta on macOS, Control elsewhere).
 * `combo.code` is the physical key code, used when a keyboard layout reports a
 * different character in `event.key`. `plain` is for composer-scope keys.
 * @typedef {{mod?:boolean, ctrlOnly?:boolean, plain?:boolean, alt?:boolean, shift?:boolean, key:string, code?:string}} ShortcutCombo
 * @typedef {{id:string, label:string, scope:'global'|'composer'|'escape', combo?:ShortcutCombo,
 *   keys:string[], requires?:'session'|'repository', when?:string}} ShortcutEntry
 */

/** @type {ShortcutEntry[]} */
export const SHORTCUTS = [
  {
    id: 'new-session', label: '新建会话', scope: 'global',
    combo: { mod: true, alt: false, shift: false, key: 'n', code: 'KeyN' },
    keys: ['mod', 'N'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'settings', label: '打开设置', scope: 'global',
    combo: { mod: true, alt: false, shift: false, key: ',', code: 'Comma' },
    keys: ['mod', ','], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'shortcuts', label: '快捷键列表', scope: 'global',
    combo: { mod: true, alt: false, key: '/', code: 'Slash' },
    keys: ['mod', '/'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'find', label: '会话内搜索', scope: 'global', requires: 'session',
    combo: { mod: true, alt: false, shift: false, key: 'f', code: 'KeyF' },
    keys: ['mod', 'F'], when: '需要打开会话；输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'files', label: '工作区文件', scope: 'global', requires: 'session',
    combo: { mod: true, alt: false, shift: false, key: 'p', code: 'KeyP' },
    keys: ['mod', 'P'], when: '需要打开会话；输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'terminal', label: '新建终端', scope: 'global',
    combo: { ctrlOnly: true, key: '`', code: 'Backquote' },
    keys: ['ctrl', '`'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'browser', label: '新建浏览器标签', scope: 'global',
    combo: { mod: true, alt: false, key: 't', code: 'KeyT' },
    keys: ['mod', 'T'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'close-tab', label: '关闭标签页', scope: 'global',
    combo: { mod: true, alt: false, key: 'w', code: 'KeyW' },
    keys: ['mod', 'W'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'rightbar', label: '切换右侧边栏', scope: 'global',
    combo: { mod: true, alt: true, shift: false, key: 'b', code: 'KeyB' },
    keys: ['alt', 'mod', 'B'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'sidebar', label: '切换侧边栏', scope: 'global',
    combo: { mod: true, alt: false, shift: false, key: 'b', code: 'KeyB' },
    keys: ['mod', 'B'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'summary', label: '切换会话摘要', scope: 'global',
    combo: { mod: true, alt: true, shift: false, key: 's', code: 'KeyS' },
    keys: ['alt', 'mod', 'S'], when: '输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'open-in-app', label: '用本地应用打开', scope: 'global', requires: 'repository',
    combo: { mod: true, alt: true, shift: false, key: 'o', code: 'KeyO' },
    keys: ['alt', 'mod', 'O'], when: '需要会话所在的项目目录；输入法组合输入、弹窗或菜单打开时不触发',
  },
  {
    id: 'send', label: '发送', scope: 'composer',
    combo: { plain: true, shift: false, key: 'enter', code: 'Enter' },
    keys: ['Enter'], when: '仅消息输入框聚焦时发送，不会在未聚焦时审批',
  },
  {
    id: 'newline', label: '换行', scope: 'composer',
    combo: { plain: true, shift: true, key: 'enter', code: 'Enter' },
    keys: ['shift', 'Enter'], when: '消息输入框内换行，输入框优先处理',
  },
  {
    id: 'command-menu', label: '命令菜单', scope: 'composer',
    combo: { plain: true, key: '/', code: 'Slash' },
    keys: ['/'], when: '在消息输入框中输入 / 打开指令菜单',
  },
  {
    id: 'stop', label: '停止当前回合', scope: 'escape',
    keys: ['Esc', 'Esc'], when: '回合运行中连按两次 Esc；弹窗或菜单打开时不触发',
  },
];

const entryById = new Map(SHORTCUTS.map(entry => [entry.id, entry]));

/** Human-readable modifier glyph/name for the given platform. */
export function modifierLabel(part, platform) {
  const mac = normalizePlatform(platform) === 'darwin';
  const labels = mac
    ? { mod: '⌘', ctrl: '⌃', alt: '⌥', shift: '⇧' }
    : { mod: 'Ctrl', ctrl: 'Ctrl', alt: 'Alt', shift: 'Shift' };
  return labels[part] ?? part;
}

function keyLabel(part, platform) {
  if (MODIFIER_PARTS.includes(part)) return modifierLabel(part, platform);
  if (part === 'Enter' || part === 'Esc') return part;
  return part.length === 1 ? part.toUpperCase() : part;
}

/** `⌘ /` on macOS, `Ctrl /` elsewhere; modifiers follow each OS's order. */
export function shortcutDisplay(platform, id) {
  const entry = entryById.get(id);
  if (!entry) return '';
  const mac = normalizePlatform(platform) === 'darwin';
  const order = mac ? ['ctrl', 'alt', 'shift', 'mod'] : ['mod', 'ctrl', 'alt', 'shift'];
  const modifiers = entry.keys.filter(part => order.includes(part)).sort((a, b) => order.indexOf(a) - order.indexOf(b));
  const rest = entry.keys.filter(part => !order.includes(part));
  return [...modifiers, ...rest].map(part => keyLabel(part, platform)).join(' ');
}

/** Help rows for showShortcuts(); title and aria-label both name the trigger conditions. */
export function shortcutRows(platform) {
  return SHORTCUTS.map(entry => {
    const keys = shortcutDisplay(platform, entry.id);
    const condition = entry.when ? `（${entry.when}）` : '';
    return {
      id: entry.id,
      label: entry.label,
      keys,
      scope: entry.scope,
      when: entry.when ?? '',
      title: `${entry.label}：${keys}${condition}`,
      ariaLabel: `${entry.label}，快捷键 ${keys}${entry.when ? `，${entry.when}` : ''}`,
    };
  });
}

function comboMatches(entry, event, platform) {
  const combo = entry.combo;
  if (!combo) return false;
  const mac = normalizePlatform(platform) === 'darwin';
  const meta = !!event.metaKey;
  const ctrl = !!event.ctrlKey;
  const alt = !!event.altKey;
  const shift = !!event.shiftKey;
  if (combo.ctrlOnly) {
    // Physical Control works the same on every OS (⌃` on macOS, Ctrl+` elsewhere).
    if (!ctrl || meta) return false;
  } else if (combo.plain) {
    if (meta || ctrl || alt) return false;
  } else if (combo.mod) {
    const primary = mac ? meta : ctrl;
    if (!primary) return false;
    if (mac ? ctrl : meta) return false;
  }
  if (combo.alt === true && !alt) return false;
  if (combo.alt === false && alt) return false;
  if (combo.shift === true && !shift) return false;
  if (combo.shift === false && shift) return false;
  // Match the logical key first, then the physical code so non-Latin layouts
  // and OS key-name aliases resolve to the same shortcut.
  if (normalizeKey(event.key) === normalizeKey(combo.key)) return true;
  return !!combo.code && String(event.code ?? '') === combo.code;
}

function blockReason(entry, context) {
  if (context.composing) return 'composing';
  if (context.dialogOpen) return 'dialog';
  if (context.menuOpen) return 'menu';
  if (entry.scope === 'composer') return context.editable && context.composer ? null : 'focus';
  if (entry.requires === 'session' && !context.hasSession) return 'session';
  if (entry.requires === 'repository' && !context.hasRepository) return 'repository';
  return null;
}

/**
 * Resolve one keydown event against the catalog.
 * Returns null when nothing matches, otherwise `{ id, allowed, reason, reasonText }`.
 * Composer-scope keys only resolve as allowed when the message box itself is the
 * focused target; the global document dispatcher never passes `composer: true`,
 * so Enter on an unfocused approval can never be treated as an action here.
 * @param {object} event
 * @param {{platform?:string, context?:{composing?:boolean, dialogOpen?:boolean, menuOpen?:boolean,
 *   editable?:boolean, composer?:boolean, hasSession?:boolean, hasRepository?:boolean}}} [options]
 */
export function matchShortcut(event, { platform, context = {} } = {}) {
  if (!event || typeof event !== 'object') return null;
  for (const entry of SHORTCUTS) {
    if (!comboMatches(entry, event, platform)) continue;
    const reason = blockReason(entry, context);
    return {
      id: entry.id,
      entry,
      allowed: !reason,
      reason: reason ?? null,
      reasonText: reason ? SHORTCUT_REASONS[reason] : '',
    };
  }
  return null;
}

/** True when `now` is the second Escape inside the existing stop window. */
export function isStopEscape(now, lastAt) {
  return Number.isFinite(lastAt) && lastAt > 0 && now - lastAt < ESCAPE_STOP_WINDOW_MS;
}
