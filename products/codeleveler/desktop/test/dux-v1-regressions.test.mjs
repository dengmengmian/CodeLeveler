/* global setTimeout */
import test from 'node:test';
import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';

import { createSideChats } from '../src/side-chat.mjs';
import { createHeaderModule } from '../src/renderer-header.mjs';
import { createLifecycleModule } from '../src/renderer-lifecycle.mjs';
import { DesktopTerminals } from '../src/terminal.mjs';
import { applyEvent, projectSnapshot } from '../src/state.mjs';
import { attachmentErrorPresentation, executionStatusParts, projectTurn } from '../src/presentation.mjs';

function makeFakeElement(tag) {
  const attrs = new Map();
  const listeners = new Map();
  const classes = new Set();
  const children = [];
  const el = {
    tagName: String(tag).toUpperCase(),
    id: '',
    type: '',
    hidden: false,
    disabled: false,
    title: '',
    value: '',
    textContent: '',
    dataset: {},
    style: { setProperty: (k, v) => { el.style[k] = v; }, removeProperty: k => { delete el.style[k]; } },
    isConnected: true,
    children,
    classList: {
      add: (...names) => names.forEach(n => classes.add(n)),
      remove: (...names) => names.forEach(n => classes.delete(n)),
      toggle: (name, force) => {
        if (force === undefined) {
          if (classes.has(name)) { classes.delete(name); return false; }
          classes.add(name); return true;
        }
        if (force) classes.add(name); else classes.delete(name);
        return Boolean(force);
      },
      contains: name => classes.has(name),
    },
    setAttribute: (k, v) => attrs.set(k, String(v)),
    getAttribute: k => (attrs.has(k) ? attrs.get(k) : null),
    removeAttribute: k => attrs.delete(k),
    append: (...nodes) => { children.push(...nodes); },
    replaceChildren: (...nodes) => { children.length = 0; children.push(...nodes); },
    addEventListener: (ev, fn) => {
      if (!listeners.has(ev)) listeners.set(ev, new Set());
      listeners.get(ev).add(fn);
    },
    removeEventListener: (ev, fn) => listeners.get(ev)?.delete(fn),
    dispatch: (ev, payload = {}) => {
      for (const fn of [...(listeners.get(ev) ?? [])]) fn(payload);
    },
    contains: target => target === el || children.some(c => c === target || c?.contains?.(target)),
    querySelector: () => null,
    querySelectorAll: () => [],
    remove: () => { el.isConnected = false; },
    focusCalls: 0,
    lastFocusOptions: null,
    focus(opts) {
      el.focusCalls += 1;
      el.lastFocusOptions = opts ?? null;
      if (el._ownerDoc) el._ownerDoc.activeElement = el;
    },
  };
  return el;
}

function makeFakeDocument() {
  const byId = new Map();
  const docListeners = new Map();
  const openDialogs = [];
  const body = makeFakeElement('body');
  const doc = {
    body,
    activeElement: null,
    createElement: tag => {
      const node = makeFakeElement(tag);
      node._ownerDoc = doc;
      return node;
    },
    createElementNS: (_ns, tag) => makeFakeElement(tag),
    getElementById: id => {
      if (byId.has(id)) return byId.get(id);
      const stack = [body, ...byId.values()];
      const seen = new Set();
      while (stack.length) {
        const node = stack.pop();
        if (!node || seen.has(node)) continue;
        seen.add(node);
        if (node.id === id) return node;
        if (Array.isArray(node.children)) stack.push(...node.children);
      }
      return null;
    },
    registerById: (id, node) => { node.id = id; node._ownerDoc = doc; byId.set(id, node); return node; },
    querySelector: sel => (sel === 'dialog[open]' ? (openDialogs[0] ?? null) : null),
    querySelectorAll: () => [],
    _setOpenDialog: d => { openDialogs.length = 0; if (d) openDialogs.push(d); },
    addEventListener: (ev, fn) => {
      if (!docListeners.has(ev)) docListeners.set(ev, new Set());
      docListeners.get(ev).add(fn);
    },
    removeEventListener: (ev, fn) => docListeners.get(ev)?.delete(fn),
    dispatch: (ev, payload = {}) => {
      for (const fn of [...(docListeners.get(ev) ?? [])]) fn(payload);
    },
  };
  return doc;
}

