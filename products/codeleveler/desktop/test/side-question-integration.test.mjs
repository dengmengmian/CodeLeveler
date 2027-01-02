// Desktop renderer integration contract for side chat.
//
// side-chat.mjs owns the conversation DOM and IPC session lifecycle. This
// suite locks the renderer seam: owner mapping, persistent sideId, reopen
// dedupe, entry points, parent forwarding semantics and styling hooks.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { entrySource, functionSource, moduleDepsFor, moduleSource, rendererSource as renderer } from './renderer-source.mjs';

const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');

test('renderer mounts createSideChats with the current main session context in parent mode only', () => {
  assert.match(renderer, /import\s*\{[^}]*createSideChats[^}]*\}\s*from\s*'\.\/side-chat\.mjs'/);
  assert.match(renderer, /sideMode\s*\?\s*null\s*:\s*createSideChats\(\{[\s\S]*api,[\s\S]*parent:\s*\(\)\s*=>/);
  assert.match(renderer, /parentId:[^\n]*session\?\.id/);
  assert.match(renderer, /sourceId:[^\n]*currentSource/);
  assert.match(renderer, /botId:/);
  assert.match(renderer, /messages:[^\n]*(current\?\.messages|current\.messages)/);
  assert.match(renderer, /status:[^\n]*current\?\.status/);
  assert.match(renderer, /model:[^\n]*sessionModelState/);
  assert.match(renderer, /persist:[^\n]*sideQuestionPersist/);
  assert.match(renderer, /sendToParent:/);
  assert.match(renderer, /report:/);
});

test('side mode selects the parent-bound adapter and declares the child shell', () => {
  assert.match(renderer, /const sideMode = window\.parent !== window && location\.search === '\?side-chat=1';/);
  assert.match(renderer, /const api = sideMode \? window\.parent\.bindSideChat\(window\) : window\.desktop;/);
  assert.match(entrySource, /if \(sideMode\) document\.documentElement\.dataset\.sideChat = 'true';/);
  assert.match(renderer, /import \{[\s\S]*displaySideMessage[\s\S]*\} from '\.\/side-chat\.mjs'/);
});

