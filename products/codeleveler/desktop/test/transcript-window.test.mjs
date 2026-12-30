import test from 'node:test';
import assert from 'node:assert/strict';
import {
  TranscriptWindow, TranscriptWindowStore, transcriptOwnerKey,
  blockEstimate, findEntries, moveFindMatch, anchorScrollDelta, centerScrollDelta,
  BoundedOwnerMap,
  FULL_RENDER_MAX_BLOCKS, DEFAULT_OVERSCAN_PX, DEFAULT_FOLLOW_THRESHOLD,
} from '../src/transcript-window.mjs';
import * as transcriptWindowModule from '../src/transcript-window.mjs';
import { moduleSource, readSrc, rendererSource, rendererSources } from './renderer-source.mjs';

const conversationSource = moduleSource('renderer-conversation.mjs');
const findSource = moduleSource('renderer-find.mjs');
const markdownSource = readSrc('markdown.mjs');
const stylesSource = readSrc('styles.css');
const tokensSource = readSrc('tokens.css');
const sidebarSource = moduleSource('renderer-sidebar.mjs');
// The split moved feature sections out of renderer.mjs; assertions that
// spanned the old monolithic file read the entry and its imported modules.
const rendererModuleSources = rendererSources;
const rendererModulesSource = rendererSource;
function moduleSourceWith(marker) {
  for (const source of rendererModuleSources.values()) if (source.includes(marker)) return source;
  return null;
}
function sourceSlice(source, startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  assert.ok(start >= 0, `missing ${startMarker}`);
  const end = endMarker ? source.indexOf(endMarker, start + startMarker.length) : -1;
  return end > start ? source.slice(start, end) : source.slice(start);
}

function makeBlocks(count, { height = 100, rows = 2 } = {}) {
  return Array.from({ length: count }, (_, index) => ({ key: `b${index}`, estimate: height, rows }));
}

function options(extra = {}) {
  return {
    viewportHeight: 400, overscan: 0, followThreshold: 100,
    fullRenderMaxBlocks: 20, fullRenderMaxRows: 40, ...extra,
  };
}

test('small transcripts render every block; large ones window by turn', () => {
  const small = new TranscriptWindow({ viewportHeight: 400, overscan: 0, blocks: makeBlocks(100, { rows: 2 }) });
  const smallLayout = small.layout(400);
  assert.equal(smallLayout.full, true);
  assert.equal(smallLayout.windowed, false);
  assert.equal(smallLayout.blockKeys.length, 100);
  assert.equal(smallLayout.topHeight, 0);
  assert.equal(smallLayout.bottomHeight, 0);

  const manyRows = new TranscriptWindow({ viewportHeight: 400, overscan: 0, blocks: makeBlocks(10, { rows: 100 }) });
  assert.equal(manyRows.layout(400).windowed, true);

  const manyBlocks = new TranscriptWindow({
    viewportHeight: 400, overscan: 0, blocks: makeBlocks(FULL_RENDER_MAX_BLOCKS + 1, { rows: 1 }),
  });
  assert.equal(manyBlocks.layout(400).windowed, true);
});

test('window layout keeps spacer heights and variable block measurements consistent', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(50), following: false, scrollTop: 1000 }));
  let layout = win.layout(400);
  assert.deepEqual(layout.blockKeys, ['b10', 'b11', 'b12', 'b13']);
  assert.equal(layout.topHeight, 1000);
  assert.equal(layout.bottomHeight, 5000 - 1400);
  assert.equal(layout.topHeight + 400 + layout.bottomHeight, layout.totalHeight);

  assert.equal(win.measure('b2', 300), true);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, 1200);
  assert.equal(layout.topHeight, 1200);
  assert.equal(win.blockTop('b10') - layout.scrollTop, 0);
  assert.equal(win.measure('b2', 300), false);

  assert.equal(win.measure('b11', 250), true);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, 1200);
  assert.equal(win.blockHeight('b11'), 250);

  assert.equal(win.measure('b12', 400), true);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, 1200);
  assert.equal(win.blockHeight('b12'), 400);
});