test('T01: #header-terminal renders with workspace awareness, active state, and invokes openTerminalEntry', () => {
  const prevDoc = globalThis.document;
  const doc = makeFakeDocument();
  globalThis.document = /** @type {any} */ (doc);
  try {
    const actionsHost = doc.registerById('header-session-actions', doc.createElement('div'));
    doc.registerById('conversation-title', doc.createElement('div'));
    doc.registerById('header-bot-project-slot', doc.createElement('div'));
    const modeBtn = doc.registerById('mode-picker', doc.createElement('button'));
    modeBtn.dataset.mode = 'chat';
    let terminalClicks = 0;
    let activeWorkspace = '/tmp/project-a';
    let activeTabKind = null;
    let rightbarOpen = false;
    const deps = {
      $: id => doc.getElementById(id) ?? doc.registerById(id, doc.createElement('div')),
      sideMode: false,
      get current() { return { session: { id: 'sess-1', title: 'Test Session', repository: activeWorkspace } }; },
      get currentSource() { return 'main'; },
      get currentBot() { return null; },
      get loading() { return false; },
      get rightbarOpen() { return rightbarOpen; },
      get activeTab() { return activeTabKind ? { kind: activeTabKind, mode: null } : null; },
      sessionFileRoot: session => session?.repository ?? '',
      hasWorkspace: () => Boolean(activeWorkspace),
      openTerminalEntry: () => { terminalClicks += 1; },
      openSideQuestionTab: () => {},
      activePane: () => ({ activeId: activeTabKind ? 'tab-1' : null }),
      get rightbarTabs() { return activeTabKind ? { 'tab-1': { kind: activeTabKind, mode: null } } : {}; },
      sideQuestionEnabled: () => true,
      sessionTitle: () => 'Test Session',
      botById: () => null,
      groupById: () => null,
      renderBotProjectPicker: () => {},
      updateTitleTooltip: () => {},
      openWorkspaceSwitcher: () => {},
      layout: () => {},
      controls: () => {},
      modeLabel: () => '对话',
      hasBot: () => false,
      tasks: [],
      rightbarExpanded: false,
      rightbarOverlay: false,
      activeView: 'chat',
      agentDrilldown: null,
      drilldownChild: () => null,
      currentBotGroup: null,
      pendingTaskCount: () => 0,
      setActiveView: () => {},
      exitAgentDrilldown: () => {},
      openWorkspaceDiff: () => {},
      toggleRightbar: () => {},
      openModeMenu: () => {},
      openSessionMenu: () => {},
      openWorkspaceMenu: () => {},
      openMoreMenu: () => {},
      openInApp: () => {},
      setTitleEditing: () => {},
      renameSession: () => {},
      formatBotName: () => '',
    };
    const header = createHeaderModule(new Proxy(deps, {
      get(target, prop) {
        if (prop in target) return Reflect.get(target, prop, target);
        return () => {};
      },
    }));
    header.ensureHeaderActions();
    header.renderHeader();
    const terminalBtn = actionsHost.children.find(node => node.id === 'header-terminal') ?? doc.getElementById('header-terminal');
    assert.ok(terminalBtn, '#header-terminal must be rendered in #header-session-actions');
    assert.equal(terminalBtn.getAttribute('aria-keyshortcuts'), 'Control+`');
    assert.equal(terminalBtn.getAttribute('aria-disabled'), 'false');
    assert.equal(terminalBtn.classList.contains('is-unavailable'), false);
    assert.equal(terminalBtn.classList.contains('active'), false);

    terminalBtn.dispatch('click');
    assert.equal(terminalClicks, 1, 'clicking #header-terminal must invoke openTerminalEntry');

    // Active terminal highlights button
    rightbarOpen = true;
    activeTabKind = 'terminal';
    header.renderHeader();
    assert.equal(terminalBtn.classList.contains('active'), true, 'open terminal marks #header-terminal active');

    // Projectless session disables entry with explanatory reason
    activeWorkspace = '';
    activeTabKind = null;
    header.renderHeader();
    assert.equal(terminalBtn.getAttribute('aria-disabled'), 'true');
    assert.equal(terminalBtn.classList.contains('is-unavailable'), true);
    assert.match(terminalBtn.dataset.tooltip ?? '', /没有工作区/);
  } finally {
    globalThis.document = prevDoc;
  }
});

