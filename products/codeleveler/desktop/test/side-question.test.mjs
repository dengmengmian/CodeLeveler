// Desktop side-question entry and shell contract.
//
// This locks the minimal entry behavior before any real side session is bound:
// the right-dock "+" adds a blank tab directly and the chevron menu opens an
// independent closable side-question tab, the main chat message menu quotes a
// message into it, the shell is bound to the main session id + source, and
// transient draft/body text never enters the layout.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { rendererSource as renderer } from './renderer-source.mjs';

const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');

test('right-dock + adds a blank tab and the chevron menu opens a side-question shell tab', () => {
  assert.match(renderer, /'side-question'/, 'side question is a first-class right-dock tab kind');
  assert.match(renderer, /TAB_TITLES[\s\S]*['"]?side-question['"]?:\s*'侧边聊天'/, 'the tab title is 侧边聊天');
  assert.match(renderer, /TAB_ICON[\s\S]*'side-question'/, 'the tab has an icon');
  assert.match(renderer, /const add = el\('button', 'add-tab'\)[\s\S]*?add\.addEventListener\('click', \(\) => \{ openBlankTab\(pane\); \}\);/,
    '+ adds a blank tab directly');
  assert.match(renderer, /const addMenu = el\('button', 'add-tab-menu'\)[\s\S]*?openSideQuestionMenu\(addMenu, pane\)/,
    'the chevron opens the side-chat menu');
  assert.match(renderer, /function openSideQuestionMenu[\s\S]*?label: '新建侧边聊天'/,
    'the menu offers 新建侧边聊天');
  assert.match(renderer, /openSideQuestionTab/, 'entry creates an independent tab');
  assert.match(renderer, /sideQuestionView/, 'the shell renders its own view');
  assert.doesNotMatch(renderer, /cancelSideQuestionQuote/, 'the old standalone quote-cancel shell is gone');
  assert.match(css, /\.side-question/, 'the shell has dedicated styling');
});

test('main chat message menu can open a quoted side question', () => {
  assert.match(renderer, /在侧边聊天中讨论/);
  assert.match(renderer, /openSideQuestionTab\(message\)/);
});

test('side-question binding and persistence stay isolated from the main session', async () => {
  const {
    sideQuestionOwner,
    sideQuestionMatches,
    sideQuestionQuote,
    sideQuestionPersistableTab,
  } = await import('../src/presentation.mjs');

  const owner = sideQuestionOwner('s1', 'local');
  assert.deepEqual(owner, { sessionId: 's1', source: 'local' });
  assert.equal(sideQuestionOwner('', 'local'), null);
  assert.equal(sideQuestionMatches({ kind: 'side-question', ownerSessionId: 's1', ownerSource: 'local' }, owner), true);
  assert.equal(sideQuestionMatches({ kind: 'side-question', ownerSessionId: 's2', ownerSource: 'local' }, owner), false);
  assert.equal(sideQuestionMatches({ kind: 'side-question', ownerSessionId: 's1', ownerSource: 'cloud' }, owner), false);
  assert.equal(sideQuestionMatches({ kind: 'start' }, owner), true);
  assert.equal(sideQuestionMatches({ kind: 'side-question', ownerSessionId: 's1', ownerSource: 'local' }, null), false);

  assert.deepEqual(sideQuestionQuote({ id: 'm1', text: '解释这一段' }), { id: 'm1', text: '解释这一段' });
  assert.equal(sideQuestionQuote({ id: '', text: '' }), null);
  assert.deepEqual(sideQuestionPersistableTab({
    id: 'tab2', kind: 'side-question', title: '侧边聊天',
    ownerSessionId: 's1', ownerSource: 'local',
    draft: '尚未发送的草稿', body: '模型回复正文', quote: { id: 'm1', text: '引用正文' },
  }), {
    id: 'tab2', kind: 'side-question', title: '侧边聊天',
    ownerSessionId: 's1', ownerSource: 'local',
  });
  // A persisted legacy title is user-visible state and must survive unchanged.
  assert.equal(sideQuestionPersistableTab({
    id: 'tab3', kind: 'side-question', title: '旁问 1',
    ownerSessionId: 's1', ownerSource: 'local',
  }).title, '旁问 1');
});

test('right-dock + opens a closable new-tab page while the default start page is a consumable blank', () => {
  assert.match(renderer, /TAB_TITLES\s*=\s*\{[\s\S]*?start:\s*'新标签页'[\s\S]*?'new-tab':\s*'新标签页'/,
    'legacy start and + both show 新标签页');
  assert.match(renderer, /TAB_ICON\s*=\s*\{[\s\S]*?'new-tab':\s*'[^']+'/, 'new tab has an icon');
  assert.match(renderer, /function openBlankTab\(pane = null\) \{[\s\S]*?newTabRecord\('new-tab'\)/,
    '+ opens the generic new-tab page');
  assert.match(renderer, /function isBlankTab\(tab\) \{ return tab\?\.kind === 'start' \|\| tab\?\.kind === 'new-tab'; \}/,
    'both the default start and the generic new-tab are consumable blanks');
  assert.match(renderer, /if \(tab\.kind === 'start' \|\| tab\.kind === 'new-tab'\) return startView\(tab\);/,
    'both start and new-tab render the shared start cards');
  assert.match(renderer, /function canCloseTab\(pane, tabId\) \{[\s\S]*?return !!/,
    'both blank pages stay closable');
});

test('startView first card is 侧边聊天 with no fake shortcut and converts blank start/new-tab in place', () => {
  const start = renderer.match(/function startView\([\s\S]*?\n\}/)?.[0] ?? '';
  assert.ok(start, 'startView is present');
  const chatAt = start.indexOf('侧边聊天');
  const changesAt = start.indexOf("'变更'");
  const terminalAt = start.indexOf("'终端'");
  const globeAt = start.indexOf("'页面'");
  assert.ok(chatAt >= 0, 'startView offers 侧边聊天');
  assert.ok(changesAt > chatAt && terminalAt > changesAt && globeAt > terminalAt, '侧边聊天 is the first start card');
  assert.doesNotMatch(start, /侧边聊天[\s\S]{0,120}['"][⌘⌃][^'"]*['"]/, '侧边聊天 adds no fake shortcut');
  assert.match(start, /if \(shortcut\) \{[\s\S]*?aria-keyshortcuts[\s\S]*?\}/,
    'shortcut markup is omitted when a card has none');
  assert.doesNotMatch(start, /start-card-shortcut/, 'no empty shortcut placeholder is rendered');
  assert.match(start, /if \(isBlankTab\(tab\)\)[\s\S]*?replaceTab:\s*tab/,
    'clicking 侧边聊天 in a start or new-tab blank converts that tab in place');
  assert.match(start, /else\s*\{?\s*void openSideQuestionTab\(\)/,
    'clicking 侧边聊天 in a non-blank view opens a separate side chat');
  assert.doesNotMatch(start, /Start is pinned/, 'start is not described as a pinned page');
});

test('side-question create supports in-place blank adoption and an unnumbered 侧边聊天 default', () => {
  assert.doesNotMatch(renderer, /sideQuestionTitle/,
    'the numbering helper is removed');
  assert.match(renderer, /const nextTitle = typeof title === 'string' && title \? title : '侧边聊天';/,
    'a fresh side chat uses the unnumbered 侧边聊天 title while an explicit title is preserved');
  assert.match(renderer, /function sideQuestionCreateTab\(owner, \{[\s\S]*?replaceTab = null[\s\S]*?\}/,
    'side chat creation accepts a replaceTab target');
  const create = renderer.match(/function sideQuestionCreateTab\([\s\S]*?\n\}/)?.[0] ?? '';
  assert.ok(create, 'sideQuestionCreateTab is present');
  assert.match(create, /const replace = replaceTab \?\? activeTab;/,
    'side chat consumes the current active blank when no target is given');
  assert.match(create, /replace && rightbarTabs\[replace\.id\] === replace && isBlankTab\(replace\)/,
    'only a live start or new-tab blank can be adopted in place');
  assert.match(create, /Object\.assign\(tab, \{[\s\S]*?kind: 'side-question'[\s\S]*?ownerSessionId: owner\.sessionId[\s\S]*?ownerSource: source/,
    'adoption keeps the tab slot and its owner identity');
  assert.match(create, /rightbarPanes\.find\(candidate => candidate\.tabs\.includes\(tab\.id\)\)/, 'adopted tab stays in its original pane');
  assert.match(create, /pane\.activeId = tab\.id;[\s\S]*?rightbarActivePane = pane\.id;/,
    'adopted side chat becomes the active tab');
  assert.match(renderer, /async function openSideQuestionTab\(message = null, \{ replaceTab = null \} = \{\}\)/,
    'entry forwards replaceTab');
});