test('growing the anchor block itself keeps its top fixed', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(30), following: false, scrollTop: 1030 }));
  win.handleScroll(1030, 400);
  assert.equal(win.anchor.key, 'b10');
  assert.equal(win.anchor.offset, -30);
  win.measure('b10', 300);
  let layout = win.layout(400);
  assert.equal(layout.scrollTop, 1030);
  assert.equal(win.blockTop('b10'), 1000);
  win.measure('b4', 260);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, 1190);
  assert.equal(win.blockTop('b10') - layout.scrollTop, -30);
});

test('appending or streaming content away from the bottom never changes scroll position', () => {
  const blocks = makeBlocks(50);
  const win = new TranscriptWindow(options({ blocks, following: false, scrollTop: 1000 }));
  win.handleScroll(1000, 400);
  assert.equal(win.following, false);
  let layout = win.layout(400);
  const before = layout.scrollTop;

  const next = blocks.map(block => ({ ...block }));
  next[49].estimate = 260;
  next.push({ key: 'b50', estimate: 120, rows: 2 });
  win.setBlocks(next);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, before);
  assert.equal(layout.following, false);
  assert.ok(!layout.blockKeys.includes('b50'));
  assert.ok(!layout.blockKeys.includes('b49'));

  const total = win.totalHeight();
  win.handleScroll(total - 400 - 20, 400);
  assert.equal(win.following, true);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, total - 400);

  const grown = next.map(block => ({ ...block }));
  grown.at(-1).estimate = 220;
  win.setBlocks(grown);
  layout = win.layout(400);
  assert.equal(layout.following, true);
  assert.equal(layout.scrollTop, win.totalHeight() - 400);
  assert.ok(layout.blockKeys.includes('b50'));

  const pinnedBottom = layout.scrollTop;
  win.handleScroll(pinnedBottom - 160, 400);
  assert.equal(win.following, false);
  const away = win.layout(400).scrollTop;
  assert.equal(away, pinnedBottom - 160);
  win.setBlocks(grown.concat([{ key: 'b51', estimate: 150, rows: 2 }]));
  assert.equal(win.layout(400).scrollTop, away);
});

test('scrollBottom resumes following and keeps the tail pinned during streaming', () => {
  const blocks = makeBlocks(40);
  const win = new TranscriptWindow(options({ blocks, following: false, scrollTop: 500 }));
  win.layout(400);
  let layout = win.followBottom();
  assert.equal(win.following, true);
  assert.equal(layout.scrollTop, win.totalHeight() - 400);
  assert.ok(layout.blockKeys.includes('b39'));

  const grown = blocks.map(block => ({ ...block }));
  grown[39].estimate = 220;
  win.setBlocks(grown);
  layout = win.layout(400);
  assert.equal(win.following, true);
  assert.equal(layout.scrollTop, win.totalHeight() - 400);

  win.handleScroll(layout.scrollTop - 100, 400, { programmatic: true });
  assert.equal(win.following, true);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, win.totalHeight() - 400);
});

test('scrollToOffset restores a saved position and follows again near the bottom', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(50) }));
  let layout = win.scrollToOffset(1200);
  assert.equal(layout.scrollTop, 1200);
  assert.equal(win.following, false);
  assert.equal(win.anchor.key, 'b12');
  assert.equal(win.anchor.offset, 0);
  assert.equal(win.activeKeyAt(1200), 'b12');
  layout = win.scrollToOffset(5000 - 400 - 20);
  assert.equal(win.following, true);
  assert.equal(layout.scrollTop, 4600);
});