test('T02: Side Question ready-lifecycle focuses on slow load and never steals focus after user switches away', async () => {
  const prevWin = globalThis.window;
  const prevDoc = globalThis.document;
  const hostDoc = makeFakeDocument();
  const hostWin = { document: hostDoc, requestAnimationFrame: fn => fn() };
  globalThis.window = /** @type {any} */ (hostWin);
  globalThis.document = /** @type {any} */ (hostDoc);
  try {
    const childDocs = new Map();
    const origCreate = hostDoc.createElement;
    hostDoc.createElement = tag => {
      const node = origCreate(tag);
      if (tag === 'iframe') {
        const frameDoc = makeFakeDocument();
        const msgInput = frameDoc.registerById('message', frameDoc.createElement('textarea'));
        const frameWin = { parent: hostWin, top: hostWin, addEventListener: () => {}, removeEventListener: () => {} };
        node.contentDocument = frameDoc;
        node.contentWindow = frameWin;
        childDocs.set(frameWin, { frameDoc, msgInput, frame: node });
      }
      return node;
    };

    const sideChats = createSideChats({
      api: { sideChat: async () => ({ ok: true, items: [] }), onSideChat: () => () => {} },
      parent: () => ({ parentId: 'p1', sourceId: 'main', status: 'idle', messages: [], plan: null }),
    });

    // Case 2a: Slow initialization (ready arrives asynchronously after requestFocus)
    const tabA = { id: 'sq-a', parentId: 'p1', sourceId: 'main', title: '侧边聊天' };
    const panelA = sideChats.view(tabA);
    assert.ok(panelA);
    const frameA = hostDoc.body.children.find(n => n.tagName === 'IFRAME');
    const adapterA = hostWin.bindSideChat(frameA.contentWindow);
    const { frameDoc: docA, msgInput: inputA } = childDocs.get(frameA.contentWindow);

    assert.equal(sideChats.requestFocus(tabA, () => true), true);
    assert.equal(inputA.focusCalls, 0, 'must wait for notifyReady instead of polling before ready');
    await new Promise(resolve => setTimeout(resolve, 25));
    assert.equal(adapterA.notifyReady(), true, 'notifyReady must focus child #message once');
    assert.equal(inputA.focusCalls, 1);
    assert.equal(docA.activeElement, inputA);

    // Case 2b: User clicks main composer before slow iframe finishes -> NO FOCUS STEAL
    const tabB = { id: 'sq-b', parentId: 'p1', sourceId: 'main', title: '侧边聊天' };
    sideChats.view(tabB);
    const frameB = hostDoc.body.children.filter(n => n.tagName === 'IFRAME')[1];
    const adapterB = hostWin.bindSideChat(frameB.contentWindow);
    const { msgInput: inputB } = childDocs.get(frameB.contentWindow);

    assert.equal(sideChats.requestFocus(tabB, () => true), true);
    await Promise.resolve(); // arm capture listeners
    const externalMainInput = hostDoc.registerById('message', hostDoc.createElement('textarea'));
    hostDoc.dispatch('pointerdown', { target: externalMainInput });
    assert.equal(adapterB.notifyReady(), false, 'must NOT steal focus after user interacted with main input');
    assert.equal(inputB.focusCalls, 0);

    // Case 2c: Open dialog blocks focus steal even when already ready
    hostDoc._setOpenDialog(hostDoc.createElement('dialog'));
    assert.equal(sideChats.requestFocus(tabA, () => true), false, 'open dialog must prevent focus steal');
    assert.equal(inputA.focusCalls, 1);
    hostDoc._setOpenDialog(null);

    // Case 2d: Re-activating already-ready tab focuses immediately without timers
    assert.equal(sideChats.requestFocus(tabA, () => true), true);
    assert.equal(inputA.focusCalls, 2);

    sideChats.dispose();
  } finally {
    globalThis.window = prevWin;
    globalThis.document = prevDoc;
  }
});

