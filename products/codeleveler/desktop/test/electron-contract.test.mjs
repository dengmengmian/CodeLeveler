import test, { describe } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const srcDir = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'src');
const readSrc = name => readFileSync(path.join(srcDir, name), 'utf8');

const WINDOWS = ['main', 'mindspace'];
const SHARED_CHANNELS = ['desktop:event', 'desktop:quit-inspect', 'desktop:quit-inspect-result'];

function loadContract() {
  return require(path.join(srcDir, 'ipc-contract.cjs'));
}
function loadLifecycle() {
  return require(path.join(srcDir, 'electron-lifecycle.cjs'));
}

function normalizeEntries(entries) {
  return entries
    .map(entry => ({
      window: entry.window,
      method: entry.method,
      channel: entry.channel,
      direction: entry.direction,
      transport: entry.transport,
      ...(entry.invokes ? { invokes: [...entry.invokes].sort() } : {}),
    }))
    .sort((a, b) => a.method.localeCompare(b.method));
}

// Parse the object literal passed to contextBridge.exposeInMainWorld('desktop', ...).
// Both preloads are sandboxed and cannot require a shared module, so the exposed
// methods are parsed from source and checked against the same manifest Main uses.
function extractExposedMethods(source) {
  const marker = "contextBridge.exposeInMainWorld('desktop'";
  const start = source.indexOf(marker);
  assert.notStrictEqual(start, -1, 'preload must expose desktop through contextBridge');
  const methods = new Map();
  let current = null;
  for (const line of source.slice(start).split('\n')) {
    const direct = /^  ([A-Za-z_$][\w$]*)\s*:\s*(.*)$/.exec(line);
    if (direct) {
      current = direct[1];
      assert.ok(!methods.has(current), `duplicate exposed method ${current}`);
      methods.set(current, direct[2]);
      continue;
    }
    if (current && /^  /.test(line)) methods.set(current, `${methods.get(current)}\n${line}`);
  }
  return methods;
}

