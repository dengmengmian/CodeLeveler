// Regression locks for the Desktop shortcut single source and S1/S2 UI wording.
// Pure module tests; no Electron, Runtime, MindSpace or Memory acceptance here.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  SHORTCUTS, SHORTCUT_REASONS, ESCAPE_STOP_WINDOW_MS, matchShortcut, shortcutRows, shortcutDisplay,
  isStopEscape, normalizePlatform,
} from '../src/shortcuts.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.resolve(here, '..');
const read = rel => readFileSync(path.join(desktop, rel), 'utf8');
const lineCount = text => text.replace(/\n$/, '').split('\n').length;

const keyEvent = (overrides = {}) => ({
  key: '', code: '', metaKey: false, ctrlKey: false, altKey: false, shiftKey: false,
  isComposing: false, keyCode: 0, defaultPrevented: false, target: null, ...overrides,
});

test('shortcut catalog is one source used by dispatch, help and the asset allowlist', () => {
  const renderer = read('src/renderer.mjs');
  const settings = read('src/renderer-settings.mjs');
  const main = read('src/main.cjs');
  assert.match(renderer, /from '\.\/shortcuts\.mjs'/, 'renderer keydown dispatch must import shortcuts.mjs');
  assert.match(settings, /from '\.\/shortcuts\.mjs'/, 'showShortcuts must import shortcuts.mjs');
  assert.match(main, /assets=new Set\(\[[^\]]*'shortcuts\.mjs'[^\]]*\]\)/, 'main.cjs must allow the exact resource name');
  assert.equal(main.match(/shortcuts\.mjs/g).length, 1, 'main.cjs adds only the exact resource name');
  assert.equal(renderer.includes("event.key === '/'"), false, 'renderer no longer keeps its own ⌘/ branch');
  assert.equal(renderer.includes("event.key === ','"), false, 'renderer no longer keeps its own ⌘, branch');
  assert.equal(settings.includes("'⌘ N'"), false, 'help labels come from the catalog, not a second list');
  assert.ok(lineCount(renderer) < 2000, `renderer.mjs entry must stay under 2000 lines (was ${lineCount(renderer)})`);
  assert.ok(SHORTCUTS.length >= 15);
  assert.equal(new Set(SHORTCUTS.map(entry => entry.id)).size, SHORTCUTS.length, 'ids are unique');
  for (const label of [
    '新建会话', '打开设置', '快捷键列表', '切换右侧边栏', '切换侧边栏', '工作区文件', '新建终端',
    '新建浏览器标签', '关闭标签页', '用本地应用打开', '发送', '换行', '命令菜单', '会话内搜索',
  ]) {
    assert.ok(shortcutRows('darwin').some(row => row.label === label), `missing help row: ${label}`);
  }
});

test('display names follow the operating system instead of always showing macOS glyphs', () => {
  assert.equal(normalizePlatform('darwin'), 'darwin');
  assert.equal(normalizePlatform('win32'), 'win32');
  assert.equal(normalizePlatform('freebsd'), 'linux');
  assert.equal(shortcutDisplay('darwin', 'shortcuts'), '⌘ /');
  assert.equal(shortcutDisplay('win32', 'shortcuts'), 'Ctrl /');
  assert.equal(shortcutDisplay('linux', 'new-session'), 'Ctrl N');
  assert.equal(shortcutDisplay('darwin', 'new-session'), '⌘ N');
  assert.equal(shortcutDisplay('darwin', 'rightbar'), '⌥ ⌘ B');
  assert.equal(shortcutDisplay('win32', 'rightbar'), 'Ctrl Alt B');
  assert.equal(shortcutDisplay('darwin', 'terminal'), '⌃ `');
  assert.equal(shortcutDisplay('win32', 'terminal'), 'Ctrl `');
  assert.equal(shortcutDisplay('darwin', 'newline'), '⇧ Enter');
  assert.equal(shortcutDisplay('win32', 'newline'), 'Shift Enter');
});

test('⌘/ matches on darwin by key name and by physical Slash code', () => {
  const darwin = { platform: 'darwin', context: {} };
  assert.equal(matchShortcut(keyEvent({ key: '/', code: 'Slash', metaKey: true }), darwin)?.id, 'shortcuts');
  assert.equal(matchShortcut(keyEvent({ key: '/', code: 'Slash', metaKey: true }), darwin)?.allowed, true);
  // A non-US layout can report another character in `key`; the physical code still matches.
  assert.equal(matchShortcut(keyEvent({ key: '÷', code: 'Slash', metaKey: true }), darwin)?.id, 'shortcuts');
  assert.equal(matchShortcut(keyEvent({ key: '/', code: 'Slash', ctrlKey: true }), darwin), null,
    'Ctrl+/ is not the macOS shortcut');
  const win = { platform: 'win32', context: {} };
  assert.equal(matchShortcut(keyEvent({ key: '/', code: 'Slash', ctrlKey: true }), win)?.id, 'shortcuts');
  assert.equal(matchShortcut(keyEvent({ key: '/', code: 'Slash', metaKey: true }), win), null);
  assert.equal(matchShortcut(keyEvent({ key: ',', code: 'Comma', ctrlKey: true }), { platform: 'linux', context: {} })?.id, 'settings');
  assert.equal(matchShortcut(keyEvent({ key: 'n', code: 'KeyN', shiftKey: true, metaKey: true }), darwin), null,
    '⇧⌘N must not create a session');
});