test('pinned blocks stay mounted outside the window and release cleanly', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(50), following: false, scrollTop: 1000 }));
  let layout = win.layout(300);
  assert.deepEqual(layout.blockKeys, ['b10', 'b11', 'b12']);

  assert.equal(win.setPinned(['b40', 'b44']), true);
  layout = win.layout(300);
  assert.equal(layout.start, 10);
  assert.equal(layout.end, 45);
  assert.ok(layout.blockKeys.includes('b40'));
  assert.ok(layout.blockKeys.includes('b44'));
  assert.equal(layout.topHeight, 1000);
  assert.equal(layout.bottomHeight, 5000 - 4500);

  win.setPinned([]);
  assert.deepEqual(win.layout(300).blockKeys, ['b10', 'b11', 'b12']);
  win.setPinned(['b2']);
  layout = win.layout(300);
  assert.equal(layout.start, 2);
  assert.ok(layout.blockKeys.includes('b2'));
});

test('scrollToKey mounts an unmounted target and reports alignment', () => {
  const win = new TranscriptWindow(options({
    blocks: makeBlocks(100), viewportHeight: 400, overscan: 50, following: true,
  }));
  let layout = win.layout(400);
  assert.ok(layout.blockKeys.includes('b99'));
  assert.ok(!layout.blockKeys.includes('b70'));

  layout = win.scrollToKey('b70', { align: 'start', padding: 10, viewportHeight: 400 });
  assert.equal(win.following, false);
  assert.equal(layout.scrollTop, 6990);
  assert.equal(layout.anchor.key, 'b70');
  assert.equal(layout.anchor.offset, 10);
  assert.ok(layout.blockKeys.includes('b70'));
  assert.equal(win.blockTop('b70') - layout.scrollTop, 10);

  layout = win.scrollToKey('b70', { align: 'center', viewportHeight: 400 });
  assert.equal(layout.scrollTop, 6850);
  assert.equal(layout.anchor.offset, 150);

  layout = win.scrollToKey('b99', { align: 'start', padding: 10, viewportHeight: 400 });
  assert.equal(win.following, true);
  assert.equal(layout.scrollTop, 9600);
  assert.ok(layout.blockKeys.includes('b99'));

  assert.equal(win.scrollToKey('missing'), null);
});

test('full-render transcripts keep follow and scroll semantics', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(10, { rows: 2 }) }));
  let layout = win.layout(400);
  assert.equal(layout.full, true);
  assert.equal(layout.scrollTop, 600);
  layout = win.scrollToKey('b0', { align: 'start', viewportHeight: 400 });
  assert.equal(layout.full, true);
  assert.equal(layout.scrollTop, 0);
  assert.equal(win.following, false);
  win.handleScroll(590, 400);
  assert.equal(win.following, true);
  assert.equal(win.layout(400).scrollTop, 600);
});

test('programmatic scroll events never clear following', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(20), viewportHeight: 400, overscan: 40 }));
  win.layout(400);
  assert.equal(win.following, true);
  win.handleScroll(1200, 400, { programmatic: true });
  assert.equal(win.following, true);
  win.handleScroll(800, 400, { programmatic: true });
  assert.equal(win.following, true);
  win.handleScroll(700, 400);
  assert.equal(win.following, false);
});

test('height cache and stable keys survive unmount and remount', () => {
  const blocks = makeBlocks(50);
  const win = new TranscriptWindow(options({ blocks, following: false, scrollTop: 1000 }));
  win.layout(400);
  win.measure('b11', 320);
  win.layout(400);
  assert.equal(win.blockHeight('b11'), 320);

  win.scrollToKey('b45', { align: 'start', viewportHeight: 400 });
  assert.ok(!win.layout(400).blockKeys.includes('b11'));
  win.scrollToKey('b11', { align: 'start', viewportHeight: 400 });
  assert.equal(win.blockHeight('b11'), 320);
  assert.ok(win.layout(400).blockKeys.includes('b11'));

  const streamed = blocks.map(block => ({ ...block }));
  streamed[49] = { ...streamed[49], key: 'b49', estimate: 260 };
  win.followBottom();
  win.setBlocks(streamed);
  const layout = win.layout(400);
  assert.ok(layout.blockKeys.includes('b49'));
  assert.equal(layout.scrollTop, win.totalHeight() - 400);
});