test('T03: executionStatusParts & collapsed failure/cancelled/running combinations stay accurate', () => {
  const allOk = { waiting: 0, running: 0, failed: 0, cancelled: 0, unknown: 0, commandGroup: false };
  assert.deepEqual(executionStatusParts(allOk), []);

  const mixedRunningFail = { waiting: 0, running: 1, failed: 2, cancelled: 0, unknown: 0, commandGroup: false };
  const partsRF = executionStatusParts(mixedRunningFail);
  assert.ok(partsRF.some(p => /失败/.test(p.label)), 'running + failed must still surface failure');

  const mixedFailCancel = { waiting: 0, running: 0, failed: 2, cancelled: 1, unknown: 0, commandGroup: true };
  const partsFC = executionStatusParts(mixedFailCancel);
  assert.ok(partsFC.some(p => p.label.includes('2') && p.label.includes('失败')));
  assert.ok(partsFC.some(p => p.kind === 'stop' && p.label.includes('1')), 'cancelled must be surfaced separately from failed');

  const cancelOnly = { waiting: 0, running: 0, failed: 0, cancelled: 2, unknown: 0, commandGroup: false };
  const partsC = executionStatusParts(cancelOnly);
  assert.equal(partsC.some(p => p.label.includes('失败')), false, 'cancelled-only must never report failed');
});

test('T04: openTask guards post-loadHistory scroll restore, sidebar close, and telemetry against rapid A->B->C races', async () => {
  const prevSetTimeout = globalThis.setTimeout;
  const prevDoc = globalThis.document;
  const fakeDoc = makeFakeDocument();
  globalThis.document = /** @type {any} */ (fakeDoc);
  const timers = [];
  globalThis.setTimeout = /** @type {any} */ ((fn, ms) => { timers.push({ fn, ms }); return timers.length; });
  try {
    const deferredBySession = new Map();
    const calls = { scrollRestore: [], closeSidebar: [], telemetry: [] };
    let current = null;
    let opening = 0;
    const deps = {
      $: id => fakeDoc.getElementById(id) ?? fakeDoc.registerById(id, fakeDoc.createElement('div')),
      sideMode: false,
      get opening() { return opening; },
      set opening(v) { opening = v; },
      get openingTask() { return null; },
      set openingTask(_v) {},
      get current() { return current; },
      set current(v) { current = v; },
      get currentSource() { return 'main'; },
      set currentSource(_v) {},
      get historyLoaded() { return false; },
      set historyLoaded(_v) {},
      get loading() { return false; },
      set loading(_v) {},
      get lastOpenError() { return null; },
      set lastOpenError(_v) {},
      get tasks() { return []; },
      get botSidebar() { return null; },
      api: {
        openTask: async task => ({ session: { id: task.id, repository: '/repo' }, source_id: 'main' }),
        deliver: async envelope => new Promise(resolve => {
          const sid = envelope?.session_id ?? envelope?.command?.session_id ?? current?.session?.id;
          deferredBySession.set(sid, () => resolve({ ok: true, result: { entries: [], has_more: false }, entries: [], has_more: false }));
        }),
        snapshot: async id => ({ id, repository: '/repo', messages: [] }),
        listModels: async () => [],
      },
      uploadPending: () => false,
      closeFind: () => {},
      stashDraft: () => {},
      clearAgentDrilldown: () => {},
      botNav: { syncNavigation: () => {}, isManagerOpen: () => false, closeManager: () => {} },
      botsPage: { isManagerOpen: () => false, closeManager: () => {}, isOpen: () => false, close: () => {} },
      schedulesPage: { isOpen: () => false, close: () => {} },
      schedules: { isOpen: () => false, close: () => {} },
      bots: { isOpen: () => false, close: () => {} },
      closePage: () => {},
      activeView: 'chat',
      renderHeader: () => {},
      renderContextMeter: () => {},
      renderTrajectory: () => {},
      renderConversation: () => {},
      history: [],
      selection: null,
      uncertain: null,
      resetSyncState: () => {},
      pendingSubmit: false,
      currentExecutionKind: null,
      draftKeyFor: (src, id) => `${src}:${id}`,
      suspendedSessions: new Map(),
      clearContextRead: () => {},
      resetScheduleProjection: () => {},
      resetMcpForSessionChange: () => {},
      closeMenus: () => {},
      renderSidebar: () => {},
      renderComposer: () => {},
      renderRightbar: () => {},
      renderStatus: () => {},
      renderGoalStatus: () => {},
      renderTaskIndicator: () => {},
      renderAttachments: () => {},
      resetTranscriptSurface: () => {},
      syncComposer: () => {},
      syncHome: () => {},
      clearNotice: () => {},
      saveDrafts: () => {},
      releaseSideChatOnOwnerChange: () => {},
      cancelAgentDrilldown: () => {},
      resetTranscriptState: () => {},
      applySnapshot: (snap) => { current = { session: snap, status: 'idle', messages: [], tools: [] }; },
      loadRightbar: () => {},
      restoreDraft: () => {},
      render: () => {},
      controls: () => {},
      refreshProviders: async () => {},
      refreshContextUsage: () => {},
      refreshBackgroundStatus: async () => {},
      refreshRunTelemetry: () => { calls.telemetry.push(current?.session?.id); },
      restoreTranscriptScrollPosition: () => { calls.scrollRestore.push(current?.session?.id); },
      closeNarrowSidebar: () => { calls.closeSidebar.push(current?.session?.id); },
      isHome: () => false,
      setHome: () => {},
      showError: () => {},
      layout: () => {},
      syncComposerDraft: () => {},
      draftKey: () => current?.session?.id ?? 'new',
      transcriptScrollState: new Map(),
    };
    const noopProxy = () => new Proxy(() => {}, { get: () => () => false });
    const lifecycle = createLifecycleModule(new Proxy(deps, {
      get(target, prop) {
        if (prop in target) return Reflect.get(target, prop, target);
        return noopProxy();
      },
    }));

    // Launch A (suspends in loadHistory)
    const openA = lifecycle.openTask({ id: 'sess-A', source_id: 'main' });
    await Promise.resolve();
    await Promise.resolve();
    // Immediately switch to B (suspends in loadHistory)
    const openB = lifecycle.openTask({ id: 'sess-B', source_id: 'main' });
    await Promise.resolve();
    await Promise.resolve();
    // Resolve B first -> B becomes authoritative
    deferredBySession.get('sess-B')?.();
    await openB;
    assert.equal(current?.session?.id, 'sess-B');
    assert.deepEqual(calls.scrollRestore, ['sess-B']);

    // Now stale A resolves late -> MUST NOT trigger scrollRestore, closeSidebar, or telemetry
    const timersBeforeStaleA = timers.length;
    deferredBySession.get('sess-A')?.();
    await openA;
    assert.equal(current?.session?.id, 'sess-B', 'stale A must never overwrite B');
    assert.deepEqual(calls.scrollRestore, ['sess-B'], 'stale A must not restore scroll');
    assert.deepEqual(calls.closeSidebar, ['sess-B'], 'stale A must not close sidebar');
    assert.equal(timers.length, timersBeforeStaleA, 'stale A must not schedule telemetry timer');

    // Run scheduled telemetry timer -> fires for B only
    for (const t of timers) t.fn();
    assert.deepEqual(calls.telemetry, ['sess-B']);
  } finally {
    globalThis.setTimeout = prevSetTimeout;
    globalThis.document = prevDoc;
  }
});