test('OS key aliases and non-Latin layouts resolve through the physical code', () => {
  const darwin = { platform: 'darwin', context: {} };
  assert.equal(matchShortcut(keyEvent({ key: 'N', code: 'KeyN', metaKey: true }), darwin)?.id, 'new-session');
  assert.equal(matchShortcut(keyEvent({ key: 'т', code: 'KeyN', metaKey: true }), darwin)?.id, 'new-session');
  assert.equal(matchShortcut(keyEvent({ key: '', code: 'KeyW', ctrlKey: true }), { platform: 'win32', context: {} })?.id, 'close-tab');
  assert.equal(matchShortcut(keyEvent({ key: 'Backquote', code: 'Backquote', ctrlKey: true }), darwin)?.id, 'terminal');
  assert.equal(matchShortcut(keyEvent({ key: '`', code: 'Backquote', ctrlKey: true, metaKey: true }), darwin), null,
    '⌘⌃` is not the terminal shortcut');
});

test('composition, dialogs and menus block shortcuts and expose a readable reason', () => {
  const darwin = { platform: 'darwin' };
  const slash = keyEvent({ key: '/', code: 'Slash', metaKey: true });
  for (const [context, reason, pattern] of [
    [{ composing: true }, 'composing', /输入法/],
    [{ dialogOpen: true }, 'dialog', /弹窗/],
    [{ menuOpen: true }, 'menu', /菜单/],
  ]) {
    const result = matchShortcut(slash, { ...darwin, context });
    assert.equal(result?.allowed, false, JSON.stringify(context));
    assert.equal(result.reason, reason);
    assert.equal(result.reasonText, SHORTCUT_REASONS[reason]);
    assert.match(result.reasonText, pattern);
  }
  // The shortcut dialog itself is a dialog: a second ⌘/ must not re-open it.
  assert.equal(matchShortcut(slash, { ...darwin, context: { dialogOpen: true } }).allowed, false);
  // Focus in the message textarea still opens the help: ⌘/ works while typing.
  const inComposer = matchShortcut(slash, { ...darwin, context: { editable: true, composer: true } });
  assert.equal(inComposer.allowed, true);
  assert.equal(inComposer.id, 'shortcuts');
});

test('session and repository requirements are reported, not silently swallowed', () => {
  const darwin = { platform: 'darwin' };
  const find = keyEvent({ key: 'f', code: 'KeyF', metaKey: true });
  const noSession = matchShortcut(find, { ...darwin, context: { hasSession: false } });
  assert.equal(noSession?.allowed, false);
  assert.equal(noSession.reason, 'session');
  assert.match(noSession.reasonText, /会话/);
  assert.equal(matchShortcut(find, { ...darwin, context: { hasSession: true } }).allowed, true);

  const files = keyEvent({ key: 'p', code: 'KeyP', metaKey: true });
  assert.equal(matchShortcut(files, { ...darwin, context: {} }).reason, 'session');

  const openInApp = keyEvent({ key: 'o', code: 'KeyO', metaKey: true, altKey: true });
  assert.equal(matchShortcut(openInApp, { ...darwin, context: {} }).reason, 'repository');
  assert.equal(matchShortcut(openInApp, { ...darwin, context: { hasRepository: true } }).allowed, true);

  // Help rows carry the same availability text in both title and accessible name.
  for (const row of shortcutRows('darwin')) {
    assert.ok(row.title.includes(row.label) && row.title.includes(row.keys), row.id);
    assert.ok(row.ariaLabel.includes(row.keys), row.id);
  }
  const findRow = shortcutRows('darwin').find(row => row.id === 'find');
  assert.match(findRow.title, /需要打开会话/);
  assert.match(findRow.ariaLabel, /需要打开会话/);
  const openRow = shortcutRows('darwin').find(row => row.id === 'open-in-app');
  assert.match(openRow.title, /项目目录/);
  assert.match(openRow.ariaLabel, /项目目录/);
});