function preloadEntries(windowName, source) {
  const entries = [];
  for (const [method, body] of extractExposedMethods(source)) {
    const invokes = [...body.matchAll(/\b(?:invoke|terminalInvoke)\('([^']+)'/g)].map(match => match[1]);
    const sends = [...body.matchAll(/ipcRenderer\.send\('([^']+)'/g)].map(match => match[1]);
    const events = [...body.matchAll(/(?:ipcRenderer\.on|subscribe)\('([^']+)'/g)].map(match => match[1]);
    if (invokes.length === 1 && sends.length === 0 && events.length === 0) {
      entries.push({ window: windowName, method, channel: invokes[0], direction: 'renderer->main', transport: 'invoke' });
    } else if (sends.length === 1 && invokes.length === 0 && events.length === 0) {
      entries.push({ window: windowName, method, channel: sends[0], direction: 'renderer->main', transport: 'send' });
    } else if (events.length === 1 && sends.length === 0) {
      entries.push({
        window: windowName, method, channel: events[0], direction: 'main->renderer', transport: 'event',
        ...(invokes.length ? { invokes } : {}),
      });
    } else if (invokes.length === 0 && sends.length === 0 && events.length === 0 && /process\.platform/.test(body)) {
      entries.push({ window: windowName, method, channel: null, direction: 'main->renderer', transport: 'static' });
    } else {
      assert.fail(`unexpected preload method shape for ${windowName}.${method}: ${body}`);
    }
  }
  return entries;
}

function matchChannels(source, regex) {
  return [...source.matchAll(regex)].map(match => match[1]);
}

function flattenMenu(items, out = []) {
  for (const item of items) {
    out.push(item);
    if (Array.isArray(item.submenu)) flattenMenu(item.submenu, out);
  }
  return out;
}

describe('IPC contract manifest', () => {
  test('entries are well formed, unique and consistently directed', () => {
    const { ENTRIES } = loadContract();
    assert.ok(Array.isArray(ENTRIES) || Array.isArray([...ENTRIES]));
    const seenMethods = new Set();
    const seenInvokes = new Map();
    for (const entry of ENTRIES) {
      assert.ok(WINDOWS.includes(entry.window), `valid window for ${entry.method}`);
      assert.ok(typeof entry.method === 'string' && entry.method, 'method name required');
      assert.ok(!seenMethods.has(`${entry.window}:${entry.method}`), `duplicate exposed method ${entry.method}`);
      seenMethods.add(`${entry.window}:${entry.method}`);
      if (entry.transport === 'static') {
        assert.equal(entry.direction, 'main->renderer');
        assert.equal(entry.channel, null);
        continue;
      }
      assert.ok(typeof entry.channel === 'string' && entry.channel.startsWith('desktop:'), `channel required for ${entry.method}`);
      if (entry.transport === 'invoke' || entry.transport === 'send') {
        assert.equal(entry.direction, 'renderer->main', `${entry.channel} direction`);
      } else if (entry.transport === 'event') {
        assert.equal(entry.direction, 'main->renderer', `${entry.channel} direction`);
      } else {
        assert.fail(`unknown transport ${entry.transport}`);
      }
      if (entry.transport === 'invoke') {
        const key = `${entry.window}:${entry.channel}`;
        assert.ok(!seenInvokes.has(key), `duplicate invoke channel ${entry.channel}`);
        seenInvokes.set(key, entry.method);
      }
      for (const extra of entry.invokes ?? []) {
        assert.ok(typeof extra === 'string' && extra.startsWith('desktop:'), `reply channel ${extra}`);
        const key = `${entry.window}:${extra}`;
        assert.ok(!seenInvokes.has(key), `duplicate invoke channel ${extra}`);
        seenInvokes.set(key, entry.method);
      }
    }
  });

  test('main window and MindSpace channels are separated except the shared transport channels', () => {
    const contract = loadContract();
    const mainInvokes = contract.invokeChannels('main');
    const mindInvokes = contract.invokeChannels('mindspace');
    for (const channel of mainInvokes) assert.ok(!mindInvokes.has(channel), `invoke channel shared across windows: ${channel}`);

    const declared = new Map();
    for (const windowName of WINDOWS) {
      for (const transport of ['invoke', 'send', 'event', 'static']) {
        const list = contract.entriesFor(windowName).filter(entry => entry.transport === transport);
        for (const entry of list) {
          if (!entry.channel) continue;
          const key = `${windowName}:${entry.channel}`;
          assert.ok(!declared.has(key), `channel declared twice for ${windowName}: ${entry.channel}`);
          declared.set(key, { direction: entry.direction, transport });
        }
      }
    }
    const channelWindows = new Map();
    for (const [key, value] of declared) {
      const [windowName, channel] = key.split(':desktop:');
      const full = `desktop:${channel}`;
      const bucket = channelWindows.get(full) ?? [];
      bucket.push({ windowName, ...value });
      channelWindows.set(full, bucket);
    }
    const shared = [...channelWindows.entries()].filter(([, bucket]) => bucket.length > 1).map(([channel]) => channel).sort();
    assert.deepEqual(shared, SHARED_CHANNELS);
    for (const channel of shared) {
      const bucket = channelWindows.get(channel);
      assert.equal(bucket.length, 2);
      assert.equal(bucket[0].direction, bucket[1].direction, `shared channel direction ${channel}`);
      assert.equal(bucket[0].transport, bucket[1].transport, `shared channel transport ${channel}`);
    }
  });

  test('dead desktop:create channel is gone from manifest and sources', () => {
    const contract = loadContract();
    const serialized = JSON.stringify(contract.ENTRIES ?? [...contract.ENTRIES]);
    assert.ok(!serialized.includes('"desktop:create"'));
    const sources = [
      'main.cjs', 'preload.cjs', 'preload-mindspace.cjs',
      'terminal-ipc.cjs', 'user-shell-ipc.cjs', 'side-chat-host.cjs', 'ipc-contract.cjs',
    ].map(readSrc);
    for (const source of sources) assert.ok(!source.includes("'desktop:create'"), 'desktop:create must not be referenced');
  });

  test('registrar accepts declared channels, rejects drift, and proves completeness', () => {
    const contract = loadContract();
    const registrar = contract.createRegistrar();
    assert.throws(() => registrar.assertComplete(), /Missing IPC handler/);
    assert.throws(() => registrar.register('main', 'desktop:unknown-channel'), /not declared/);
    assert.throws(() => registrar.register('main', 'desktop:mindspace-deliver'), /not declared/);
    assert.throws(() => registrar.register('mindspace', 'desktop:list'), /not declared/);
    for (const windowName of WINDOWS) {
      for (const channel of contract.invokeChannels(windowName)) registrar.register(windowName, channel);
    }
    assert.equal(registrar.assertComplete(), true);
    assert.throws(() => registrar.register('main', 'desktop:list'), /Duplicate IPC handler/);
    assert.equal(registrar.assertComplete(), true);
  });

  test('send and event guards only accept declared directions', () => {
    const contract = loadContract();
    assert.equal(contract.assertRendererSend('main', 'desktop:quit-inspect-result'), 'desktop:quit-inspect-result');
    assert.equal(contract.assertRendererSend('mindspace', 'desktop:quit-inspect-result'), 'desktop:quit-inspect-result');
    assert.throws(() => contract.assertRendererSend('mindspace', 'desktop:terminal-write'), /not declared/);
    assert.throws(() => contract.assertRendererSend('main', 'desktop:event'), /not declared/);
    assert.equal(contract.assertMainEvent('main', 'desktop:event'), 'desktop:event');
    assert.equal(contract.assertMainEvent('mindspace', 'desktop:event'), 'desktop:event');
    assert.equal(contract.assertMainEvent('mindspace', 'desktop:mindspace-settings'), 'desktop:mindspace-settings');
    assert.throws(() => contract.assertMainEvent('mindspace', 'desktop:open-settings'), /not declared/);
    assert.throws(() => contract.assertMainEvent('main', 'desktop:mindspace-settings'), /not declared/);
  });
});

describe('preload contract drift', () => {
  for (const [windowName, file] of [['main', 'preload.cjs'], ['mindspace', 'preload-mindspace.cjs']]) {
    test(`${windowName} preload exposes exactly the manifest methods and channels`, () => {
      const contract = loadContract();
      const source = readSrc(file);
      const actual = normalizeEntries(preloadEntries(windowName, source));
      const expected = normalizeEntries(contract.entriesFor(windowName));
      assert.deepEqual(actual, expected);
    });

    test(`${windowName} preload is sandbox-safe: only requires electron and exposes no generic bridge`, () => {
      const contract = loadContract();
      const source = readSrc(file);
      const required = [...source.matchAll(/require\(\s*(['"])([^'"]+)\1\s*\)/g)].map(match => match[2]);
      assert.deepEqual(required, ['electron'], 'sandboxed preload must not require local modules');
      assert.ok(!/require\(\s*['"]\./.test(source));
      const methods = [...extractExposedMethods(source).keys()];
      for (const forbidden of ['invoke', 'send', 'ipcRenderer', 'ipc', 'require', 'electron']) {
        assert.ok(!methods.includes(forbidden), `generic bridge exposure: ${forbidden}`);
      }
      assert.ok(Array.isArray(contract.ENTRIES ?? [...contract.ENTRIES]));
    });
  }
});

describe('Main process contract drift', () => {
  test('registered handlers match the manifest across Main and IPC modules', () => {
    const contract = loadContract();
    const main = readSrc('main.cjs');
    const mainHandlers = matchChannels(main, /(?<![A-Za-z0-9_$.])handle\('([^']+)'/g);
    const mindspaceHandlers = matchChannels(main, /(?<![A-Za-z0-9_$.])handleMindspace\('([^']+)'/g);

    const terminalHandlers = [];
    require(path.join(srcDir, 'terminal-ipc.cjs')).installTerminalIpc({
      handle: channel => terminalHandlers.push(channel),
      bridge: { request: async () => ({}) },
    });
    const userShellHandlers = [];
    require(path.join(srcDir, 'user-shell-ipc.cjs')).installUserShellIpc({
      handle: channel => userShellHandlers.push(channel),
      bridge: { request: async () => ({}) },
    });
    const sideChatHandlers = [];
    const sideChatSource = readSrc('side-chat-host.cjs');
    const sideChatChannel = /const SIDE_CHAT_CHANNEL = '([^']+)'/.exec(sideChatSource)?.[1];
    assert.ok(sideChatChannel, 'side chat channel constant must be present');
    const sideChatHandleCalls = [...sideChatSource.matchAll(/(?<![A-Za-z0-9_$])handle\(/g)];
    assert.equal(sideChatHandleCalls.length, 1, 'side chat host registers exactly one handler');
    assert.match(sideChatSource, /handle\(SIDE_CHAT_CHANNEL,/);
    sideChatHandlers.push(sideChatChannel);

    const combinedMain = [...mainHandlers, ...terminalHandlers, ...userShellHandlers, ...sideChatHandlers];
    assert.equal(new Set(combinedMain).size, combinedMain.length, 'duplicate Main handler registration');
    assert.deepEqual([...combinedMain].sort(), [...contract.invokeChannels('main')].sort());
    assert.deepEqual([...mindspaceHandlers].sort(), [...contract.invokeChannels('mindspace')].sort());
  });

  test('Main registers channels only through the contract-checked wrappers', () => {
    const main = readSrc('main.cjs');
    const rawHandles = matchChannels(main, /ipcMain\.handle\(\s*'([^']+)'/g);
    assert.deepEqual(rawHandles, [], 'raw ipcMain.handle with a literal channel bypasses the registry');
    assert.match(main, /channelRegistrar\.register\('main',\s*channel\)/);
    assert.match(main, /channelRegistrar\.register\('mindspace',\s*channel\)/);
    assert.match(main, /function handle\(channel,action\)\{channelRegistrar\.register\('main',channel\);/);
    assert.match(main, /function handleMindspace\(channel,action\)\{channelRegistrar\.register\('mindspace',channel\);/);
    assert.match(main, /channelRegistrar\.assertComplete\(\)/);
    const installed = main.indexOf('installSideChat(');
    const complete = main.indexOf('channelRegistrar.assertComplete()');
    const openChat = main.lastIndexOf('await openChatWindow()');
    assert.ok(installed > -1 && complete > installed && openChat > complete, 'complete handler check must run after all registrations and before opening the window');
  });

  test('Main send and receive channels stay inside the manifest', () => {
    const contract = loadContract();
    const main = readSrc('main.cjs');
    const sends = matchChannels(main, /\.send\('([^']+)'/g);
    const eventChannels = new Set([
      ...contract.eventChannels('main'),
      ...contract.eventChannels('mindspace'),
    ]);
    assert.ok(sends.length > 0);
    for (const channel of sends) assert.ok(eventChannels.has(channel), `undeclared Main send channel ${channel}`);

    const receives = matchChannels(main, /ipcMain\.on\('([^']+)'/g);
    assert.deepEqual(receives, ['desktop:quit-inspect-result']);
    const rendererSends = new Set([
      ...contract.sendChannels('main'),
      ...contract.sendChannels('mindspace'),
    ]);
    for (const channel of receives) assert.ok(rendererSends.has(channel), `undeclared renderer send channel ${channel}`);

    assert.equal(contract.assertMainEvent('main', 'desktop:event'), 'desktop:event');
    assert.match(main, /assertMainEvent\('main','desktop:event'\)/);
    assert.match(main, /assertMainEvent\('mindspace','desktop:event'\)/);
  });

  test('authorization and sandbox baseline are preserved for both windows', () => {
    const main = readSrc('main.cjs');
    assert.equal(matchChannels(main, /ipcMain\.handle\(\s*'([^']+)'/g).length, 0);
    assert.match(main, /function authorize\(event\)\{if\(!window \|\| event\.sender!==window\.webContents/);
    assert.match(main, /function authorizeMindspace\(event\)\{/);
    assert.match(main, /function handle\(channel,action\)\{channelRegistrar\.register\('main',channel\);\s*ipcMain\.handle\(channel,\(event,\.\.\.args\)=>\{authorize\(event\);/);
    assert.match(main, /function handleMindspace\(channel,action\)\{channelRegistrar\.register\('mindspace',channel\);\s*ipcMain\.handle\(channel,\(event,\.\.\.args\)=>\{authorizeMindspace\(event\);/);
    const sandbox = matchChannels(main, /webPreferences:\{preload:path\.join\(__dirname,'(preload[^']*)'\),sandbox:true,contextIsolation:true,nodeIntegration:false,webSecurity:true\}/g);
    assert.deepEqual(sandbox, ['preload.cjs', 'preload-mindspace.cjs']);
    assert.match(main, /setPermissionRequestHandler\(\(_contents,_permission,callback\)=>callback\(false\)\)/);
    assert.match(main, /setPermissionCheckHandler\(\(\)=>false\)/);
  });
});

describe('single instance lifecycle', () => {
  function fakeApp({ isPackaged = false, lock = true } = {}) {
    const listeners = new Map();
    const calls = { lock: [], quit: 0 };
    let resolveReady;
    const ready = new Promise(resolve => { resolveReady = resolve; });
    return {
      isPackaged,
      calls,
      requestSingleInstanceLock(...args) { calls.lock.push(args); return lock; },
      quit() { calls.quit += 1; },
      whenReady() { return ready; },
      on(event, listener) {
        if (!listeners.has(event)) listeners.set(event, []);
        listeners.get(event).push(listener);
      },
      emit(event, ...args) { for (const listener of listeners.get(event) ?? []) listener(...args); },
      listenersFor(event) { return listeners.get(event) ?? []; },
      resolveReady, ready,
    };
  }
  const flush = () => new Promise(resolve => setImmediate(resolve));

  test('development and test runs keep multiple instances (no lock requested)', async () => {
    const { createElectronLifecycle } = loadLifecycle();
    const app = fakeApp({ isPackaged: false });
    let activated = 0;
    const lifecycle = createElectronLifecycle({ app, isPackaged: false, activate: () => { activated += 1; } });
    assert.equal(lifecycle.acquired, true);
    assert.equal(app.calls.lock.length, 0);
    assert.equal(app.listenersFor('second-instance').length, 0);
    app.resolveReady();
    await flush();
    assert.equal(activated, 0);
    assert.equal(app.calls.quit, 0);
  });

  test('packaged secondary instance exits without registering a second-instance listener', () => {
    const { createElectronLifecycle } = loadLifecycle();
    const app = fakeApp({ isPackaged: true, lock: false });
    let activated = 0;
    const lifecycle = createElectronLifecycle({ app, isPackaged: true, activate: () => { activated += 1; } });
    assert.equal(lifecycle.acquired, false);
    assert.deepEqual(app.calls.lock, [[]]);
    assert.equal(app.listenersFor('second-instance').length, 0);
    assert.equal(activated, 0);
  });

  test('packaged primary restores the main window after ready when another instance launches', async () => {
    const { createElectronLifecycle } = loadLifecycle();
    const app = fakeApp({ isPackaged: true, lock: true });
    const activations = [];
    const lifecycle = createElectronLifecycle({ app, isPackaged: true, activate: (...args) => activations.push(args) });
    assert.equal(lifecycle.acquired, true);
    assert.deepEqual(app.calls.lock, [[]]);
    const listeners = app.listenersFor('second-instance');
    assert.equal(listeners.length, 1);
    listeners[0]({}, ['codeleveler'], '/work');
    await flush();
    assert.equal(activations.length, 0, 'activation must wait for app ready');
    app.resolveReady();
    await flush();
    assert.equal(activations.length, 1);
    listeners[0]({}, ['codeleveler'], '/work');
    await flush();
    assert.equal(activations.length, 2);
  });

  test('Main decides single instance before any initialization and quits the secondary', () => {
    const main = readSrc('main.cjs');
    const lifecycleAt = main.indexOf('createElectronLifecycle(');
    const protocolAt = main.indexOf('protocol.registerSchemesAsPrivileged(');
    const bridgeAt = main.indexOf("require('./bridge.cjs')");
    const whenReadyAt = main.indexOf('app.whenReady(');
    assert.ok(lifecycleAt > -1);
    assert.ok(lifecycleAt < protocolAt && protocolAt > -1);
    assert.ok(lifecycleAt < bridgeAt && bridgeAt > -1);
    assert.ok(lifecycleAt < whenReadyAt && whenReadyAt > -1);
    assert.match(main, /if\s*\(\s*!lifecycle\.acquired\s*\)\s*\{\s*app\.quit\(\);\s*\}\s*else\s*\{/);
    assert.match(main, /activateMainWindow\s*=\s*\(\s*\)\s*=>\s*\{\s*void\s+openMainWindow\(\s*\);\s*\};/);
    assert.equal(matchChannels(main, /requestSingleInstanceLock\(/g).length, 0, 'Main must not acquire the lock directly');
  });
});

describe('application menu', () => {
  function actions() {
    const calls = { settings: 0, openMindspace: 0, openMain: 0 };
    return {
      calls,
      settings: () => { calls.settings += 1; },
      openMindspace: () => { calls.openMindspace += 1; },
      openMain: () => { calls.openMain += 1; },
    };
  }
  const forbiddenRole = /^(toggleDevTools|reload|forceReload)$/;
  const forbiddenLabel = /reload|developer\s*tools|devtools|重载|开发者工具/i;

  test('packaged menu hides DevTools and reload while keeping edit, zoom and window menus', () => {
    const { buildMenuTemplate } = loadLifecycle();
    for (const platform of ['darwin', 'win32', 'linux']) {
      const handlers = actions();
      const items = flattenMenu(buildMenuTemplate({ isPackaged: true, platform, actions: handlers }));
      for (const item of items) {
        if (item.role) assert.ok(!forbiddenRole.test(item.role), `forbidden packaged role ${item.role}`);
        if (item.label) assert.ok(!forbiddenLabel.test(item.label), `forbidden packaged label ${item.label}`);
        assert.notEqual(item.role, 'viewMenu', 'default viewMenu exposes reload and DevTools');
      }
      const roles = items.map(item => item.role).filter(Boolean);
      for (const role of ['editMenu', 'zoomIn', 'zoomOut', 'resetZoom', 'togglefullscreen', 'windowMenu']) {
        assert.ok(roles.includes(role), `missing packaged role ${role} (${platform})`);
      }
      const accelerators = items.map(item => item.accelerator).filter(Boolean);
      assert.equal(new Set(accelerators).size, accelerators.length, 'duplicate menu accelerators');
      assert.ok(items.some(item => item.accelerator === 'CommandOrControl+,'), 'settings shortcut preserved');
      assert.ok(items.some(item => item.accelerator === 'CommandOrControl+Shift+M'), 'MindSpace shortcut preserved');
      const settings = items.find(item => item.accelerator === 'CommandOrControl+,');
      settings.click();
      assert.equal(handlers.calls.settings, 1);
      const mindspace = items.find(item => item.accelerator === 'CommandOrControl+Shift+M');
      mindspace.click();
      assert.equal(handlers.calls.openMindspace, 1);
      const openMain = items.find(item => item.label === '打开 CodeLeveler 主窗口' && typeof item.click === 'function');
      openMain.click();
      assert.equal(handlers.calls.openMain, 1);
      assert.ok(items.some(item => item.role === 'close'), 'File close role kept');
      if (platform === 'darwin') {
        assert.ok(items.some(item => item.role === 'quit'));
        assert.ok(items.some(item => item.label === 'CodeLeveler'));
      } else {
        const fileMenu = items.find(item => item.label === 'File');
        assert.ok(fileMenu.submenu.some(item => item.accelerator === 'CommandOrControl+,'));
      }
    }
  });

  test('development menu still exposes Electron view tools for debugging', () => {
    const { buildMenuTemplate } = loadLifecycle();
    const handles = actions();
    const items = flattenMenu(buildMenuTemplate({ isPackaged: false, platform: 'darwin', actions: handles }));
    const roles = items.map(item => item.role).filter(Boolean);
    assert.ok(roles.includes('viewMenu') || roles.some(role => forbiddenRole.test(role)));
    assert.ok(roles.includes('editMenu'));
  });

  test('Main builds the application menu from the shared template', () => {
    const main = readSrc('main.cjs');
    assert.match(main, /buildMenuTemplate\(\{isPackaged:app\.isPackaged,platform:process\.platform,actions:\{/);
    assert.match(main, /Menu\.setApplicationMenu\(Menu\.buildFromTemplate\(/);
    assert.ok(!main.includes("role:'viewMenu'"));
    assert.ok(!main.includes('toggleDevTools'));
  });

  test('Main installs the product application menu synchronously before the first window is created', () => {
    const main = readSrc('main.cjs');
    const callbackStart = main.indexOf('app.whenReady().then(async()=>{');
    assert.ok(callbackStart > -1, 'whenReady callback must be present');
    const callbackEnd = main.indexOf('}).catch(error=>', callbackStart);
    assert.ok(callbackEnd > callbackStart, 'whenReady callback must close before the error handler');
    const body = main.slice(callbackStart, callbackEnd);
    const buildAt = body.indexOf('buildMenuTemplate({isPackaged:app.isPackaged,platform:process.platform,actions:{');
    const installAt = body.indexOf('Menu.setApplicationMenu(Menu.buildFromTemplate(');
    const firstWindowAt = body.indexOf('openChatWindow()');
    assert.ok(buildAt > -1, 'product menu template must be built in whenReady');
    assert.ok(installAt > buildAt, 'product menu must be installed from the shared template');
    assert.ok(firstWindowAt > -1, 'first chat window must be opened from whenReady');
    assert.ok(installAt < firstWindowAt, 'product application menu must be installed before the first window is created');
    const beforeInstall = body.slice(0, installAt);
    assert.ok(!/\n  await\b/.test(beforeInstall), 'product application menu must be installed synchronously before any awaited work');
  });
});