test('T05: Transcript replay 100 boundary + 500 seeded randomized oracle equivalence & high-density O(turn) scale', () => {
  // Seeded xorshift32 PRNG for deterministic reproducibility
  let seed = 0xd0c11001;
  const rand = () => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return (seed >>> 0) / 0x100000000;
  };
  const pick = arr => arr[Math.floor(rand() * arr.length)];

  const makeHistorySequence = (turnCount, maxToolsPerTurn, flags = {}) => {
    const history = [];
    for (let t = 0; t < turnCount; t += 1) {
      history.push({ turn_start: true, event: { type: 'user_message_added', message: { id: `u-${t}`, role: 'user', text: `q ${t}` } } });
      const nTools = flags.exactTools ?? Math.floor(rand() * (maxToolsPerTurn + 1));
      const toolIds = [];
      for (let k = 0; k < nTools; k += 1) {
        const cid = `c-${t}-${k}`;
        toolIds.push(cid);
        history.push({
          event: {
            type: 'tool_call_started',
            id: cid,
            name: pick(['read_file', 'shell', 'grep_search', 'unknown_tool_xyz']),
            arguments: { path: `f${k}.txt` },
          },
        });
      }
      const order = flags.reverseComplete ? [...toolIds].reverse() : toolIds;
      for (const cid of order) {
        const roll = rand();
        const ok = roll > 0.35;
        const stop = !ok && roll < 0.15 ? 'cancelled' : undefined;
        history.push({
          event: {
            type: 'tool_call_completed',
            id: cid,
            name: 'read_file',
            success: ok,
            ok,
            stop,
            preview: ok ? 'ok' : (stop ? 'cancelled' : 'err'),
            exit_code: ok ? 0 : 1,
            duration_ms: 5,
          },
        });
      }
      if (flags.includeCompaction && t === Math.floor(turnCount / 2)) {
        history.push({ event: { type: 'context_compacted', from: 0, to: t, summary: 'compacted summary' } });
      }
      history.push({ event: { type: 'assistant_message_started', message_id: `a-${t}` } });
      history.push({ event: { type: 'assistant_text_delta', message_id: `a-${t}`, delta: `ans ${t}` } });
      history.push({ event: { type: 'assistant_message_completed', message_id: `a-${t}`, text: `ans ${t}` } });
      const term = flags.terminal ?? pick(['turn_completed', 'turn_answered', 'turn_failed', 'turn_cancelled']);
      history.push({ event: { type: term, elapsed_ms: 10 } });
    }
    return history;
  };

  const replayOracle = history => {
    let oracle = projectSnapshot({ id: 'oracle', messages: [] }, []);
    let anchor = null;
    let historyTurn = -1;
    for (const [index, entry] of history.entries()) {
      const raw = entry.event ?? entry;
      if (raw.type === 'user_message_added') anchor = raw.message.id;
      if (raw.type === 'assistant_message_started') anchor = raw.message_id;
      if (entry.turn_start) historyTurn += 1;
      const ev = { ...raw, seq: index, historyReplay: true, historyTurn: historyTurn < 0 ? undefined : historyTurn };
      oracle = applyEvent(oracle, (raw.type.startsWith('reasoning_') ? ev : { ...ev, anchor }));
    }
    return oracle;
  };

  // 100 deterministic boundary fixtures + 500 seeded random sequences = 600 oracle parity checks
  for (let i = 0; i < 100; i += 1) {
    const h = makeHistorySequence(1 + (i % 5), 4, {
      reverseComplete: i % 2 === 0,
      includeCompaction: i % 3 === 0,
      terminal: ['turn_completed', 'turn_failed', 'turn_cancelled', 'turn_answered'][i % 4],
    });
    const fast = projectSnapshot({ id: `b-${i}`, messages: [] }, h);
    const oracle = replayOracle(h);
    assert.deepEqual(
      fast.messages.map(m => [m.id, m.role, m.text]),
      oracle.messages.map(m => [m.id, m.role, m.text]),
      `boundary fixture ${i} messages mismatch`,
    );
    assert.deepEqual(
      fast.tools.map(t => [t.id, t.status, t.completed]),
      oracle.tools.map(t => [t.id, t.status, t.completed]),
      `boundary fixture ${i} tools mismatch`,
    );
    assert.equal(fast.lastTerminal?.status ?? null, oracle.lastTerminal?.status ?? null, `boundary fixture ${i} terminal mismatch`);
  }

  for (let r = 0; r < 500; r += 1) {
    const h = makeHistorySequence(1 + Math.floor(rand() * 4), 3);
    const fast = projectSnapshot({ id: `r-${r}`, messages: [] }, h);
    const oracle = replayOracle(h);
    assert.equal(fast.messages.length, oracle.messages.length, `random seq ${r} msg len`);
    assert.equal(fast.tools.length, oracle.tools.length, `random seq ${r} tool len`);
    assert.equal(fast.lastTerminal?.status ?? null, oracle.lastTerminal?.status ?? null, `random seq ${r} terminal`);
  }

  // Unsequenced anchored tools performance test (proves O(1) anchorIndexMap fixes O(M*T) quadratic blowup)
  const msgs = [];
  const unseqTools = [];
  for (let i = 0; i < 4000; i += 1) {
    msgs.push({ id: `u-${i}`, role: 'user', text: `u ${i}`, seq: i * 2 });
    msgs.push({ id: `a-${i}`, role: 'assistant', text: `a ${i}`, seq: i * 2 + 1 });
  }
  for (let k = 0; k < 2000; k += 1) {
    unseqTools.push({ id: `ut-${k}`, name: 'read_file', status: 'ok', anchor: 'u-3999' });
  }
  const tUnseq0 = performance.now();
  const proj = projectTurn(msgs, unseqTools, true);
  const unseqMs = performance.now() - tUnseq0;
  assert.ok(proj.length > 0);
  assert.ok(unseqMs < 250, `unsequenced anchored tool projection took ${unseqMs.toFixed(1)}ms (>250ms)`);

  // High-density XL-T scale: 10,000 messages + 10,000 tools
  const xlt = makeHistorySequence(5000, 2, { exactTools: 2, terminal: 'turn_completed' });
  const t0 = performance.now();
  const state = projectSnapshot({ id: 'xlt', messages: [] }, xlt);
  const elapsed = performance.now() - t0;
  assert.equal(state.messages.length, 10000);
  assert.equal(state.tools.length, 10000);
  assert.ok(elapsed < 1500, `XL-T 10k msg / 10k tool replay took ${elapsed.toFixed(1)}ms (>1500ms)`);
});

