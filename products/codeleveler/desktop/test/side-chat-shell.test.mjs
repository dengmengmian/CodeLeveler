// Desktop side-chat shell contract.
//
// Side questions live in ordinary right-dock workspace tabs (.pane-tab) whose
// view is a positioning placeholder (.side-chat-panel). The actual child
// iframe (.side-chat-frame) stays in body, managed by side-chat.mjs, and is
// anchored to that placeholder with CSS anchor positioning. There is no
// independent split layout: the left main chat and the right workspace stay
// exactly as they are without side chat.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { functionSource, moduleDepsFor } from './renderer-source.mjs';

const html = readFileSync(new URL('../src/index.html', import.meta.url), 'utf8');
const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');

const rule = (selector, source = css) => {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return source.match(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`))?.[1] ?? '';
};
const blocks = selector => {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return [...css.matchAll(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`, 'g'))].map(match => match[1]).join('\n');
};

test('independent side-chat split is removed and the right workspace panels remain', () => {
  assert.doesNotMatch(html, /id=["']side-chat-split["']/, 'no independent split aside');
  assert.doesNotMatch(html, /id=["']side-chat-body["']/, 'no split body container');
  assert.doesNotMatch(html, /class=["'][^"']*side-chat-split/, 'no split class');
  assert.match(html, /id="summary-panel"/, 'summary panel stays');
  assert.match(html, /id="right-resize"/, 'right resize stays');
  assert.match(html, /id="rightbar"/, 'right workspace dock stays');
  assert.match(html, /id="right-panes"/, 'right panes stay');
  assert.doesNotMatch(css, /\.side-chat-split\b/, 'split styles are removed');
  assert.doesNotMatch(css, /body\.side-chat-open/, 'no side-chat-open layout override');
});

test('side chat iframe is fixed in body and anchored to the placeholder panel', () => {
  const panel = rule('.side-chat-panel');
  assert.match(panel, /anchor-name:\s*--side-chat-panel/, 'placeholder declares the anchor');
  assert.match(panel, /width:\s*100%/);
  assert.match(panel, /height:\s*100%/);

  const frame = rule('.side-chat-frame');
  assert.match(frame, /position:\s*fixed/, 'iframe is fixed to the viewport');
  assert.match(frame, /position-anchor:\s*--side-chat-panel/, 'iframe binds to the placeholder anchor');
  assert.match(frame, /top:\s*anchor\(top\)/);
  assert.match(frame, /left:\s*anchor\(left\)/);
  assert.match(frame, /width:\s*anchor-size\(width\)/);
  assert.match(frame, /height:\s*anchor-size\(height\)/);
  assert.match(frame, /position-visibility:\s*anchors-visible/, 'hidden when the placeholder is not rendered');
  assert.match(frame, /z-index:\s*\d+/, 'frame sits at an explicit layer');
  assert.match(frame, /border:\s*0/);
  assert.doesNotMatch(frame, /width:\s*100%/, 'frame size follows its anchor, not the viewport');
  assert.match(css, /\.side-chat-frame\[hidden\]\s*\{[^}]*display:\s*none/, 'hidden frame stays hidden');
});

test('side-chat panel placeholder keeps the right-dock flow and child styles survive', () => {
  const panel = rule('.side-chat-panel');
  assert.match(panel, /flex:\s*1/);
  assert.match(panel, /min-width:\s*0/);
  assert.match(panel, /min-height:\s*0/);
  assert.match(panel, /var\(--font-text\)/);
  assert.match(css, /:root\[data-side-chat="true"\]\s+#sidebar/, 'child mode still strips outer chrome');
  assert.match(css, /:root\[data-side-chat="true"\]\s+#conversation-header/);
  assert.match(css, /:root\[data-side-chat="true"\]\s+#rightbar/);
  assert.doesNotMatch(css, /:root\[data-side-chat="true"\]\s+#side-chat-split/);
  assert.match(css, /\.side-question-view\b/, 'side-question placeholder styles stay');
  assert.match(html, /Content-Security-Policy/, 'CSP stays in index.html');
  assert.match(html, /frame-src leveler-desktop:\/\/desktop\/index\.html/, 'CSP keeps the same-origin iframe');
  assert.match(html, /<script type="module" src="renderer\.mjs">/, 'renderer entry stays');
});

test('side mode with a bound current session renders the chat branch, never home', () => {
  const fn = functionSource('isHome') ?? '';
  assert.ok(fn, 'isHome is present');
  assert.match(fn, /deps\.sideMode\s*&&\s*deps\.current/);
  assert.match(fn, /return false/);
});

test('side workspace picker follows bot identity ownership and stays fixed to the bound session', () => {
  const fn = functionSource('placeWorkspacePicker') ?? '';
  assert.ok(fn, 'placeWorkspacePicker is present');
  const deps = moduleDepsFor('createComposerDocksModule');
  assert.ok(deps?.includes('sideMode') && deps.includes('current') && deps.includes('botNav'),
    'entry must inject side mode, current session and bot navigation into the composer dock module');
  assert.match(fn, /identity\??\.kind\s*===\s*['"]bot['"]/);
  assert.match(fn, /deps\.sideMode/);
  assert.match(fn, /trigger\.inert\s*=\s*fixed/);
  assert.doesNotMatch(fn, /botNav\.visit\(/);
});
