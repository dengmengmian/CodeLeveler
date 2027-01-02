import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  TranscriptWindow, transcriptOwnerKey, updateStreamingPlanItem,
} from '../src/transcript-window.mjs';
import { conversationItems, taskDisplayStatus } from '../src/presentation.mjs';

const eventsSource = readFileSync(new URL('../src/renderer-events.mjs', import.meta.url), 'utf8');
const conversationSource = readFileSync(new URL('../src/renderer-conversation.mjs', import.meta.url), 'utf8');
const memorySource = readFileSync(new URL('../src/renderer-memory.mjs', import.meta.url), 'utf8');
const rendererSource = readFileSync(new URL('../src/renderer.mjs', import.meta.url), 'utf8');
const owner = transcriptOwnerKey('source-a', 's1');

function sourceSlice(source, startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  assert.ok(start >= 0, `missing ${startMarker}`);
  const end = endMarker ? source.indexOf(endMarker, start + startMarker.length) : -1;
  assert.ok(end > start, `missing end marker ${endMarker}`);
  return source.slice(start, end);
}

function assistantMessage(overrides = {}) {
  return { id: 'a1', role: 'assistant', text: 'hello', seq: 1, live: true, ...overrides };
}

function estimateBlock(block) {
  return block.parts.reduce((px, part) => (
    px + (part.kind === 'assistant' ? 100 + String(part.item?.text ?? '').length : 40)
  ), 0);
}

function streamingPlan({
  text = 'hello', planOwner = owner, messageId = 'a1', blockKey = 'turn:u1',
} = {}) {
  const userItem = { kind: 'user', seq: 0, message: { id: 'u1', role: 'user', text: 'question', seq: 0 } };
  const assistantItem = {
    kind: 'narration', seq: 1, message: assistantMessage({ text }), streaming: true, text, filePaths: [],
  };
  const block = {
    key: blockKey, turnKey: blockKey,
    parts: [{ kind: 'user', item: userItem }, { kind: 'assistant', item: assistantItem }],
    rows: 2, chars: text.length, estimate: 100,
  };
  const entries = [
    { key: 'message:u1', blockKey, text: 'question', format: 'markdown', breaks: true, filePaths: null },
    { key: `message:${messageId}`, blockKey, text, format: 'markdown', breaks: false, filePaths: [] },
  ];
  const plan = {
    owner: planOwner,
    blocks: [block],
    blockByKey: new Map([[blockKey, block]]),
    entries,
    entryByKey: new Map(entries.map(entry => [entry.key, entry])),
    messageBlock: new Map([['u1', blockKey], [String(messageId), blockKey]]),
    turnEntries: [],
    version: 7,
  };
  return {
    plan, block, entryByKey: plan.entryByKey, part: block.parts[1],
  };
}

/** Any whole-plan iteration is a regression back to per-frame history scans. */
function countPlanScans(plan) {
  const scans = { blocks: 0, entries: 0, turnEntries: 0 };
  const methods = new Set(['forEach', 'map', 'filter', 'find', 'findLast', 'some', 'every', 'reduce', 'flatMap', 'slice', 'at']);
  const watch = (array, name) => new Proxy(array, {
    get(target, property, receiver) {
      if (property === Symbol.iterator || methods.has(property)) scans[name] += 1;
      return Reflect.get(target, property, receiver);
    },
  });
  plan.blocks = watch(plan.blocks, 'blocks');
  plan.entries = watch(plan.entries, 'entries');
  if (Array.isArray(plan.turnEntries)) plan.turnEntries = watch(plan.turnEntries, 'turnEntries');
  return scans;
}

function makeWindow(blocks, options = {}) {
  return new TranscriptWindow({
    viewportHeight: 400, overscan: 0, followThreshold: 100,
    fullRenderMaxBlocks: 20, fullRenderMaxRows: 40,
    blocks, ...options,
  });
}

function spyWindow(win) {
  const spy = { setBlocks: 0, updateBlock: 0, handleScroll: 0 };
  const originalSetBlocks = win.setBlocks;
  win.setBlocks = (...args) => { spy.setBlocks += 1; return originalSetBlocks.apply(win, args); };
  const originalUpdateBlock = win.updateBlock;
  win.updateBlock = (...args) => { spy.updateBlock += 1; return originalUpdateBlock?.apply(win, args); };
  const originalHandleScroll = win.handleScroll;
  win.handleScroll = (...args) => { spy.handleScroll += 1; return originalHandleScroll.apply(win, args); };
  return spy;
}