test('every source and session owner keeps an independent window position', () => {
  const store = new TranscriptWindowStore(options());
  const normalKey = transcriptOwnerKey('source-a', 'session-1');
  const botKey = transcriptOwnerKey('source-a', 'session-1', 'bot');
  const otherSourceKey = transcriptOwnerKey('source-b', 'session-1');
  assert.notEqual(normalKey, botKey);
  assert.notEqual(normalKey, otherSourceKey);

  const normal = store.open(normalKey, { following: false });
  normal.setBlocks(makeBlocks(50));
  normal.handleScroll(1200, 400);
  let layout = normal.layout(400);
  assert.equal(layout.scrollTop, 1200);
  assert.equal(normal.following, false);

  const bot = store.open(botKey);
  bot.setBlocks(makeBlocks(50));
  layout = bot.layout(400);
  assert.equal(bot.following, true);
  assert.equal(layout.scrollTop, 4600);

  const other = store.open(otherSourceKey);
  other.setBlocks(makeBlocks(50, { height: 80 }));
  assert.equal(other.layout(400).scrollTop, 3600);

  const reopened = store.open(normalKey);
  assert.equal(reopened, normal);
  layout = reopened.layout(400);
  assert.equal(layout.scrollTop, 1200);
  assert.ok(bot instanceof TranscriptWindow);
  assert.ok(normal instanceof TranscriptWindow);
  assert.equal(store.windowFor(botKey), bot);
  assert.equal(store.windowFor('missing'), null);
});

test('findEntries searches every logical block including unmounted ones', () => {
  const entries = [
    { key: 'message:1', blockKey: 'b0', text: 'Alpha beta alpha' },
    { key: 'message:2', blockKey: 'b1', text: 'alpha' },
    { key: 'message:3', blockKey: 'b2', text: 'nothing here' },
    { key: 'message:4', blockKey: 'b3', text: 'ALPHA' },
    { key: 'message:5', blockKey: 'b4', text: 'a(l)pha and a.*b' },
  ];
  const matches = findEntries(entries, 'alpha');
  assert.equal(matches.length, 4);
  assert.deepEqual(matches.map(match => [match.blockKey, match.entryKey, match.start, match.end, match.ordinal]), [
    ['b0', 'message:1', 0, 5, 0],
    ['b0', 'message:1', 11, 16, 1],
    ['b1', 'message:2', 0, 5, 0],
    ['b3', 'message:4', 0, 5, 0],
  ]);
  assert.ok(matches.some(match => match.blockKey === 'b3'));

  const literal = findEntries(entries, 'a(l)');
  assert.equal(literal.length, 1);
  assert.equal(literal[0].entryKey, 'message:5');
  assert.equal(literal[0].text, 'a(l)');
  assert.equal(findEntries(entries, 'a.*').length, 1);
  assert.equal(findEntries(entries, '   ').length, 0);
  assert.equal(findEntries(entries, '').length, 0);

  assert.equal(moveFindMatch(3, 1, 4), 0);
  assert.equal(moveFindMatch(0, -1, 4), 3);
  assert.equal(moveFindMatch(0, 1, 0), 0);
});

test('following tolerates bottom clamps and small moves inside the follow band', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(20) }));
  let layout = win.layout(400);
  assert.equal(layout.scrollTop, 1600);
  win.measure('b19', 40);
  const clampedMax = win.totalHeight() - 400;
  win.handleScroll(clampedMax, 400);
  assert.equal(win.following, true);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, clampedMax);
  win.handleScroll(clampedMax - 60, 400);
  assert.equal(win.following, true);
  win.handleScroll(clampedMax - 140, 400);
  assert.equal(win.following, false);
});

test('anchor scroll delta keeps content changes above the anchor from jumping in either direction', () => {
  // An image or opened block above the anchor pushes it down by 180px: the
  // scroller moves down by 180px to keep the anchor at the same viewport row.
  assert.equal(anchorScrollDelta(120, 300), 180);
  assert.equal(120 + anchorScrollDelta(120, 300), 300);
  // Collapsing content above pulls the anchor up by 80px: scroll up by 80px.
  assert.equal(anchorScrollDelta(120, 40), -80);
  assert.equal(120 + anchorScrollDelta(120, 40), 40);
  assert.equal(anchorScrollDelta(undefined, 10), 0);
  assert.equal(anchorScrollDelta(10, null), 0);
});