test('composer keys stay with the focused input and Enter never approves unfocused', () => {
  const darwin = { platform: 'darwin' };
  const enter = keyEvent({ key: 'Enter', code: 'Enter' });
  const unfocused = matchShortcut(enter, { ...darwin, context: { hasSession: true, approvals: true } });
  assert.equal(unfocused?.allowed, false, 'Enter outside the composer must not run any global action');
  assert.equal(unfocused.id, 'send');
  assert.equal(unfocused.reason, 'focus');
  assert.match(unfocused.reasonText, /输入框/);
  assert.equal(matchShortcut(enter, { ...darwin, context: { editable: true, composer: false, approvals: true } }).allowed, false);
  assert.equal(matchShortcut(enter, { ...darwin, context: { editable: true, composer: true } }).allowed, true,
    'inside the focused message box Enter is the composer send key');
  for (const entry of SHORTCUTS) {
    assert.equal(/approv|approval|accept|decide/i.test(entry.id), false, `no shortcut may approve: ${entry.id}`);
    if (entry.scope !== 'composer') assert.equal(entry.key, undefined, 'global dispatch matches only combos');
  }
  assert.equal(matchShortcut(keyEvent({ key: 'n', code: 'KeyN' }), { ...darwin, context: {} }), null);
  assert.equal(matchShortcut(keyEvent({ key: '/', code: 'Slash' }), { ...darwin, context: {} })?.allowed, false);
});

test('double Escape keeps the existing stop window', () => {
  assert.equal(ESCAPE_STOP_WINDOW_MS, 450);
  assert.equal(isStopEscape(1000, 0), false);
  assert.equal(isStopEscape(1000, 800), true);
  assert.equal(isStopEscape(1000, 1000 - ESCAPE_STOP_WINDOW_MS), false);
  assert.equal(isStopEscape(2000, 800), false);
  const renderer = read('src/renderer.mjs');
  assert.match(renderer, /isStopEscape\(now, lastEscapeAt\)/);
  assert.match(renderer, /\$\('stop'\)\.click\(\)/);
  assert.equal(/Enter[\s\S]{0,40}approval_decision/.test(renderer), false, 'Enter must not approve approvals');
});

test('every edited Desktop module parses before any acceptance runs', () => {
  for (const rel of [
    'src/shortcuts.mjs', 'src/renderer.mjs', 'src/renderer-settings.mjs', 'src/renderer-memory.mjs',
    'src/renderer-header.mjs', 'src/renderer-sidebar.mjs', 'src/main.cjs', 'scripts/user-shell-acceptance.mjs',
  ]) {
    execFileSync(process.execPath, ['--check', path.join(desktop, rel)], { stdio: 'pipe' });
  }
});

test('Desktop terminology replaces client labels and separates the three searches', () => {
  const memory = read('src/renderer-memory.mjs');
  const settings = read('src/renderer-settings.mjs');
  const skills = read('src/renderer-skills.mjs');
  const sidebar = read('src/renderer-sidebar.mjs');
  const html = read('src/index.html');
  const userShell = read('scripts/user-shell-acceptance.mjs');

  assert.equal(memory.includes('rollout:'), false, 'no raw rollout: client label');
  assert.equal(memory.includes('rollout = "off"'), false, 'no raw rollout config label');
  assert.match(memory, /发布策略：/);
  assert.equal(memory.includes('Ran (user)'), false, 'no raw Ran (user) client label');
  assert.match(memory, /已运行（用户）/);
  assert.match(userShell, /已运行（用户）/);
  assert.equal(userShell.includes('Ran (user)'), false);

  // IA-002: discoverable in Settings, partitioned, collapsible details, copyable paths.
  assert.match(settings, /openMemoryDialog/);
  for (const text of ['概览', '作用域', '正文', '记忆操作', '配置与统计详情', '统计详情']) {
    assert.ok(memory.includes(text), `memory dialog partition missing: ${text}`);
  }
  assert.match(memory, /el\('details'/);
  assert.match(memory, /copyText\(deps\.api/);

  // Three searches and the collaboration-mode/view collision are distinguishable.
  assert.match(settings, /\['search', '网页搜索'/);
  assert.match(skills, /el\('h2', undefined, '网页搜索'\)/);
  assert.match(sidebar, /筛选侧栏/);
  assert.match(html, /筛选侧栏会话/);
  assert.match(html, /会话内搜索消息/);
  assert.equal(html.includes('data-view="chat" aria-selected="true">对话<'), false, 'view tab must not reuse 对话');
  assert.match(html, /data-view="chat"[^>]*>消息</);
  const rows = shortcutRows('darwin');
  assert.equal(rows.find(row => row.id === 'find').label, '会话内搜索');
});

test('sidebar and workspace controls advertise their own shortcut and action', () => {
  const markup = read('src/index.html');
  for (const [id, shortcut] of [['leading-toggle', 'sidebar'], ['sidebar-toggle', 'sidebar'],
    ['floating-right-toggle', 'rightbar'], ['header-right-toggle', 'rightbar']]) {
    const control = markup.split('id="' + id + '"')[1].split('>')[0];
    assert.equal(/data-tooltip="([^"]+)"/.exec(control)[1], /aria-label="([^"]+)"/.exec(control)[1]);
    assert.equal(/data-keys="([^"]+)"/.exec(control)[1], shortcutDisplay('darwin', shortcut));
  }
});