test('updateStreamingPlanItem advances the projected message in place without scanning the plan', () => {
  const fixture = streamingPlan();
  fixture.part.item.filePaths = ['src/a.ts'];
  fixture.entryByKey.get('message:a1').filePaths = ['old.ts'];
  const scans = countPlanScans(fixture.plan);
  const updatedKeys = [];
  const win = {
    updateBlock(key) { updatedKeys.push(key); return true; },
    setBlocks() { throw new Error('streaming update must not call setBlocks'); },
  };

  const first = assistantMessage({ text: 'hello world' });
  const item = updateStreamingPlanItem({
    plan: fixture.plan, owner, messageId: 'a1', message: first, estimateBlock: estimateBlock, window: win,
  });
  assert.ok(item, 'a matching append must update incrementally');
  assert.equal(item.kind, 'narration', 'classification stays narration while the turn is live');
  assert.equal(item.streaming, true);
  assert.equal(item.text, 'hello world');
  assert.equal(item.message, first, 'item must point at the live message row');
  assert.deepEqual(item.filePaths, ['src/a.ts'], 'item keeps its projected file paths');
  assert.equal(item.terminal, undefined);
  assert.equal(fixture.part.item, item, 'plan part must carry the updated item');
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello world', 'find entry text must advance');
  assert.deepEqual(fixture.entryByKey.get('message:a1').filePaths, ['src/a.ts']);
  assert.notEqual(fixture.entryByKey.get('message:a1').filePaths, item.filePaths, 'find entry copies filePaths');
  assert.deepEqual(updatedKeys, ['turn:u1'], 'only the streaming block is refreshed in the window');
  assert.equal(fixture.block.estimate, estimateBlock(fixture.block), 'block estimate must follow the new text');
  assert.equal(fixture.plan.version, 7, 'the helper leaves version bookkeeping to the caller');
  assert.equal(scans.blocks, 0, 'incremental update must not iterate every plan block');
  assert.equal(scans.entries, 0, 'incremental update must not iterate every plan entry');

  const second = assistantMessage({ text: 'hello world again' });
  const next = updateStreamingPlanItem({
    plan: fixture.plan, owner, messageId: 'a1', message: second, estimateBlock: estimateBlock,
  });
  assert.ok(next, 'a following delta must also update incrementally');
  assert.equal(next.text, 'hello world again');
  assert.equal(next.message, second);
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello world again');
  assert.equal(scans.blocks, 0);
  assert.equal(scans.entries, 0);
});

test('updateStreamingPlanItem falls back without mutation when the projection does not match', () => {
  const cases = [
    ['missing plan', () => ({ plan: null })],
    ['plan belongs to another owner', () => ({ owner: transcriptOwnerKey('source-b', 's1') })],
    ['message has not been projected', () => ({
      messageId: 'a-new', message: assistantMessage({ id: 'a-new', text: 'fresh' }),
    })],
    ['plan has no entry index', fixture => ({ plan: { ...fixture.plan, entryByKey: undefined } })],
    ['plan has no message index', fixture => ({ plan: { ...fixture.plan, messageBlock: undefined } })],
    ['plan has no block index', fixture => ({ plan: { ...fixture.plan, blockByKey: undefined } })],
    ['text was replaced instead of extended', () => ({ message: assistantMessage({ text: 'rewritten' }) })],
    ['find entry is missing', fixture => {
      fixture.entryByKey.delete('message:a1');
      return {};
    }],
    ['find entry points at another block', fixture => {
      fixture.entryByKey.get('message:a1').blockKey = 'turn:other';
      return {};
    }],
    ['assistant part is missing', fixture => {
      fixture.block.parts = fixture.block.parts.filter(part => part.kind !== 'assistant');
      return {};
    }],
    ['assistant part is duplicated', fixture => {
      fixture.block.parts.push({ ...fixture.part });
      return {};
    }],
    ['projected item is already final', fixture => {
      fixture.part.item.kind = 'final';
      return {};
    }],
    ['projected item carries a terminal', fixture => {
      fixture.part.item.terminal = { status: 'answered' };
      return {};
    }],
    ['message seq drifted', () => ({ message: assistantMessage({ seq: 9, text: 'hello world' }) })],
    ['message is not assistant prose', () => ({ message: assistantMessage({ role: 'user', text: 'hello world' }) })],
    ['message is a runtime notice', () => ({ message: assistantMessage({ kind: 'runtime_notice', text: 'hello world' }) })],
    ['message is a compaction summary', () => ({ message: assistantMessage({ kind: 'compaction_summary', text: 'hello world' }) })],
    ['message is a side-question row', () => ({ message: assistantMessage({ btw: true, text: 'hello world' }) })],
    ['message is missing', () => ({ message: null })],
    ['window has no updateBlock', () => ({ window: {} })],
    ['window dropped the streaming block', () => ({ window: { updateBlock: () => false } })],
  ];

  for (const [name, mutate] of cases) {
    const fixture = streamingPlan();
    const entry = fixture.entryByKey.get('message:a1');
    const before = {
      part: fixture.part.item,
      text: entry.text,
      estimate: fixture.block.estimate,
      version: fixture.plan.version,
    };
    const overrides = mutate(fixture) ?? {};
    const result = updateStreamingPlanItem({
      plan: fixture.plan, owner, messageId: 'a1', message: assistantMessage({ text: 'hello world' }),
      estimateBlock, window: null, ...overrides,
    });
    assert.equal(result, null, `${name} must request a full render`);
    assert.equal(fixture.part.item, before.part, `${name} must leave the projected part untouched`);
    assert.equal(entry.text, before.text, `${name} must leave the find entry untouched`);
    assert.equal(fixture.block.estimate, before.estimate, `${name} must leave the estimate untouched`);
    assert.equal(fixture.plan.version, before.version, `${name} must leave the plan version untouched`);
  }
});