test('collapsing and re-expanding a block above the anchor preserves the anchor offset', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(30), following: false, scrollTop: 1030 }));
  win.handleScroll(1030, 400);
  assert.equal(win.anchor.key, 'b10');
  assert.equal(win.anchor.offset, -30);
  win.measure('b2', 40);
  let layout = win.layout(400);
  assert.equal(layout.scrollTop, 970);
  assert.equal(win.blockTop('b10') - layout.scrollTop, -30);
  win.measure('b2', 260);
  layout = win.layout(400);
  assert.equal(layout.scrollTop, 1190);
  assert.equal(win.blockTop('b10') - layout.scrollTop, -30);
});

test('centering a row computes the scroller delta in both directions', () => {
  // Row below the viewport center: scroll down.
  assert.equal(centerScrollDelta(700, 100, 0, 400), 550);
  // Row above the viewport center: scroll up.
  assert.equal(centerScrollDelta(20, 100, 0, 400), -130);
  assert.equal(centerScrollDelta(undefined, 100, 0, 400), 0);
});

test('following ignores stale pins far from the viewport so the DOM stays bounded', () => {
  const win = new TranscriptWindow(options({ blocks: makeBlocks(300), following: true }));
  win.setPinned(['b0']);
  const layout = win.layout(400);
  assert.equal(layout.following, true);
  assert.ok(layout.blockKeys.includes('b299'));
  assert.ok(!layout.blockKeys.includes('b0'));
  assert.ok(layout.blockKeys.length < 10);
});

test('pinned selection blocks are honored within the mounted DOM budget', () => {
  const blocks = makeBlocks(300);
  const win = new TranscriptWindow(options({ blocks, following: false, scrollTop: 15000 }));
  win.handleScroll(15000, 400);
  win.setPinned(['b0', 'b200']);
  let layout = win.layout(400);
  assert.ok(layout.blockKeys.length <= FULL_RENDER_MAX_BLOCKS);
  assert.ok(layout.blockKeys.includes('b200'));
  assert.ok(!layout.blockKeys.includes('b0'));

  win.setPinned(['b140', 'b145']);
  layout = win.layout(400);
  assert.ok(layout.blockKeys.includes('b140'));
  assert.ok(layout.blockKeys.includes('b145'));
  assert.ok(layout.blockKeys.length <= FULL_RENDER_MAX_BLOCKS);
  assert.equal(layout.blockKeys.length, 14);
});

test('inactive transcript windows drop message payloads and stay bounded across 50 sessions', () => {
  const store = new TranscriptWindowStore({ ...options(), maxWindows: 8, maxPositions: 64 });
  const owners = Array.from({ length: 50 }, (_, index) => transcriptOwnerKey('source', `session-${index}`));
  for (let index = 0; index < owners.length; index += 1) {
    const blocks = makeBlocks(50).map(block => ({
      ...block,
      parts: [{ kind: 'assistant', item: { text: 'message payload' }, tool: { id: `tool-${index}` } }],
    }));
    const win = store.open(owners[index], { blocks, following: false });
    win.handleScroll(1200 + index * 10, 400);
  }
  assert.equal(store.size, 8);
  assert.equal(store.windowFor(owners[0]), null);
  for (const key of store.keys()) {
    const win = store.windowFor(key);
    if (key === owners[49]) {
      assert.ok(win.blocks.every(block => Array.isArray(block.parts)));
    } else {
      assert.ok(win.blocks.every(block => block.parts === undefined));
    }
  }
  const reopened = store.open(owners[0]);
  assert.equal(reopened.scrollTop, 1200);
  assert.equal(reopened.following, false);
  assert.equal(reopened.anchor.key, 'b12');
  assert.ok(store.size <= 8);
});