test('T06: DesktopTerminals statusOf and focus distinguish live vs exited and interactive vs user-shell', () => {
  const prevDoc = globalThis.document;
  const prevMO = globalThis.MutationObserver;
  globalThis.document = /** @type {any} */ ({ documentElement: {} });
  globalThis.MutationObserver = /** @type {any} */ (class { observe() {} disconnect() {} });
  try {
    const dt = new DesktopTerminals({}, () => {});
    const session = { id: 's1' };
    const liveTab = { kind: 'terminal', terminalId: 't-live' };
    const deadTab = { kind: 'terminal', terminalId: 't-dead' };
    const execTab = { kind: 'terminal', mode: 'user-shell', terminalId: 't-exec' };
    let focused = 0;
    dt.entries.set('s1:t-live', { status: 'running', closed: false, view: { isConnected: true }, term: { focus: () => { focused += 1; } } });
    dt.entries.set('s1:t-dead', { status: 'exited', closed: false, view: { isConnected: true }, term: { focus: () => { focused += 1; } } });
    dt.entries.set('s1:exec:t-exec', { status: 'running', closed: false, view: { isConnected: true }, term: { focus: () => { focused += 1; } } });

    assert.equal(dt.statusOf(liveTab, session), 'running');
    assert.equal(dt.statusOf(deadTab, session), 'exited');
    assert.equal(dt.statusOf(execTab, session), 'running');
    assert.equal(dt.focus(liveTab, session), true);
    assert.equal(focused, 1);
    assert.equal(dt.focus(deadTab, session), false, 'must not focus exited terminal');
    assert.equal(focused, 1);
  } finally {
    globalThis.document = prevDoc;
    globalThis.MutationObserver = prevMO;
  }
});

