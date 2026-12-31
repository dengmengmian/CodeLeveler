// Short behavioral regression for the /btw entry, naming, and command grouping (real source slices, no parser).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
const src = name => readFileSync(new URL(`../src/${name}`, import.meta.url), 'utf8');
const noop = () => {};
const pick = (source, from, to) => { const start = source.indexOf(from), end = source.indexOf(to, start + from.length); assert.ok(start >= 0 && end > start, `missing slice ${from}`); return source.slice(start, end); };
const clean = source => source.replace(/^export /gm, '');
const makeNode = (tag = 'div') => ({
  tag, className: '', textContent: '', hidden: false, disabled: false, tabIndex: 0, value: '', style: {}, dataset: {}, attrs: {}, children: [], listeners: {},
  classList: { add: noop, remove: noop, toggle: noop, contains: () => false }, remove: noop, focus: noop, setSelectionRange: noop, scrollIntoView: noop, contains: () => false, closest: () => null,
  append(...items) { this.children.push(...items); }, setAttribute(key, value) { this.attrs[key] = value; }, removeAttribute(key) { delete this.attrs[key]; }, addEventListener(type, fn) { (this.listeners[type] ??= []).push(fn); },
});
const created = [];
const document = {
  body: makeNode('body'), listeners: {}, querySelector: () => null, createElement: tag => { const node = makeNode(tag); created.push(node); return node; },
  addEventListener(type, fn) { (this.listeners[type] ??= []).push(fn); },
};
const windowStub = { addEventListener: noop, dispatchEvent: noop };
const el = (tag, className, text) => { const node = document.createElement(tag); if (className) node.className = className; if (text !== undefined) node.textContent = text; return node; };
const pSrc = src('presentation.mjs');
const p = (from, to, stripExport = true) => stripExport ? clean(pick(pSrc, from, to)) : pick(pSrc, from, to);
const presentation = new Function([
  p('const HOME_SLASH_IDS', '// The home menu'),
  p('const COMMAND_GROUP_ORDER', '/** The leading slash token', false),
  p('export function orderCommandGroups', '/** Only the exact'),
  p('export function btwEntryInput', '/** @param {{composing'),
  p('export function sideQuestionParentText', '/** Build the main-session command'),
  'return { orderCommandGroups, slashMenuCandidates, btwEntryInput, sideQuestionParentText };',
].join('\n'))();
const cSrc = src('renderer-composer.mjs');
const composerBody = 'let composingCommand = false;\n' + [
  pick(cSrc, 'function commandCatalog()', 'let commandPaletteEvents'),
  pick(cSrc, 'function completeCommandToken', 'function openSideChatEntry'), pick(cSrc, 'function openSideChatEntry', 'function desktopCommandCandidates'),
  pick(cSrc, 'function commandToken', 'function openCommandMenu'), pick(cSrc, 'function openCommandMenu', 'function openSlashMenu'),
  pick(cSrc, 'function openSlashMenu', 'function refreshCommandMenu'),
].join('\n');
const btwCandidate = () => [{ id: 'btw', group: 'agent', label: '侧边聊天', icon: 'chat', kind: 'command', enabled: true, takesArgument: true, aliases: [] }];
function composer(options = {}) {
  document.listeners = {}; created.length = 0;
  const input = makeNode('textarea'), calls = { openSideChat: 0, clearDraft: 0, execute: 0 };
  const deps = {
    current: { session: { id: 's1', repository: '/tmp/ws' } }, sideMode: false, uncertain: null, loading: false, hasWorkspace: () => true,
    reviewEntry: () => ({ enabled: false, reason: '' }), uploadPending: () => false, sessionFileRoot: () => '/tmp/ws',
    botNav: { owner: () => null, active: () => null }, botText: text => text, $: id => id === 'message' ? input : null,
    openSideChat: () => { calls.openSideChat += 1; }, clearDraft: () => { calls.clearDraft += 1; }, resizeComposer: noop,
    composerError: noop, controls: noop, syncComposerDraft: noop, requestSkills: noop, requestHomeSkills: noop, ...options,
  };
  const api = new Function('deps', 'document', 'window', 'el', 'iconNode', 'closeMenu', 'btwEntryInput', 'orderCommandGroups', 'slashCandidates', 'closeComposerPopovers', 'positionCommandMenu', 'commandMenuSignature', 'executeCommand', 'thinkingUnavailableReason', 'composerSkillRows', 'skillCommandEntries', 'lastToolWithOutput',
    `${composerBody}\nreturn { openCommandMenu, openSlashMenu, commandCatalog };`)(
    deps, document, windowStub, el, () => makeNode('svg'), noop, presentation.btwEntryInput, presentation.orderCommandGroups, btwCandidate,
    noop, noop, candidates => JSON.stringify(candidates.map(command => [command.id, command.enabled, command.reason])),
    () => { calls.execute += 1; }, () => null, () => [], () => options.skills ?? [], () => null);
  return { input, calls, api };
}
test('Tab on the btw completion opens the side chat like Enter and syncs the hint', () => {
  const c = composer();
  c.api.openCommandMenu([
    { id: 'model', group: 'agent', label: '模型', icon: 'layers', kind: 'command', enabled: true, aliases: [] },
    { id: 'btw', group: 'agent', label: '侧边聊天', icon: 'chat', kind: 'command', enabled: true, takesArgument: true, aliases: [] },
  ], { query: '/btw' });
  for (const fn of document.listeners.keydown ?? []) fn({ key: 'Tab', target: c.input, shiftKey: false, altKey: false, ctrlKey: false, metaKey: false, isComposing: false, keyCode: 0, preventDefault: noop, stopPropagation: noop });
  assert.equal(c.calls.openSideChat, 1, 'Tab opens the side chat');
  assert.equal(c.input.value, '', 'the consumed token is cleared');
  assert.equal(c.calls.execute, 0);
  const shortcuts = created.find(node => node.children?.[0]?.textContent === '↑↓ 选择');
  assert.match(shortcuts.children[1].textContent, /Tab.*Enter.*打开/, 'the hint matches the Tab behavior');
});
test('exact /btw opens the side chat; pasted question, side mode and home stay safe; draft is preserved', () => {
  let c = composer(); c.input.value = '/btw'; c.api.openSlashMenu();
  assert.equal(c.calls.openSideChat, 1); assert.equal(c.input.value, ''); assert.equal(c.calls.clearDraft, 1);
  c = composer(); c.input.value = '/btw 问题'; c.api.openSlashMenu();
  assert.equal(c.calls.openSideChat, 0); assert.equal(c.input.value, '/btw 问题'); assert.equal(c.calls.clearDraft, 0);
  c = composer({ sideMode: true }); c.input.value = '/btw'; c.api.openSlashMenu();
  assert.equal(c.calls.openSideChat, 0, 'side mode never opens another side chat');
  c = composer({ current: null }); c.input.value = '/btw'; c.api.openSlashMenu();
  assert.equal(c.calls.openSideChat, 0, 'home without a session does not open a side chat');
});
test('restored naming, start card, command grouping, terminal card and focus behavior', () => {
  assert.equal(presentation.sideQuestionParentText({ title: '排查' }, '内容'), '来自侧边聊天 · 排查\n\n内容');
  assert.equal(presentation.sideQuestionParentText({ title: '' }, '内容'), '来自侧边聊天 · 侧边聊天\n\n内容');
  const rightbar = src('renderer-rightbar.mjs');
  assert.match(rightbar, /'side-question': '侧边聊天'/);
  assert.match(rightbar, /const nextTitle = typeof title === 'string' && title \? title : '侧边聊天';/);
  assert.match(rightbar, /heading: '侧边聊天历史'/);
  assert.match(rightbar, /label: '新建侧边聊天'/);
  assert.match(rightbar, /title: entry\.title \|\| '侧边聊天'/);
  assert.doesNotMatch(rightbar, /sideQuestionTitle/);
  assert.match(rightbar, /'侧边聊天', '输入 \/btw 快速打开'/);
  assert.match(rightbar, /'新建终端'[\s\S]*?terminalUnavailable/);
  assert.match(pSrc, /export function sideQuestionRecord\([\s\S]*?title = '侧边聊天'/);
  assert.match(pSrc, /export function sideQuestionParentText[\s\S]*?来自侧边聊天 · \$\{title\}/);
  assert.doesNotMatch(src('renderer.mjs'), /window\.addEventListener\('focus'/);
  const catalog = composer({ skills: [{ id: 'demo', kind: 'skill', group: 'skills', label: '演示', enabled: true, aliases: [] }] }).api.commandCatalog();
  assert.equal(catalog.find(command => command.id === 'btw').label, '侧边聊天');
  assert.ok(catalog.findIndex(command => command.id === 'btw') < catalog.findIndex(command => command.id === 'demo'));
  const ordered = presentation.orderCommandGroups([
    { id: 'model', group: 'agent', enabled: true }, { id: 'skills', group: 'agent', enabled: true },
    { id: 'btw', group: 'agent', enabled: true }, { id: 'diff', group: 'view', enabled: true },
  ]);
  assert.deepEqual(ordered.map(command => command.id), ['model', 'skills', 'btw', 'diff']);
  const menu = presentation.slashMenuCandidates('/', [{ id: 'btw', group: 'agent', label: '侧边聊天', enabled: true, aliases: [] }], { hasSession: true });
  assert.ok(menu.some(command => command.id === 'btw'));
  const disabled = presentation.slashMenuCandidates('/', [{ id: 'btw', group: 'agent', label: '侧边聊天', enabled: false, reason: '请先选择或新建会话', aliases: [] }], { hasSession: false });
  assert.equal(disabled[0]?.reason, '请先选择或新建会话'); });