test('findEntries matches visible text, not hidden link URLs, and keeps cross-format phrases', () => {
  const visible = [{ key: 'message:1', blockKey: 'b0', text: 'docs docs' }];
  assert.equal(findEntries(visible, 'https://docs.example').length, 0);
  assert.deepEqual(findEntries(visible, 'docs').map(match => [match.start, match.end]), [[0, 4], [5, 9]]);
  const formatted = [{ key: 'message:2', blockKey: 'b1', text: 'foo bar baz' }];
  assert.equal(findEntries(formatted, 'foo bar').length, 1);
});

test('saved window positions are bounded as well', () => {
  const store = new TranscriptWindowStore({ ...options(), maxWindows: 1, maxPositions: 2 });
  const blocks = makeBlocks(50);
  for (const [index, id] of ['o0', 'o1', 'o2', 'o3'].entries()) {
    const win = store.open(id, { blocks, following: false });
    win.handleScroll(500 + index * 100, 400);
  }
  assert.equal(store.size, 1);
  assert.ok(store.positions.size <= 2);
  const reopened = store.open('o1');
  assert.equal(reopened.scrollTop, 600);
  assert.ok(store.positions.size <= 2);
  const dropped = store.open('o0');
  assert.equal(dropped.scrollTop, 0);
});

test('disclosure owner state is bounded and keeps the most recently used entries', () => {
  const states = new BoundedOwnerMap({ maxOwners: 4 });
  for (let index = 0; index < 50; index += 1) states.set(`owner-${index}`, { openTools: new Set([index]) });
  assert.equal(states.size, 4);
  assert.equal(states.has('owner-0'), false);
  assert.ok(states.has('owner-49'));
  assert.ok(states.get('owner-46'));
  states.set('owner-50', { openTools: new Set([50]) });
  assert.equal(states.size, 4);
  assert.ok(states.has('owner-46'));
  assert.ok(states.has('owner-50'));
  assert.equal(states.has('owner-47'), false);
});

test('measurement bounds ignore display:none children with zero DOMRects', () => {
  const boundsOf = transcriptWindowModule.visibleRectBounds;
  assert.equal(typeof boundsOf, 'function', 'transcript-window must export visibleRectBounds');
  const bounds = boundsOf([
    { top: 204, bottom: 244, width: 400, height: 40 },
    { top: 254, bottom: 316, width: 400, height: 62 },
    { top: 0, bottom: 0, width: 0, height: 0 },
  ], 200);
  assert.deepEqual([bounds.top, bounds.bottom, bounds.height], [4, 116, 112]);
  // A hidden-only group has no rendered bounds and must not be measured as 0.
  assert.equal(boundsOf([{ top: 0, bottom: 0, width: 0, height: 0 }], -548914), null);
  // A zero rect in viewport coordinates must never become a runaway block
  // height when the list itself is scrolled far above the viewport.
  assert.equal(boundsOf([{ top: 0, bottom: 0, width: 0, height: 0 }], -548898), null);
});

test('windowed transcript measurement uses rendered bounds for blocks and spacers', () => {
  const measure = sourceSlice(conversationSource, 'function measureTranscriptBlocks', 'function findTranscriptBlockNode');
  assert.ok(measure.includes('visibleRectBounds'));
  assert.ok(!measure.includes('group.last.getBoundingClientRect'));
  const calibrate = sourceSlice(conversationSource, 'function calibrateTranscriptSpacers', 'function measureTranscriptBlocks');
  assert.ok(calibrate.includes('visibleRectBounds'));
  assert.ok(!calibrate.includes('lastBlock.getBoundingClientRect'));
  // Anchor lookups must skip a hidden first child (zero DOMRect) too.
  const findBlock = sourceSlice(conversationSource, 'function findTranscriptBlockNode', 'function transcriptPinnedKeys');
  assert.ok(findBlock.includes('rect.width > 0 && rect.height > 0'));
});