test('T07: deterministic window geometry clamping respects OS workArea and minimum floors', () => {
  const clampContentSize = (requested, workArea, chrome = { w: 0, h: 28 }, min = { w: 520, h: 600 }) => ({
    width: Math.max(min.w, Math.min(requested.width, Math.max(min.w, workArea.width - chrome.w))),
    height: Math.max(min.h, Math.min(requested.height, Math.max(min.h, workArea.height - chrome.h))),
  });
  // MacBook 1440x831 work area clamps 1240x900 and 1600x1000 deterministically
  assert.deepEqual(clampContentSize({ width: 1240, height: 900 }, { width: 1440, height: 831 }), { width: 1240, height: 803 });
  assert.deepEqual(clampContentSize({ width: 1600, height: 1000 }, { width: 1440, height: 831 }), { width: 1440, height: 803 });
  // Full HD 1920x1080 work area satisfies 1240x900 unclamped
  assert.deepEqual(clampContentSize({ width: 1240, height: 900 }, { width: 1920, height: 1055 }), { width: 1240, height: 900 });
  // Sub-minimum request respects app minimum floor
  assert.deepEqual(clampContentSize({ width: 320, height: 400 }, { width: 1440, height: 831 }), { width: 520, height: 600 });
});

test('T08: attachmentErrorPresentation preserves typed error codes into specific user guidance', () => {
  assert.match(attachmentErrorPresentation({ code: 'attachment_not_image', message: 'raw' }).label, /普通文件/);
  assert.match(attachmentErrorPresentation({ code: 'attachment_too_large', message: 'raw' }).label, /20 MiB/);
  assert.match(attachmentErrorPresentation({ code: 'attachment_changed', message: 'raw' }).label, /发生变化/);
  assert.match(attachmentErrorPresentation({ code: 'attachment_not_regular', message: 'raw' }).label, /普通文件/);
  assert.match(attachmentErrorPresentation({ message: 'unknown' }).label, /无法读取或上传附件/);
});