test('side mode bootstraps the child session through the adapter and reuses openTask', () => {
  assert.match(renderer, /await api\.sideBootstrap\(\)/);
  assert.match(renderer, /openTask\(\{ id: session\.id, source_id, primary_workspace: session\.repository \}, \{ restoring: true \}\)/);
  assert.match(renderer, /if \(sideMode\)[\s\S]{0,120}startSideChat/);
  assert.match(renderer, /if \(sideMode\)[\s\S]*?else \{[\s\S]{0,200}loadRightbar\('new-session'\)/);
});

test('side mode never creates recursive side questions or restores the right dock', () => {
  assert.match(functionSource('openSideQuestionTab') ?? '', /if \(deps\.sideMode\) return null;/);
  assert.match(functionSource('loadRightbar') ?? '', /if \(deps\.sideMode\) return;/);
  assert.match(functionSource('renderRightbar') ?? '', /if \(deps\.sideMode\) return;/);
  assert.match(entrySource, /if \(!sideMode\) botNav\.init\(\);/);
  assert.match(entrySource, /if \(!sideMode\) api\.onBrowserState/);
});

test('side mode exposes child parent-preview, latest context and quote removal entries', () => {
  assert.match(renderer, /发送到主会话/);
  assert.match(renderer, /附加最新主进展/);
  assert.match(renderer, /移除引用上下文/);
  assert.match(renderer, /api\.includeLatest\(\)/);
  assert.match(renderer, /api\.removeSideContext\(\)/);
  assert.match(renderer, /api\.sideContext\(\)/);
  assert.match(renderer, /api\.forwardToParent\(/);
});

test('side mode assistant action bar and preview modal follow the locked hooks', () => {
  const decorate = functionSource('decorateMessageActions') ?? '';
  const preview = functionSource('openSideParentPreview') ?? '';
  assert.ok(decorate && preview, 'decorateMessageActions and openSideParentPreview are present');
  assert.match(renderer, /side-chat-to-parent/);
  assert.match(decorate, /deps\.sideMode[\s\S]*?side-chat-to-parent/);
  assert.match(preview, /side-chat-parent-preview-input/);
  assert.match(preview, /side-chat-parent-preview-confirm/);
  assert.match(preview, /el\('dialog', 'modal side-chat-parent-preview'\)/);
  assert.match(preview, /el\('textarea', 'side-chat-parent-preview-input'\)/);
});

test('side mode draft storage is scoped to bootstrapped source_id and session id and never touches the main draft key', () => {
  assert.match(entrySource, /const DRAFTS_KEY = 'codeleveler\.drafts\.v1';/);
  assert.match(entrySource, /let draftsKey = sideMode \? null : DRAFTS_KEY;/);
  assert.match(entrySource, /function sideDraftsKey\(sourceId, sessionId\) \{\s*return `codeleveler\.drafts\.side\.v1:\$\{encodeURIComponent\(sourceId\)\}:\$\{encodeURIComponent\(sessionId\)\}`;\s*\}/);
  const load = functionSource('loadDrafts') ?? '';
  assert.ok(load, 'loadDrafts is present');
  assert.match(load, /if \(!draftsKey\) return;/);
  assert.match(load, /localStorage\.getItem\(draftsKey\)/);
  assert.match(load, /localStorage\.removeItem\(draftsKey\)/);
  assert.doesNotMatch(load, /DRAFTS_KEY/);
  const save = functionSource('saveDrafts') ?? '';
  assert.ok(save, 'saveDrafts is present');
  assert.match(save, /if \(!draftsKey\) return;/);
  assert.match(save, /localStorage\.setItem\(draftsKey,/);
  const start = functionSource('startSideChat') ?? '';
  assert.ok(start, 'startSideChat is present');
  const bootAt = start.indexOf('await api.sideBootstrap()');
  const keyAt = start.indexOf('sideDraftsKey(source_id, session.id)');
  const loadAt = start.indexOf('loadDrafts()');
  const migrateAt = start.indexOf('migrateLegacyDrafts()');
  const openAt = start.indexOf('openTask(');
  assert.ok(bootAt >= 0 && keyAt > bootAt && loadAt > keyAt && migrateAt > loadAt && openAt > migrateAt,
    'side drafts load and scan only after bootstrap, before openTask');
});

test('side mode user messages render displaySideMessage output without mutating stored text', () => {
  const fn = functionSource('userMessageNode') ?? '';
  assert.ok(fn, 'userMessageNode is present');
  assert.ok(moduleDepsFor('createConversationModule')?.includes('sideMode')
    && moduleDepsFor('createConversationModule').includes('botLocale'),
    'entry must inject side mode and bot locale into the conversation module');
  assert.match(fn, /const displayText = deps\.sideMode \? displaySideMessage\(message\.text\) : message\.text;/);
  assert.match(fn, /const display = inBot \? botMessageText\(message\.text, deps\.botLocale\(\)\) : displayText;/);
  assert.match(fn, /renderMarkdown\(bubble, display,/);
});

test('side mode openTask never runs the main navigation dismissPage', () => {
  const dismiss = functionSource('dismissPage') ?? '';
  assert.ok(dismiss, 'dismissPage is present');
  assert.match(dismiss, /if \(deps\.sideMode\) return;/);
  const open = functionSource('openTask') ?? '';
  assert.ok(open, 'openTask is present');
  assert.match(open, /if \(!deps\.sideMode\) dismissPage\(\);/);
});

test('side mode user messages display quoted material without mutating stored text', () => {
  const userMessage = functionSource('userMessageNode') ?? '';
  assert.match(userMessage, /deps\.sideMode[\s\S]*?displaySideMessage\(/);
  assert.match(userMessage, /displaySideMessage\(message\.text\)/);
});

test('child index CSP only allows the fixed same-app iframe resource', () => {
  const html = readFileSync(new URL('../src/index.html', import.meta.url), 'utf8');
  assert.match(html, /frame-src leveler-desktop:\/\/desktop\/index\.html/);
  assert.doesNotMatch(html, /frame-src 'none'/);
  assert.doesNotMatch(html, /frame-src[^;]*https?:\/\//);
});

test('side question parent snapshot carries current session workspace, mode, models and validated bot identity only', () => {
  const fn = functionSource('sideQuestionParent') ?? '';
  assert.ok(fn, 'sideQuestionParent is present');
  assert.ok(moduleDepsFor('createRightbarModule')?.includes('current')
    && moduleDepsFor('createRightbarModule').includes('currentSource')
    && moduleDepsFor('createRightbarModule').includes('botNav'),
    'entry must inject current session context into the rightbar module');
  assert.match(fn, /workspace:\s*deps\.current\?\.session\.repository\s*\?\?\s*null/);
  assert.match(fn, /mode:\s*deps\.current\?\.session\.mode/);
  assert.match(fn, /models:\s*deps\.current\?\.session\.available_models\s*\?\?\s*\[\]/);
  assert.match(fn, /managed:\s*!!deps\.current\?\.session\.execution_workspace/);
  assert.match(fn, /identity/);
  assert.match(fn, /sessionOwner\(/);
  assert.doesNotMatch(fn, /botNav\.owner\(/);
});

test('main composer pickers scope .composer-tools lookup to #composer-card', () => {
  const mode = functionSource('placeModePicker') ?? '';
  const workspace = functionSource('placeWorkspacePicker') ?? '';
  assert.ok(mode && workspace);
  for (const fn of [mode, workspace]) {
    assert.match(fn, /querySelector\(['"]#composer-card \.composer-tools['"]\)/);
    assert.doesNotMatch(fn, /querySelector\(['"]\.composer-tools['"]\)/);
  }
});

test('side question view delegates to side chat stable DOM and releases on close or owner switch', () => {
  assert.match(functionSource('sideQuestionView') ?? '', /sideChats\.view\(/);
  assert.match(functionSource('sideQuestionView') ?? '', /sideQuestionChatTab/);
  assert.match(functionSource('releaseSideQuestionTab') ?? '', /sideChats\.close\(/);
  assert.match(functionSource('closeTab') ?? '', /releaseSideQuestionTab\(/);
  assert.match(functionSource('removeFloat') ?? '', /releaseSideQuestionTab\(/);
  assert.match(functionSource('loadRightbar') ?? '', /releaseSideQuestionTab\(/);
  assert.match(entrySource, /pagehide[\s\S]*sideChats\?\.dispose\(\)/);
});

test('the right workspace offers side chat independently of the session header', () => {
  assert.ok(!moduleDepsFor('createHeaderModule').includes('openSideQuestionTab'));
  assert.match(functionSource('startView') ?? '', /'侧边聊天'.*openSideChat/);
  assert.match(functionSource('openSideQuestionMenu') ?? '', /label: '新建侧边聊天'/);
});

test('side question entry covers assistant messages too', () => {
  assert.match(functionSource('assistantTextNode') ?? '', /decorateMessageActions\(/);
  assert.match(functionSource('decorateMessageActions') ?? '', /message-side-question/);
  assert.match(functionSource('decorateMessageActions') ?? '', /在侧边聊天中讨论/);
  assert.ok(moduleDepsFor('createMemoryModule')?.includes('openSideQuestionTab'),
    'entry must inject the side question opener into the message action dispatcher');
  assert.match(functionSource('runMessageAction') ?? '', /kind === 'discuss'[\s\S]*?deps\.openSideQuestionTab\(message\)/);
});

test('right-dock add menu lists side chat history, reopens and dedupes', () => {
  assert.match(renderer, /await sideChats\.list\(\)/);
  assert.match(renderer, /侧边聊天历史/);
  assert.match(renderer, /sideQuestionHistoryEntry\(/);
  assert.match(renderer, /sideQuestionFindTab\(/);
  assert.match(renderer, /sideQuestionOpenHistory\(/);
});

test('forwarding to parent checks owner, scans secrets, steers or submits and traces source', () => {
  assert.match(renderer, /const sendToParent\s*=\s*async\s*\(tab,\s*text\)/);
  assert.match(renderer, /sideQuestionMatches\(tab,\s*sideQuestionOwnerNow\(\)\)/);
  assert.match(renderer, /api\.scanSecrets\(/);
  assert.match(renderer, /findings/);
  assert.match(renderer, /steer_current_turn/);
  assert.match(renderer, /submit_message/);
  assert.match(renderer, /sideQuestionParentAction\(/);
});

test('presentation pure helpers map owners, history, trace and persistable sideId', async () => {
  const {
    sideQuestionChatTab,
    sideQuestionHistoryEntry,
    sideQuestionFindTab,
    sideQuestionParentText,
    sideQuestionParentAction,
    sideQuestionPersistableTab,
  } = await import('../src/presentation.mjs');

  const owner = { sessionId: 's1', source: 'local' };
  const tab = {
    id: 'tab2', kind: 'side-question', title: '侧边聊天',
    ownerSessionId: 's1', ownerSource: 'local', sideId: 'side-1',
    draft: '草稿', body: '正文', quote: { id: 'm1', text: '引用' },
  };
  assert.deepEqual(sideQuestionChatTab(tab, '引用正文'), {
    id: 'tab2', parentId: 's1', sourceId: 'local', sideId: 'side-1', title: '侧边聊天', quote: '引用正文',
  });
  assert.deepEqual(sideQuestionChatTab(tab, ''), {
    id: 'tab2', parentId: 's1', sourceId: 'local', sideId: 'side-1', title: '侧边聊天',
  });
  assert.equal(sideQuestionChatTab({ ...tab, title: '' }, '').title, '侧边聊天');

  // Legacy user titles remain valid alongside the new default.
  const item = { sideId: 'side-1', title: '历史旁问', sessionId: 'side-session', sourceId: 'local' };
  assert.deepEqual(sideQuestionHistoryEntry(item, owner), item);
  assert.equal(sideQuestionHistoryEntry({ ...item, title: '' }, owner).title, '侧边聊天');
  assert.equal(sideQuestionHistoryEntry(item, { sessionId: 's1', source: 'cloud' }), null);
  assert.equal(sideQuestionHistoryEntry({ ...item, sideId: '' }, owner), null);

  assert.equal(sideQuestionFindTab([tab], item, owner), tab);
  assert.equal(sideQuestionFindTab([{ ...tab, ownerSessionId: 's2' }], item, owner), null);
  assert.equal(sideQuestionFindTab([{ ...tab, sideId: 'other' }], item, owner), null);
  assert.equal(sideQuestionFindTab([{ ...tab, kind: 'start' }], item, owner), null);

  assert.equal(sideQuestionParentText({ title: '排查登录' }, '这是结论'), '来自侧边聊天 · 排查登录\n\n这是结论');
  assert.equal(sideQuestionParentText({ title: '' }, '这是结论'), '来自侧边聊天 · 侧边聊天\n\n这是结论');

  const chatTab = sideQuestionChatTab(tab);
  assert.deepEqual(sideQuestionParentAction(chatTab, owner, '结论', true), {
    type: 'steer_current_turn', session_id: 's1', content: '来自侧边聊天 · 侧边聊天\n\n结论',
  });
  assert.deepEqual(sideQuestionParentAction(chatTab, owner, '结论', false), {
    type: 'submit_message', session_id: 's1', content: '来自侧边聊天 · 侧边聊天\n\n结论',
  });
  assert.equal(sideQuestionParentAction(chatTab, { sessionId: 's2', source: 'local' }, '结论', false), null);
  assert.equal(sideQuestionParentAction({ ...chatTab, sourceId: 'cloud' }, owner, '结论', false), null);

  assert.deepEqual(sideQuestionPersistableTab(tab), {
    id: 'tab2', kind: 'side-question', title: '侧边聊天',
    ownerSessionId: 's1', ownerSource: 'local', sideId: 'side-1',
  });
  assert.equal(JSON.stringify(sideQuestionPersistableTab(tab)).includes('正文'), false);
});

test('right-dock add control stays visible while the start guide tab exists', () => {
  const rightbar = moduleSource('renderer-rightbar.mjs') ?? '';
  assert.doesNotMatch(renderer, /if \(!hasGuide\)/);
  assert.match(rightbar, /strip\.append\(items\);[\s\S]*?wireTabs\(strip\);[\s\S]*?const add = el\('button', 'add-tab'\);[\s\S]*?const addMenu = el\('button', 'add-tab-menu'\);[\s\S]*?strip\.append\(add, addMenu\);/);
});

test('right-dock add menu opens workspace without a start tab, guards owner switch and supports headings', () => {
  const ui = readFileSync(new URL('../src/ui.mjs', import.meta.url), 'utf8');
  assert.match(ui, /if \(item\.heading\)/);
  assert.match(functionSource('sideQuestionSameOwner') ?? '', /function sideQuestionSameOwner\(left, right\)/);
  const menu = functionSource('openSideQuestionMenu') ?? '';
  assert.ok(menu, 'openSideQuestionMenu is present');
  assert.match(menu, /if \(!existing\) \{ openBlankTab\(target\); return; \}/);
  assert.match(menu, /host\.activeId = existing\.id;/);
  assert.doesNotMatch(menu, /label: '新建标签页'/);
  assert.match(menu, /const history = await sideChats\.list\(\);[\s\S]*?if \(!sideQuestionSameOwner\(owner, sideQuestionOwnerNow\(\)\)\) return;/);
  assert.match(menu, /onSelect: \(\) => \{\s*if \(!sideQuestionSameOwner\(owner, sideQuestionOwnerNow\(\)\)\) return;\s*sideQuestionOpenHistory\(entry, pane\);/);
});

test('side question view drops unreachable fallback and quote cleanup survives rerender', () => {
  assert.doesNotMatch(renderer, /cancelSideQuestionQuote/);
  assert.doesNotMatch(renderer, /if \(sideChats\) \{/);
  assert.match(functionSource('sideQuestionView') ?? '', /return sideChats\.view\(sideQuestionChatTabFor\(tab\)\);/);
  assert.match(functionSource('sideQuestionPersist') ?? '', /sideQuestionQuotes\.delete\(/);
  assert.match(functionSource('sideQuestionPersist') ?? '', /renderRightbar\(\)/);
});

test('reopened side chat history keeps sideId and source and focuses the deduped tab', () => {
  const reopen = functionSource('sideQuestionOpenHistory') ?? '';
  assert.match(reopen, /ownerSource: entry\.sourceId \|\| owner\.source/);
  assert.match(reopen, /sideId: entry\.sideId/);
  assert.match(reopen, /node\?\.focus\?\.\(\);/);
});

test('side question entry covers user messages as well as assistant messages', () => {
  assert.match(functionSource('userMessageNode') ?? '', /decorateMessageActions\(/);
  assert.match(functionSource('assistantTextNode') ?? '', /decorateMessageActions\(/);
  assert.match(functionSource('decorateMessageActions') ?? '', /message-side-question[\s\S]*?在侧边聊天中讨论/);
  assert.ok(moduleDepsFor('createMemoryModule')?.includes('openSideQuestionTab'),
    'entry must inject the side question opener into the message action dispatcher');
  assert.match(functionSource('runMessageAction') ?? '', /kind === 'discuss'[\s\S]*?deps\.openSideQuestionTab\(message\)/);
});

test('side chat view styles keep only the placeholder and fixed iframe host', () => {
  assert.match(css, /\.side-chat-panel/);
  assert.match(css, /\.side-chat-frame/);
  assert.match(css, /\.side-chat-frame\s*\{[^}]*position:\s*fixed/);
  assert.match(css, /\.side-chat-frame\s*\{[^}]*border:\s*0/);
  assert.doesNotMatch(css, /\.side-chat-messages/);
  assert.doesNotMatch(css, /\.side-chat-input/);
  assert.doesNotMatch(css, /\.side-chat-composer/);
  assert.doesNotMatch(css, /\.side-chat-send/);
  assert.match(css, /:root\[data-side-chat="true"\]/);
  assert.match(css, /var\(--font-text\)/);
});

test('a newly inserted frame cannot accept text before the renderer binds its draft owner', () => {
  const shell = readFileSync(new URL('../src/index.html', import.meta.url), 'utf8');
  const input = shell.match(/<textarea id="message"[^>]+>/)?.[0];
  assert.match(input, /\sdisabled\b/);
  assert.match(functionSource('controls'), /\$\('message'\)\.disabled = sideGated/);
});