test('renderer keeps safe find, selection, expansion and archive styling regressions fixed', () => {
  assert.ok(!rendererModulesSource.includes('var(--text-caption)'));
  // `--text-caption` is a font-size token; caption text colour comes from the
  // dedicated `--ink-caption` token in the stylesheet.
  assert.ok(!/color:\s*var\(--text-caption\)/.test(stylesSource));
  assert.ok(stylesSource.includes('color: var(--ink-caption)'));

  const paint = sourceSlice(conversationSource, 'function paintTranscriptWindow', 'function scheduleTranscriptWindowPaint');
  assert.ok(paint.includes('anchorScrollDelta(anchorOffset, currentOffset)'));
  // The windowed painter compensates anchors itself; native scroll anchoring
  // would apply a second correction when window nodes or spacers move. Full
  // renders keep native anchoring.
  assert.ok(paint.slice(0, paint.indexOf('for (let pass')).includes('overflowAnchor'));

  const pinned = sourceSlice(conversationSource, 'function transcriptPinnedKeys', 'function paintTranscriptWindow');
  assert.ok(pinned.includes('isCollapsed'));
  assert.ok(conversationSource.includes('onTranscriptSelectionChange'));
  assert.ok(rendererSource.includes("'selectionchange'"));

  const highlights = sourceSlice(findSource, 'function applyWindowedFindHighlights', 'function updateFindWindowed');
  assert.ok(!highlights.includes('domMatches'));
  assert.ok(highlights.includes('rangeFromNodes'));

  const findWindowed = sourceSlice(findSource, 'function updateFindWindowed', 'function updateFind(');
  assert.ok(findWindowed.includes('entrySearchText'));
  assert.ok(!findWindowed.includes('scrollIntoView'));

  const contentOwner = moduleSourceWith('function contentResultRow');
  if (contentOwner) {
    const contentRow = sourceSlice(contentOwner, 'function contentResultRow', 'function runContentSearch');
    assert.ok(contentRow.includes('revealTranscriptMessage'));
  } else {
    // A reduced checkout may omit the sidebar module; the entry still hands
    // content search the reveal callback through the sidebar dependency list.
    const sidebarWiring = sourceSlice(rendererSource, 'const sidebarModule = createSidebarModule(moduleDeps([', ']));');
    assert.ok(sidebarWiring.includes("'revealTranscriptMessage'"));
  }
  const reveal = sourceSlice(conversationSource, 'function revealTranscriptMessage', 'function restoreTranscriptScrollPosition');
  assert.ok(reveal.includes('jumpToTranscriptMessage'));

  const assistant = sourceSlice(conversationSource, 'function assistantTextNode', 'function runtimeNoticeNode');
  assert.ok(assistant.includes('captureVisibleSelection'));
  assert.ok(assistant.includes('restoreVisibleSelection'));
  assert.ok(assistant.includes('codeWrapOptions'));

  assert.ok(rendererSource.includes('wrappedCode'));
  assert.ok(rendererSource.includes('openRecaps'));
  assert.ok(rendererSource.includes('new BoundedOwnerMap'));
  assert.ok(markdownSource.includes('codeWrap'));
});