test('TranscriptWindow.updateBlock refreshes one block in place and rejects unknown keys', () => {
  const blocks = Array.from({ length: 50 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow(blocks, { following: false, scrollTop: 1000 });
  let layout = win.layout(400);
  const anchor = { ...win.anchor };
  const beforeAnchorTop = win.blockTop('b10');

  blocks[49].estimate = 400;
  assert.equal(win.updateBlock('b49'), true);
  layout = win.layout(400);
  assert.equal(win.blockHeight('b49'), 400, 'layout must read the refreshed estimate');
  assert.equal(layout.scrollTop, 1000, 'a block below the anchor must not move the scroll position');
  assert.deepEqual(win.anchor, anchor);
  assert.equal(win.blockTop('b10'), beforeAnchorTop);

  assert.equal(win.updateBlock('missing-block'), false);
  assert.equal(win.updateBlock(''), false);
  assert.equal(win.updateBlock(null), false);

  win.setBlocks(blocks.slice(0, 10));
  assert.equal(win.updateBlock('b49'), false, 'keys dropped by setBlocks must be rejected');
});

/** Load the real streaming paint functions from renderer-events.mjs with
 * injected deps, so the Node test exercises the production decision branches
 * without importing the browser-only renderer graph. */
function loadStreamingRenderer() {
  const section = sourceSlice(eventsSource, 'function streamingMessageById', '\n  return {\n    scheduleConversation,');
  const factory = new Function('deps', 'updateStreamingPlanItem', `${section}\nreturn { syncStreamingPlanItem, renderStreamingMessage };`);
  return { factory, section };
}

function renderedState(text = 'hello world', streamingMessageId = 'a1') {
  return {
    streamingMessageId,
    messages: [
      { id: 'u1', role: 'user', text: 'question', seq: 0 },
      assistantMessage({ id: streamingMessageId, text, seq: 1 }),
    ],
  };
}

function createStreamingRenderer({
  state, fixture = null, win = null, rowMounted = true, findOpen = false, scroller,
  currentOwner = owner,
}) {
  const { factory } = loadStreamingRenderer();
  const calls = {
    renderConversation: 0, rows: [], measure: 0, updateScrollBottom: 0, updateTurnRailActive: 0, updateFind: [],
  };
  const row = rowMounted ? { marker: 'row' } : null;
  const list = {
    querySelector(selector) {
      return row && selector === `[data-key="message:${state.streamingMessageId}"]` ? row : null;
    },
  };
  const scroll = scroller ?? { scrollTop: 0, scrollHeight: 4000, clientHeight: 800 };
  const plan = fixture?.plan ?? null;
  const deps = {
    current: state,
    openingTask: false,
    transcriptPlan: plan,
    transcriptWindow: win,
    transcriptPlanVersion: plan?.version ?? 0,
    transcriptFindCache: { stale: true },
    transcriptProgrammaticScrollTop: null,
    currentTranscriptOwner: () => currentOwner,
    estimateTranscriptBlock: estimateBlock,
    assistantTextNode: (existing, item) => { calls.rows.push({ existing, item }); return row ?? {}; },
    renderConversation: () => { calls.renderConversation += 1; },
    measureTranscriptBlocks: () => { calls.measure += 1; return false; },
    updateScrollBottom: () => { calls.updateScrollBottom += 1; },
    updateTurnRailActive: () => { calls.updateTurnRailActive += 1; },
    updateFind: (...args) => { calls.updateFind.push(args); },
    $: id => (id === 'conversation' ? list : id === 'conversation-scroll' ? scroll : id === 'find-bar' ? { hidden: !findOpen } : null),
  };
  const renderer = factory(deps, updateStreamingPlanItem);
  return { renderer, deps, calls, row, scroller: scroll };
}

test('renderStreamingMessage updates the mounted streaming row in place without a full render', () => {
  const fixture = streamingPlan();
  const scans = countPlanScans(fixture.plan);
  const harness = createStreamingRenderer({
    state: renderedState('hello world'), fixture,
    scroller: { scrollTop: 3200, scrollHeight: 4000, clientHeight: 800 },
  });

  harness.renderer.renderStreamingMessage();

  assert.equal(harness.calls.renderConversation, 0, 'an incremental frame must not rebuild the conversation');
  assert.equal(harness.calls.rows.length, 1, 'the mounted streaming row must be repainted in place');
  const { existing, item } = harness.calls.rows[0];
  assert.equal(existing.get('message:a1'), harness.row);
  assert.equal(item.kind, 'narration');
  assert.equal(item.streaming, true);
  assert.equal(item.text, 'hello world');
  assert.equal(item.message.id, 'a1');
  assert.equal(fixture.part.item, item);
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello world');
  assert.equal(fixture.plan.version, 8, 'the plan version advances exactly once');
  assert.equal(harness.deps.transcriptPlanVersion, 8, 'the module plan counter stays aligned');
  assert.equal(harness.deps.transcriptFindCache, null, 'the stale find cache is dropped');
  assert.equal(harness.calls.updateScrollBottom, 1);
  assert.equal(harness.calls.updateTurnRailActive, 1);
  assert.equal(harness.calls.updateFind.length, 0, 'a hidden find bar is not refreshed');
  assert.equal(harness.scroller.scrollTop, 4000, 'a near-bottom view follows the grown tail');
  assert.equal(scans.blocks, 0);
  assert.equal(scans.entries, 0);
});

test('windowed renderStreamingMessage refreshes only the streaming block and follows the bottom', () => {
  const fixture = streamingPlan();
  fixture.block.estimate = estimateBlock(fixture.block);
  const others = Array.from({ length: 30 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow([...others, fixture.block], { following: true });
  win.layout(400);
  const spy = spyWindow(win);
  const scans = countPlanScans(fixture.plan);
  const harness = createStreamingRenderer({ state: renderedState('hello world'), fixture, win });

  harness.renderer.renderStreamingMessage();

  assert.equal(harness.calls.renderConversation, 0);
  assert.equal(harness.calls.rows.length, 1);
  assert.equal(spy.setBlocks, 0, 'per-frame update must not call setBlocks');
  assert.equal(spy.updateBlock, 1, 'per-frame update must refresh only the streaming block');
  assert.equal(spy.handleScroll, 1, 'following must keep the transcript pinned');
  assert.equal(harness.calls.measure, 1, 'windowed frame must measure the mounted blocks');
  assert.equal(harness.scroller.scrollTop, 4000);
  assert.equal(harness.deps.transcriptProgrammaticScrollTop, 4000);
  assert.equal(scans.blocks, 0);
  assert.equal(scans.entries, 0);
});

test('offscreen renderStreamingMessage updates the plan without touching DOM or scroll', () => {
  const fixture = streamingPlan();
  fixture.block.estimate = estimateBlock(fixture.block);
  const others = Array.from({ length: 30 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow([...others, fixture.block], { following: true });
  win.layout(400);
  win.handleScroll(1000, 400);
  assert.equal(win.following, false, 'scrolling to the head must leave follow mode');
  const anchorBefore = { ...win.anchor };
  const beforeTotal = win.totalHeight();
  const spy = spyWindow(win);
  const scans = countPlanScans(fixture.plan);
  const scroller = { scrollTop: 1000, scrollHeight: 4000, clientHeight: 800 };
  const harness = createStreamingRenderer({
    state: renderedState('hello world'), fixture, win, rowMounted: false, scroller,
  });

  harness.renderer.renderStreamingMessage();

  assert.equal(harness.calls.renderConversation, 0, 'an unmounted offscreen stream must not rebuild the conversation');
  assert.equal(harness.calls.rows.length, 0, 'an unmounted row must not touch the DOM');
  assert.equal(spy.setBlocks, 0);
  assert.equal(spy.updateBlock, 1);
  assert.equal(scroller.scrollTop, 1000, 'offscreen delta must not move the scroll position');
  assert.equal(harness.calls.updateScrollBottom, 1);
  assert.equal(harness.calls.updateFind.length, 0);
  assert.equal(harness.calls.updateTurnRailActive, 0);
  assert.equal(harness.calls.measure, 0);
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello world');
  const part = fixture.block.parts.find(candidate => candidate.kind === 'assistant');
  assert.equal(part.item.text, 'hello world', 'remount reads the accumulated text from the plan');
  assert.equal(fixture.plan.version, 8);
  assert.ok(win.totalHeight() > beforeTotal, 'window layout must pick up the grown estimate');
  assert.deepEqual(win.anchor, anchorBefore);
  assert.equal(win.layout(400).scrollTop, 1000, 'anchor keeps the reader position while the tail grows');
  assert.equal(scans.blocks, 0);
  assert.equal(scans.entries, 0);
});

test('offscreen renderStreamingMessage refreshes an open find index without remounting the tail', () => {
  const fixture = streamingPlan();
  fixture.block.estimate = estimateBlock(fixture.block);
  const others = Array.from({ length: 30 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow([...others, fixture.block], { following: true });
  win.layout(400);
  win.handleScroll(1000, 400);
  const harness = createStreamingRenderer({
    state: renderedState('hello world'), fixture, win, rowMounted: false, findOpen: true,
  });

  harness.renderer.renderStreamingMessage();

  assert.equal(harness.calls.renderConversation, 0);
  assert.deepEqual(harness.calls.updateFind, [[false]]);
  assert.equal(harness.deps.transcriptFindCache, null);
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello world');
});

test('renderStreamingMessage falls back to the full render when the plan or message does not match', () => {
  const cases = [
    ['missing plan', () => ({ fixture: null, state: renderedState('hello world') })],
    ['plan belongs to another owner', () => ({
      fixture: streamingPlan({ planOwner: transcriptOwnerKey('source-old', 's1') }),
      state: renderedState('hello world'),
    })],
    ['message not projected yet', () => ({ fixture: streamingPlan(), state: renderedState('fresh', 'a-new') })],
    ['text replaced instead of extended', () => ({ fixture: streamingPlan(), state: renderedState('rewritten') })],
    ['notice-shaped streaming message', () => {
      const state = renderedState('hello world');
      state.messages.at(-1).kind = 'runtime_notice';
      return { fixture: streamingPlan(), state };
    }],
    ['final-classified projected item', () => {
      const fixture = streamingPlan();
      fixture.part.item.kind = 'final';
      return { fixture, state: renderedState('hello world') };
    }],
  ];

  for (const [name, prepare] of cases) {
    const { fixture, state } = prepare();
    const harness = createStreamingRenderer({ state, fixture });
    const entry = fixture?.entryByKey.get('message:a1');
    const before = fixture ? { part: fixture.part.item, text: entry.text, version: fixture.plan.version } : null;
    harness.renderer.renderStreamingMessage();
    assert.equal(harness.calls.renderConversation, 1, `${name} must fall back to the full conversation render`);
    assert.equal(harness.calls.rows.length, 0, `${name} must not paint a derived row`);
    if (fixture) {
      assert.equal(fixture.part.item, before.part, `${name} must leave the stale plan untouched`);
      assert.equal(entry.text, before.text, `${name} must leave the stale find entry untouched`);
      assert.equal(fixture.plan.version, before.version, `${name} must not bump the stale plan version`);
    }
  }
});

test('renderStreamingMessage falls back when the transcript window dropped the streaming block', () => {
  const fixture = streamingPlan();
  fixture.block.estimate = estimateBlock(fixture.block);
  const others = Array.from({ length: 30 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow(others, { following: true });
  win.layout(400);
  win.handleScroll(1000, 400);
  const spy = spyWindow(win);
  const scroller = { scrollTop: 1000, scrollHeight: 4000, clientHeight: 800 };
  const harness = createStreamingRenderer({
    state: renderedState('hello world'), fixture, win, rowMounted: false, scroller,
  });

  harness.renderer.renderStreamingMessage();

  assert.equal(spy.updateBlock, 1);
  assert.equal(spy.setBlocks, 0);
  assert.equal(harness.calls.renderConversation, 1, 'a stale window block list must fall back to a full render');
  assert.equal(harness.calls.rows.length, 0);
  assert.equal(scroller.scrollTop, 1000);
  assert.equal(fixture.part.item.text, 'hello', 'a rejected window update must not mutate the plan');
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello');
  assert.equal(fixture.plan.version, 7);
});

test('renderStreamingMessage falls back without mutation when the row is missing under follow or without a window', () => {
  const fixture = streamingPlan();
  fixture.block.estimate = estimateBlock(fixture.block);
  const others = Array.from({ length: 30 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow([...others, fixture.block], { following: true });
  win.layout(400);
  const spy = spyWindow(win);
  const harness = createStreamingRenderer({
    state: renderedState('hello world'), fixture, win, rowMounted: false,
  });

  harness.renderer.renderStreamingMessage();

  assert.equal(harness.calls.renderConversation, 1, 'a missing row under follow must fall back to mount the tail');
  assert.equal(harness.calls.rows.length, 0);
  assert.equal(spy.updateBlock, 0, 'follow fallback must not touch the window');
  assert.equal(spy.setBlocks, 0);
  assert.equal(fixture.part.item.text, 'hello', 'follow fallback must not mutate the plan first');
  assert.equal(fixture.entryByKey.get('message:a1').text, 'hello');

  const second = streamingPlan();
  const noWindow = createStreamingRenderer({
    state: renderedState('hello world'), fixture: second, win: null, rowMounted: false,
  });
  noWindow.renderer.renderStreamingMessage();
  assert.equal(noWindow.calls.renderConversation, 1, 'a missing row without a window must fall back');
  assert.equal(second.part.item.text, 'hello');
  assert.equal(second.plan.version, 7);
});

test('streaming paint section avoids full projection and full window block sync', () => {
  const { section } = loadStreamingRenderer();
  assert.ok(section.includes('updateStreamingPlanItem('), 'streaming path must use the incremental plan update');
  assert.ok(section.includes('renderConversation()'), 'mismatch must fall back to the full conversation render');
  assert.ok(!section.includes('conversationItems'), 'streaming path must not reproject the full history');
  assert.ok(!section.includes('setBlocks'), 'streaming path must not resync the whole block list');
  assert.ok(!/import\s*\{[^}]*conversationItems/.test(eventsSource), 'renderer-events must not import conversationItems');
});

test('buildTranscriptPlan indexes find entries by key for streaming updates', () => {
  const plan = sourceSlice(conversationSource, 'function buildTranscriptPlan', 'function transcriptSpeakerNode');
  assert.ok(plan.includes('const entryByKey = new Map();'), 'buildTranscriptPlan must index entries by key');
  assert.ok(plan.includes('entryByKey.set(key, entry);'), 'addEntry must register each entry key');
  assert.ok(plan.includes('entryByKey,'), 'the returned plan must expose entryByKey');
  assert.ok(plan.includes('const turnEntryByKey = new Map();'), 'buildTranscriptPlan must index turn previews by turn key');
  assert.ok(plan.includes('turnEntryByKey.set(block.key, turnEntry);'), 'each turn preview must be registered');
  assert.ok(plan.includes('turnEntryByKey,'), 'the returned plan must expose turnEntryByKey');
});

function withTurnEntry(fixture, entryOverrides = {}) {
  const baseKey = fixture.block.key;
  const entry = {
    id: 'u1', question: 'question', finalText: '', narrationText: fixture.part.item.text,
    blockKey: baseKey, ...entryOverrides,
  };
  fixture.plan.turnEntries = [entry];
  fixture.plan.turnEntryByKey = new Map([[entry.blockKey, entry]]);
  return entry;
}

function chunkedStreamingPlan() {
  const fixture = streamingPlan();
  const baseKey = 'turn:u1';
  const chunkKey = 'turn:u1:c:message:a1';
  fixture.block.key = chunkKey;
  fixture.block.turnKey = baseKey;
  fixture.plan.blockByKey = new Map([[chunkKey, fixture.block]]);
  fixture.plan.messageBlock = new Map([['u1', baseKey], ['a1', chunkKey]]);
  fixture.entryByKey.get('message:u1').blockKey = baseKey;
  fixture.entryByKey.get('message:a1').blockKey = chunkKey;
  const turnEntry = {
    id: 'u1', question: 'question', finalText: '', narrationText: 'hello', blockKey: baseKey,
  };
  fixture.plan.turnEntries = [turnEntry];
  fixture.plan.turnEntryByKey = new Map([[baseKey, turnEntry]]);
  return { fixture, turnEntry };
}

test('updateStreamingPlanItem syncs the owning turn preview entry without scanning turns', () => {
  const fixture = streamingPlan();
  const turnEntry = withTurnEntry(fixture);
  const notified = [];
  fixture.plan.onTurnEntryUpdated = entry => notified.push(entry);
  const scans = countPlanScans(fixture.plan);
  const updated = updateStreamingPlanItem({
    plan: fixture.plan, owner, messageId: 'a1', message: assistantMessage({ text: 'hello world' }),
    estimateBlock, window: null,
  });
  assert.ok(updated);
  assert.equal(turnEntry.narrationText, 'hello world', 'turn preview narration must follow the stream');
  assert.equal(turnEntry.finalText, '');
  assert.deepEqual(notified, [turnEntry], 'the turn rail preview is notified once');
  assert.equal(fixture.plan.version, 7, 'the helper leaves version bookkeeping to the caller');
  assert.equal(scans.turnEntries, 0, 'incremental preview sync must not iterate every turn');
  assert.equal(scans.blocks, 0);
  assert.equal(scans.entries, 0);

  const chunked = chunkedStreamingPlan();
  const chunkNotified = [];
  chunked.fixture.plan.onTurnEntryUpdated = entry => chunkNotified.push(entry);
  const chunkScans = countPlanScans(chunked.fixture.plan);
  const chunkItem = updateStreamingPlanItem({
    plan: chunked.fixture.plan, owner, messageId: 'a1', message: assistantMessage({ text: 'hello world' }),
    estimateBlock, window: null,
  });
  assert.ok(chunkItem, 'a continuation chunk resolves its turn preview through turnKey');
  assert.equal(chunked.turnEntry.narrationText, 'hello world');
  assert.deepEqual(chunkNotified, [chunked.turnEntry]);
  assert.equal(chunkScans.turnEntries, 0);
});

test('updateStreamingPlanItem rejects terminal, mismatched or replaced turn projections without mutation', () => {
  for (const [name, mutate] of [
    ['terminal item', fixture => { fixture.part.item.terminal = { status: 'answered' }; }],
    ['final-classified item', fixture => { fixture.part.item.kind = 'final'; }],
    ['missing turn index', fixture => { delete fixture.plan.turnEntryByKey; }],
    ['turn entry missing', fixture => { fixture.plan.turnEntryByKey = new Map(); }],
    ['turn entry block drift', fixture => { fixture.plan.turnEntryByKey.get('turn:u1').blockKey = 'turn:other'; }],
  ]) {
    const fixture = streamingPlan();
    const turnEntry = withTurnEntry(fixture);
    let notified = 0;
    fixture.plan.onTurnEntryUpdated = () => { notified += 1; };
    mutate(fixture);
    const result = updateStreamingPlanItem({
      plan: fixture.plan, owner, messageId: 'a1', message: assistantMessage({ text: 'hello world' }),
      estimateBlock, window: null,
    });
    assert.equal(result, null, `${name} must fall back to the full projection`);
    assert.equal(turnEntry.narrationText, 'hello', `${name} must leave the turn preview untouched`);
    assert.equal(notified, 0, `${name} must not notify the turn rail`);
  }
});

function loadTranscriptPlanBuilder() {
  const section = sourceSlice(conversationSource, 'function transcriptBlockKeyForItem', 'function transcriptSpeakerNode');
  return new Function(
    'deps', 'composerCommandSpan', 'botNotice', 'displaySideMessage', 'botMessageText', 'compactionBody', 'presentedFiles', 'taskDisplayStatus',
    `${section}\nreturn buildTranscriptPlan;`,
  )(
    {
      botNav: { active: () => null, owner: () => false, isBotSession: () => false, messages: () => [], memberName: () => '' },
      current: { session: { id: 's1' } },
      commandCatalog: () => [],
      sideMode: false,
      botLocale: () => 'zh',
      currentGoalStatus: () => null,
      agentDrilldown: null,
      stateSyncing: false,
      modelRetry: null,
    },
    () => null, () => null, text => text, text => text, text => text, () => [], taskDisplayStatus,
  );
}

const buildFullTranscriptPlan = loadTranscriptPlanBuilder();

test('one process disclosure spans continuation blocks without losing find entries or the final answer', () => {
  const question = { kind: 'user', message: { id: 'q', text: 'Question' } };
  const narration = Array.from({ length: 70 }, (_, i) => ({
    kind: 'narration', message: { id: 'n' + i }, text: 'Step ' + i,
  }));
  const operation = { kind: 'execution', execution: { id: 'group', tools: ['a', 'b'], failed: 1 } };
  const final = { kind: 'final', message: { id: 'answer' }, text: 'Answer' };
  const items = [question, ...narration, operation, final];
  const process = { key: 'answer', label: '用时 35 秒', failed: 1 };
  const processes = new Map([...narration, operation].map(item => [item, process]));
  const state = { session: { id: 's1' }, status: 'idle' };
  const compact = buildFullTranscriptPlan(state, false, items, [], processes);
  assert.deepEqual(compact.blocks.flatMap(block => block.parts.map(part => part.kind)), ['user', 'process', 'assistant']);
  assert.equal(compact.blocks[0].parts.at(-1).item, final);
  assert.equal(compact.turnEntries[0].finalText, 'Answer');
  assert.equal(compact.entryByKey.get('message:n69').text, 'Step 69');
  assert.equal(compact.hiddenProcesses.get('message:n69'), process.key);
  const expanded = buildFullTranscriptPlan(state, false, items, [], processes, new Set([process.key]));
  assert.ok(expanded.blocks.length > 1);
  const parts = expanded.blocks.flatMap(block => block.parts);
  assert.equal(parts.filter(part => part.kind === 'process').length, 1);
  assert.deepEqual(parts.filter(part => part.kind !== 'process').map(part => part.item), items);
  assert.equal(expanded.hiddenProcesses.size, 0);
  assert.notEqual(expanded.entryByKey.get('message:n69').blockKey, compact.entryByKey.get('message:n69').blockKey);
});

function fullTranscriptPlan(messages, streamingMessageId) {
  const state = {
    session: { id: 's1' }, messages, tools: [], approvals: [], status: 'running',
    streamingMessageId, turnTerminals: [], turnErrors: [], reviews: [], thoughts: [],
  };
  const items = conversationItems(state);
  const trailing = [];
  while (items.at(-1)?.kind === 'live_thought') trailing.unshift(items.pop());
  const plan = buildFullTranscriptPlan(state, false, items, trailing);
  plan.owner = owner;
  return plan;
}

test('incremental turn preview sync matches a full buildTranscriptPlan projection', () => {
  const user = { id: 'u1', role: 'user', text: 'question', seq: 0 };
  const assistant = { id: 'a1', role: 'assistant', text: 'hello', seq: 1 };
  const initial = fullTranscriptPlan([user, assistant], 'a1');
  assert.equal(initial.turnEntries.length, 1);
  assert.equal(initial.turnEntries[0].narrationText, 'hello');
  assert.equal(initial.turnEntryByKey.get('turn:u1'), initial.turnEntries[0]);
  const grown = { ...assistant, text: 'hello world **more**' };
  const item = updateStreamingPlanItem({
    plan: initial, owner, messageId: 'a1', message: grown, estimateBlock, window: null,
  });
  assert.ok(item);
  const full = fullTranscriptPlan([user, grown], 'a1');
  assert.deepEqual(initial.turnEntries, full.turnEntries, 'turn previews must match the full projection');
  assert.equal(initial.entryByKey.get('message:a1').text, full.entryByKey.get('message:a1').text);

  // A chunked turn keeps one base turnKey across continuation blocks.
  const messages = [user];
  for (let index = 1; index <= 25; index += 1) {
    messages.push({ id: `a${index}`, role: 'assistant', text: `part ${index}`, seq: index });
  }
  const chunkInitial = fullTranscriptPlan(messages, 'a25');
  const chunkKey = chunkInitial.messageBlock.get('a25');
  assert.notEqual(chunkKey, 'turn:u1', 'the live message must sit in a continuation chunk');
  assert.equal(chunkInitial.blockByKey.get(chunkKey).turnKey, 'turn:u1');
  const grownMessages = messages.map(message => message.id === 'a25' ? { ...message, text: 'part 25 grown' } : message);
  const chunkItem = updateStreamingPlanItem({
    plan: chunkInitial, owner, messageId: 'a25', message: grownMessages.at(-1), estimateBlock, window: null,
  });
  assert.ok(chunkItem, 'a chunked streaming update must resolve the base turn preview');
  const chunkFull = fullTranscriptPlan(grownMessages, 'a25');
  assert.deepEqual(chunkInitial.turnEntries, chunkFull.turnEntries);
  assert.equal(chunkInitial.turnEntries[0].narrationText, 'part 25 grown');

  // History replacement produces a new projection; the old stream must not
  // rewrite its preview and falls back instead.
  const replaced = fullTranscriptPlan([user, { ...assistant, text: 'replaced history' }], 'a1');
  const rejected = updateStreamingPlanItem({
    plan: replaced, owner, messageId: 'a1', message: grown, estimateBlock, window: null,
  });
  assert.equal(rejected, null);
  assert.equal(replaced.turnEntries[0].narrationText, 'replaced history');
});

test('measured offscreen streaming growth keeps the anchor, re-estimates height and remounts', () => {
  const fixture = streamingPlan();
  const turnEntry = withTurnEntry(fixture);
  const notified = [];
  fixture.plan.onTurnEntryUpdated = entry => notified.push(entry);
  fixture.block.estimate = estimateBlock(fixture.block);
  const others = Array.from({ length: 30 }, (_, index) => ({ key: `b${index}`, estimate: 100, rows: 2 }));
  const win = makeWindow([...others, fixture.block], { following: true });
  // Real DOM measurements exist from when the shorter row was mounted.
  win.measure('turn:u1', 180);
  win.measure('b5', 140);
  win.layout(400);
  win.handleScroll(1000, 400);
  assert.equal(win.following, false);
  const measuredLayout = win.layout(400);
  assert.equal(win.blockHeight('turn:u1'), 180);
  assert.equal(measuredLayout.scrollTop, 1000);
  const totalMeasured = win.totalHeight();
  const anchorBefore = { ...win.anchor };

  const grown = assistantMessage({
    text: 'hello world with a much longer streaming narration body '.repeat(4),
  });
  const scroller = { scrollTop: 1000, scrollHeight: 4000, clientHeight: 800 };
  const harness = createStreamingRenderer({
    state: {
      streamingMessageId: 'a1',
      messages: [{ id: 'u1', role: 'user', text: 'question', seq: 0 }, grown],
    },
    fixture, win, rowMounted: false, scroller,
  });
  harness.renderer.renderStreamingMessage();

  assert.equal(harness.calls.renderConversation, 0);
  assert.equal(harness.calls.rows.length, 0, 'the offscreen row is not touched');
  assert.equal(scroller.scrollTop, 1000, 'offscreen growth never moves the scroll position');
  assert.equal(
    win.blockHeight('turn:u1'), estimateBlock(fixture.block),
    'the stale measured height is locally invalidated and re-estimated',
  );
  assert.ok(win.totalHeight() > totalMeasured, 'the grown tail raises the estimated total height');
  const layout = win.layout(400);
  assert.equal(layout.scrollTop, 1000, 'the anchored reader position is preserved');
  assert.deepEqual(win.anchor, anchorBefore);
  assert.equal(win.blockHeight('b5'), 140, 'other measured blocks keep their heights');
  assert.equal(fixture.part.item.text, grown.text, 'remount paints the accumulated text from the plan');
  assert.equal(turnEntry.narrationText, grown.text);
  assert.deepEqual(notified, [turnEntry]);

  // Remount at the tail: the grown block is mounted and a fresh DOM
  // measurement replaces the estimate.
  win.handleScroll(win.totalHeight() - 400, 400);
  assert.equal(win.following, true);
  const tailLayout = win.layout(400);
  assert.ok(tailLayout.blockKeys.includes('turn:u1'), 'the remounted window includes the streaming block');
  assert.equal(win.measure('turn:u1', 420), true);
  assert.equal(win.blockHeight('turn:u1'), 420, 'the remounted block uses its fresh measurement');
});

test('turn rail previews refresh incrementally for the changed turn only', () => {
  const section = sourceSlice(memorySource, 'let turnRailSignature', 'function setActiveTurnRail');
  const build = new Function(
    'deps',
    `${section}\nreturn { syncTurnRailPreview, hideTurnRail, setTurns: value => { turnRailTurns = value; }, getTurns: () => turnRailTurns };`,
  );
  const reply = { textContent: '', hidden: true };
  const preview = {
    dataset: { turnIndex: '1' },
    querySelector: selector => (selector === '.turn-rail-preview-reply' ? reply : null),
  };
  const rail = { hidden: false, querySelector: selector => (selector === '.turn-rail-preview' ? preview : null) };
  const api = build({ $: id => (id === 'turn-rail' ? rail : null) });
  api.setTurns([
    { id: 'u1', blockKey: 'turn:u1', question: 'first', reply: 'old first' },
    { id: 'u2', blockKey: 'turn:u2', question: 'second', reply: 'first' },
  ]);
  api.syncTurnRailPreview({ id: 'u2', blockKey: 'turn:u2', finalText: '', narrationText: 'hello **world**' });
  assert.equal(api.getTurns()[1].reply, 'hello world');
  assert.equal(api.getTurns()[0].reply, 'old first', 'other turns stay untouched');
  assert.equal(reply.textContent, 'hello world', 'the visible preview of that turn updates in place');
  assert.equal(reply.hidden, false);

  api.syncTurnRailPreview({ id: 'u1', blockKey: 'turn:u1', finalText: '', narrationText: 'updated first' });
  assert.equal(api.getTurns()[0].reply, 'updated first');
  assert.equal(reply.textContent, 'hello world', 'a preview showing another turn is not rewritten');

  api.syncTurnRailPreview({ id: 'u2', blockKey: 'turn:u2', finalText: 'final answer', narrationText: 'later narration' });
  assert.equal(api.getTurns()[1].reply, 'final answer', 'a terminal final text keeps precedence over narration');
  assert.equal(reply.textContent, 'final answer');

  api.hideTurnRail();
  assert.equal(preview.dataset.turnIndex, undefined);
});

test('renderer wiring carries MCP source binding and incremental turn preview hooks', () => {
  assert.ok(conversationSource.includes('plan.onTurnEntryUpdated = deps.syncTurnRailPreview'));
  assert.ok(conversationSource.includes('function refreshMountedToolTitles'));
  assert.ok(memorySource.includes('syncTurnRailPreview,'));
  assert.ok(rendererSource.includes("'currentSource', 'editorField'"), 'mcpModule must receive the live source');
  assert.ok(rendererSource.includes("'refreshMountedToolTitles', 'renderSettings'"));
  assert.ok(!rendererSource.includes('mcpConnectionRecovered'), 'reconnect must not add a background MCP catalog query');
});