test('archived session titles paint with the live ink-caption token from the sidebar renderer', () => {
  const row = sourceSlice(sidebarSource, 'function sessionRow', 'function beginSidebarRename');
  assert.match(row, /const archived = task\.archived === true \|\| !!task\.archived_at;/);
  assert.match(row, /if \(archived\) title\.style\.color = 'var\(--ink-caption\)';/);
  const block = selector => {
    const start = tokensSource.indexOf(`${selector} {`);
    assert.ok(start >= 0, `${selector} token block is missing`);
    const end = tokensSource.indexOf('\n}', start);
    assert.ok(end > start, `${selector} token block is not closed`);
    return tokensSource.slice(start, end);
  };
  assert.match(block(':root'), /--ink-caption:\s*#[0-9a-f]{6};/i, 'light caption token must be declared');
  assert.match(block(':root[data-theme="dark"]'), /--ink-caption:\s*#[0-9a-f]{6};/i, 'dark caption token must be declared');
  assert.doesNotMatch(stylesSource, /--ink-caption\s*:/, 'styles.css must not override the token');
});

test('blockEstimate honours explicit estimates and scales with content', () => {
  assert.equal(blockEstimate({ key: 'x', estimate: 123 }), 123);
  const small = blockEstimate({ rows: 1, chars: 10 });
  const large = blockEstimate({ rows: 2, chars: 800 });
  assert.ok(large > small);
  assert.ok(blockEstimate({}) > 0);
});

test('default windowing constants stay in the documented range', () => {
  assert.ok(DEFAULT_OVERSCAN_PX >= 200);
  assert.ok(DEFAULT_FOLLOW_THRESHOLD > 0 && DEFAULT_FOLLOW_THRESHOLD < 200);
});

test('bot task cards stay a single persistent container in the transcript', () => {
  const block = sourceSlice(conversationSource, 'function buildTranscriptBlock', 'function ensureTranscriptSpacers');
  assert.ok(block.includes('built.push(deps.botTasks.cards());'), 'bot_tasks pushes the persistent cards container as one node');
  assert.ok(!block.includes('...deps.botTasks.cards()'), 'the cards container is not iterable and must not be spread');
  assert.ok(block.includes('built.push(...deps.botNav.handoffs());'), 'handoffs still spread the returned array');
  const plan = sourceSlice(conversationSource, 'function buildTranscriptPlan', 'function transcriptSpeakerNode');
  assert.ok(plan.includes("if ((binding || deps.botNav.owner()) && !drilldown) addPart(ensureTail(), { kind: 'bot_tasks' });"),
    'only Bot/Group-bound or owned sessions add task cards');
  const botTasks = readSrc('bot-tasks.mjs');
  assert.ok(botTasks.includes("const cards = el('div', 'bot-task-cards');"), 'cards are one persistent container');
  assert.ok(botTasks.includes('cards: () => cards'), 'cards() returns the same container singleton');
  assert.ok(botTasks.includes('cards.replaceChildren(...rows)'), 'card updates replace children in the same container');
  assert.ok(botTasks.includes('const existing = new Map([...cards.children].map(node => [node.dataset.id, node]));'),
    'card updates reuse existing nodes by task id');
});

test('approval keyboard and display chain regressions keep Enter inert outside explicit buttons', () => {
  const entry = moduleSource('renderer.mjs');
  const globalKeydown = sourceSlice(entry, "document.addEventListener('keydown', event => {", "document.addEventListener('pointerdown', event => {");
  assert.ok(!globalKeydown.includes("if (approvalKey && event.key === 'Enter')"), 'bare Enter must not approve globally');
  assert.ok(!globalKeydown.includes("decision: 'approve_once'"), 'no global approval deliver path remains');
  assert.ok(globalKeydown.includes("if (approvalKey && event.key === 'Escape')"), 'global Escape still rejects an approval');
  assert.ok(globalKeydown.includes("decision: 'deny'"), 'Escape still delivers deny');

  const interactions = moduleSource('renderer-interactions.mjs');
  const cardKeydown = sourceSlice(interactions, "card.addEventListener('keydown', event => {", 'card.append(actions);');
  assert.ok(cardKeydown.includes("event.key === 'Enter'"));
  assert.ok(cardKeydown.includes("target.closest('summary')"), 'summary keeps native Enter toggle');
  const summaryBranch = sourceSlice(cardKeydown, "target.closest('summary')", 'return;');
  assert.ok(!summaryBranch.includes('preventDefault'), 'summary Enter is not cancelled');
  assert.ok(!cardKeydown.includes('details.open'), 'no duplicate manual summary toggle');
  assert.ok(cardKeydown.includes("buttons.find(button => button.dataset.decision === 'deny')"));
  assert.ok(cardKeydown.includes('deny.click()'));
  assert.ok(interactions.includes("import { approvalPresentation } from './tool-presentation.mjs';"));
  for (const token of ['approval-tool', 'approval-summary', 'interaction-command', 'interaction-scope', 'interaction-risks', 'approval-technical', 'approval.technical']) {
    assert.ok(interactions.includes(token), `${token} stays in the approval render chain`);
  }
});
