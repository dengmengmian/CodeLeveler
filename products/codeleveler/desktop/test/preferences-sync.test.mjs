// Behavioural coverage for the shared desktop preference store.
//
// Two isolated window realms share one backing localStorage. Saving from a
// stale window must merge only that window's changed fields, storage events
// must sync typography/theme/folded groups without writing back, and invalid
// or failed writes must leave every window recoverable.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import {
  SETTINGS_KEY,
  PREFERENCES_CHANGED_EVENT,
  normalizeSettings,
  parseStoredSettings,
  mergeSettingsPatch,
  savePreferenceFields,
  resolveThemePreference,
  contentFontVariables,
  createPreferencesModule,
} from '../src/renderer-preferences.mjs';

class MemoryStorage {
  constructor(initial = {}) {
    this.entries = new Map(Object.entries(initial));
    this.writes = 0;
    this.failures = 0;
  }
  getItem(key) { return this.entries.has(key) ? this.entries.get(key) : null; }
  setItem(key, value) {
    if (this.failures > 0) {
      this.failures -= 1;
      throw new Error('quota exceeded');
    }
    this.writes += 1;
    this.entries.set(key, String(value));
  }
  removeItem(key) { this.writes += 1; this.entries.delete(key); }
  raw() { return this.getItem(SETTINGS_KEY); }
  json() { const raw = this.raw(); return raw === null ? null : JSON.parse(raw); }
}

class FakeWindow {
  constructor() { this.listeners = new Map(); this.dispatched = []; }
  addEventListener(type, callback) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(callback);
  }
  removeEventListener(type, callback) { this.listeners.get(type)?.delete(callback); }
  dispatch(type, event) {
    for (const callback of [...(this.listeners.get(type) ?? [])]) callback(event);
  }
  dispatchEvent(event) { this.dispatched.push(event); return true; }
}

function fakeMedia(initial = false) {
  const listeners = new Set();
  return {
    matches: initial,
    addEventListener(type, callback) { if (type === 'change') listeners.add(callback); },
    set(value) {
      this.matches = value;
      for (const callback of [...listeners]) callback({ matches: value });
    },
  };
}

function fakeRoot() {
  const properties = new Map();
  return {
    dataset: {},
    style: {
      setProperty(name, value) { properties.set(name, String(value)); },
      getPropertyValue(name) { return properties.get(name) ?? ''; },
    },
    properties,
  };
}

function instantiate(storage, media = fakeMedia(false), defaultFonts = { text: 'sans-serif', code: 'monospace', terminal: 'monospace' }) {
  const root = fakeRoot();
  const hostWindow = new FakeWindow();
  const previous = { window: globalThis.window, localStorage: globalThis.localStorage, matchMedia: globalThis.matchMedia };
  globalThis.window = hostWindow;
  globalThis.localStorage = storage;
  globalThis.matchMedia = () => media;
  let module;
  try {
    module = createPreferencesModule({ root, defaultFonts });
  } finally {
    globalThis.window = previous.window;
    globalThis.localStorage = previous.localStorage;
    globalThis.matchMedia = previous.matchMedia;
  }
  return { module, root, window: hostWindow, media };
}

function storageEvent(storage, newValue) {
  return { key: SETTINGS_KEY, newValue, storageArea: storage };
}

test('first paint applies valid stored preferences and sanitizes invalid fields', () => {
  const storage = new MemoryStorage({
    [SETTINGS_KEY]: JSON.stringify({
      theme: 'dark', fontSize: 18, codeFontSize: 14, textFontFamily: 'Georgia',
      foldedGroups: ['group-a', 'group-a', 42],
      sidebarWorkspaces: [{ id: 'default', name: '默认工作区' }],
      futureField: { keep: true },
    }),
  });
  const { module, root } = instantiate(storage);
  assert.equal(root.dataset.theme, 'dark');
  assert.equal(root.properties.get('--content-font-size'), '18px');
  assert.equal(root.properties.get('--code-font-size'), '14px');
  assert.equal(root.properties.get('--font-text'), 'Georgia, sans-serif');
  assert.equal(module.settings.fontSize, 18);
  assert.deepEqual([...module.foldedGroups], ['group-a']);
  assert.equal(module.settings.sidebarWorkspaces[0].name, '默认分区');
  assert.deepEqual(module.settings.futureField, { keep: true });

  const invalid = new MemoryStorage({
    [SETTINGS_KEY]: JSON.stringify({
      theme: 'neon', fontSize: 999, codeFontSize: 'bad', terminalFontSize: -3,
      foldedGroups: 'not-array', busySend: 'sometimes',
    }),
  });
  const second = instantiate(invalid);
  assert.equal(second.module.settings.theme, 'system');
  assert.equal(second.root.dataset.theme, 'light');
  assert.equal(second.module.settings.fontSize, 22);
  assert.equal(second.module.settings.codeFontSize, 11);
  assert.equal(second.module.settings.terminalFontSize, 10);
  assert.deepEqual([...second.module.foldedGroups], []);
  assert.equal(second.module.settings.busySend, 'queue');

  const malformed = new MemoryStorage({ [SETTINGS_KEY]: '{not-json' });
  const third = instantiate(malformed);
  assert.equal(third.module.settings.theme, 'system');
  assert.equal(third.module.saveSettings(), true);
  assert.equal(parseStoredSettings(malformed.raw()).theme, 'system');
});

test('a stale window saving one field preserves fields another window already changed', () => {
  const storage = new MemoryStorage();
  const windowA = instantiate(storage);
  const windowB = instantiate(storage);

  windowA.module.settings.fontSize = 18;
  assert.equal(windowA.module.saveSettings(), true);
  assert.equal(storage.json().fontSize, 18);
  // Window B still holds its stale fontSize=14 baseline and has not yet
  // processed the storage event. Its theme save must merge, not overwrite.
  windowB.module.settings.theme = 'dark';
  assert.equal(windowB.module.saveSettings(), true);
  const stored = storage.json();
  assert.equal(stored.fontSize, 18, 'stale window must not overwrite fontSize');
  assert.equal(stored.theme, 'dark', 'changed field must be persisted');
  assert.equal(windowB.module.settings.fontSize, 18, 'saving absorbs the merged remote field');

  windowA.module.settings.foldedGroups = undefined;
  windowA.module.foldedGroups.add('folded-one');
  assert.equal(windowA.module.saveSettings(), true);
  assert.deepEqual(storage.json().foldedGroups, ['folded-one']);
  assert.equal(storage.json().theme, 'dark');
});

test('storage events sync theme, typography and folded groups without writing back', () => {
  const storage = new MemoryStorage();
  const windowA = instantiate(storage, fakeMedia(false));
  const windowB = instantiate(storage, fakeMedia(false));

  windowA.module.settings.theme = 'light';
  windowA.module.settings.fontSize = 19;
  windowA.module.settings.codeFontFamily = 'Fira Code';
  windowA.module.foldedGroups.add('group-sync');
  assert.equal(windowA.module.saveSettings(), true);
  const writesAfterA = storage.writes;

  windowB.window.dispatch('storage', storageEvent(storage, storage.raw()));
  assert.equal(storage.writes, writesAfterA, 'storage sync must not loop or write back');
  assert.equal(windowB.module.settings.theme, 'light');
  assert.equal(windowB.root.dataset.theme, 'light');
  assert.equal(windowB.module.settings.fontSize, 19);
  assert.equal(windowB.root.properties.get('--content-font-size'), '19px');
  assert.equal(windowB.root.properties.get('--font-code'), 'Fira Code, monospace');
  assert.deepEqual([...windowB.module.foldedGroups], ['group-sync']);

  // Malformed external data is ignored and a later valid write recovers.
  windowB.window.dispatch('storage', storageEvent(storage, '{broken'));
  assert.equal(windowB.module.settings.fontSize, 19);
  assert.equal(windowB.root.properties.get('--content-font-size'), '19px');
  assert.equal(storage.writes, writesAfterA);

  const partial = new MemoryStorage();
  const receiver = instantiate(partial, fakeMedia(false));
  partial.setItem(SETTINGS_KEY, JSON.stringify({ fontSize: 21 }));
  receiver.window.dispatch('storage', storageEvent(partial, partial.raw()));
  assert.equal(receiver.module.settings.fontSize, 21);
  assert.equal(receiver.module.settings.theme, 'system', 'partial patch keeps unspecified fields');

  // System theme follows the OS media query only while the preference is system.
  const media = fakeMedia(false);
  const themedStorage = new MemoryStorage();
  const themed = instantiate(themedStorage, media);
  assert.equal(themed.root.dataset.theme, 'light');
  media.set(true);
  assert.equal(themed.root.dataset.theme, 'dark');
  themedStorage.setItem(SETTINGS_KEY, JSON.stringify({ theme: 'light' }));
  themed.window.dispatch('storage', storageEvent(themedStorage, themedStorage.raw()));
  assert.equal(themed.root.dataset.theme, 'light');
  media.set(false);
  media.set(true);
  assert.equal(themed.root.dataset.theme, 'light', 'an explicit theme ignores OS media changes');
  themedStorage.setItem(SETTINGS_KEY, JSON.stringify({ theme: 'system' }));
  themed.window.dispatch('storage', storageEvent(themedStorage, themedStorage.raw()));
  assert.equal(themed.root.dataset.theme, 'dark', 'returning to system follows the current OS media');
});

test('a failed write stays in memory, survives a stale storage event, and recovers on retry', () => {
  const storage = new MemoryStorage();
  const windowA = instantiate(storage);
  const windowB = instantiate(storage);

  storage.failures = 1;
  windowA.module.settings.fontSize = 20;
  assert.equal(windowA.module.saveSettings(), false);
  assert.equal(windowA.module.settings.fontSize, 20);
  assert.equal(windowA.root.properties.get('--content-font-size'), '20px');
  assert.equal(storage.json(), null, 'failed write must not persist');

  windowB.module.settings.theme = 'dark';
  assert.equal(windowB.module.saveSettings(), true);
  // Window A's storage listener sees the remote theme but keeps its pending
  // local fontSize change; no automatic write-back occurs.
  const writesAfterB = storage.writes;
  windowA.window.dispatch('storage', storageEvent(storage, storage.raw()));
  assert.equal(storage.writes, writesAfterB);
  assert.equal(windowA.module.settings.theme, 'dark');
  assert.equal(windowA.module.settings.fontSize, 20);
  assert.equal(storage.json().fontSize, 14);

  assert.equal(windowA.module.saveSettings(), true);
  assert.equal(storage.json().fontSize, 20);
  assert.equal(storage.json().theme, 'dark');
  assert.equal(windowA.module.settings.fontSize, 20);
});

test('a delayed storage event from an older write never rolls back the latest stored preferences', () => {
  const storage = new MemoryStorage({
    [SETTINGS_KEY]: JSON.stringify({ theme: 'dark', fontSize: 16, futureField: { keep: 'yes' } }),
  });
  const windowA = instantiate(storage, fakeMedia(false));
  const windowB = instantiate(storage, fakeMedia(false));

  windowA.module.settings.fontSize = 19;
  assert.equal(windowA.module.saveSettings(), true);
  const delayedFromA = storage.raw();

  windowB.module.settings.theme = 'light';
  assert.equal(windowB.module.saveSettings(), true);
  const writesAfterB = storage.writes;
  assert.equal(storage.json().theme, 'light');
  assert.equal(storage.json().fontSize, 19);

  // A's older event arrives after B's newer write: its payload still says
  // theme=dark, but B must reconcile against the latest stored value.
  windowB.window.dispatch('storage', storageEvent(storage, delayedFromA));
  assert.equal(storage.writes, writesAfterB, 'reconciling an event must not write back');
  assert.equal(windowB.module.settings.theme, 'light', 'a stale event cannot roll back theme');
  assert.equal(windowB.root.dataset.theme, 'light');
  assert.equal(windowB.module.settings.fontSize, 19);
  assert.deepEqual(windowB.module.settings.futureField, { keep: 'yes' });

  // A delayed deletion payload must not clear a newer valid write either.
  windowB.window.dispatch('storage', storageEvent(storage, null));
  assert.equal(windowB.module.settings.theme, 'light');
  assert.equal(windowB.module.settings.fontSize, 19);
  assert.equal(storage.writes, writesAfterB);

  // A merges B's latest write and keeps both fields, still without echoing.
  windowA.window.dispatch('storage', storageEvent(storage, delayedFromA));
  assert.equal(windowA.module.settings.theme, 'light');
  assert.equal(windowA.module.settings.fontSize, 19);
  assert.equal(storage.writes, writesAfterB);
});

test('a storage deletion resets remote fields, keeps local dirty fields, and ignores late events', () => {
  const storage = new MemoryStorage({
    [SETTINGS_KEY]: JSON.stringify({ theme: 'dark', fontSize: 18, futureField: { keep: 1 } }),
  });
  const windowA = instantiate(storage, fakeMedia(false));
  storage.failures = 1;
  windowA.module.settings.fontSize = 21;
  assert.equal(windowA.module.saveSettings(), false, 'the local change failed to persist');
  const staleRaw = storage.raw();

  storage.removeItem(SETTINGS_KEY);
  const writesAfterDelete = storage.writes;
  windowA.window.dispatch('storage', storageEvent(storage, null));
  assert.equal(storage.writes, writesAfterDelete);
  assert.equal(windowA.module.settings.theme, 'system', 'deleted remote fields fall back to defaults');
  assert.equal(windowA.module.settings.futureField, undefined);
  assert.equal(windowA.module.settings.fontSize, 21, 'the local dirty field survives deletion');
  assert.equal(windowA.root.properties.get('--content-font-size'), '21px');

  // A late event carrying the old value must not resurrect deleted fields.
  windowA.window.dispatch('storage', storageEvent(storage, staleRaw));
  assert.equal(windowA.module.settings.theme, 'system');
  assert.equal(windowA.root.dataset.theme, 'light');
  assert.equal(windowA.module.settings.fontSize, 21);
  assert.equal(windowA.module.settings.futureField, undefined);

  assert.equal(windowA.module.saveSettings(), true);
  const saved = storage.json();
  assert.equal(saved.theme, 'system');
  assert.equal(saved.fontSize, 21);
  assert.equal(Object.hasOwn(saved, 'futureField'), false, 'saving after deletion does not resurrect the old snapshot');
});

test('invalid stored data and unavailable storage never poison or wipe preferences', () => {
  const storage = new MemoryStorage({
    [SETTINGS_KEY]: JSON.stringify({ theme: 'dark', fontSize: 18, futureField: { keep: 1 } }),
  });
  const { module, root, window: hostWindow } = instantiate(storage, fakeMedia(false));

  // The event payload is malformed, but storage already holds a newer valid value.
  storage.setItem(SETTINGS_KEY, JSON.stringify({ theme: 'light', fontSize: 20, futureField: { keep: 1 } }));
  const writesAfterWrite = storage.writes;
  hostWindow.dispatch('storage', storageEvent(storage, '{broken'));
  assert.equal(module.settings.theme, 'light', 'latest valid storage wins over a malformed event payload');
  assert.equal(module.settings.fontSize, 20);
  assert.deepEqual(module.settings.futureField, { keep: 1 });
  assert.equal(storage.writes, writesAfterWrite);

  // Malformed stored JSON is ignored; the window keeps its last valid state.
  storage.entries.set(SETTINGS_KEY, '{still-broken');
  hostWindow.dispatch('storage', storageEvent(storage, '{still-broken'));
  assert.equal(module.settings.theme, 'light');
  assert.equal(module.settings.fontSize, 20);
  assert.equal(storage.writes, writesAfterWrite);

  // Invalid field values in the latest storage are sanitized, not trusted.
  const invalid = JSON.stringify({ theme: 'neon', fontSize: 999, codeFontSize: 'bad', codeFontFamily: 'Mono' });
  storage.setItem(SETTINGS_KEY, invalid);
  hostWindow.dispatch('storage', storageEvent(storage, invalid));
  assert.equal(module.settings.theme, 'system');
  assert.equal(module.settings.fontSize, 22);
  assert.equal(module.settings.codeFontSize, 11);
  assert.equal(module.settings.codeFontFamily, 'Mono');
  assert.equal(root.properties.get('--content-font-size'), '22px');

  // A failing storage read is not a deletion and must not wipe local state.
  const readable = storage.getItem.bind(storage);
  const writesBeforeReadFailure = storage.writes;
  storage.getItem = () => { throw new Error('storage unavailable'); };
  hostWindow.dispatch('storage', storageEvent(storage, JSON.stringify({ theme: 'light' })));
  storage.getItem = readable;
  assert.equal(module.settings.theme, 'system', 'unreadable storage leaves in-memory preferences untouched');
  assert.equal(module.settings.codeFontFamily, 'Mono');
  assert.equal(storage.writes, writesBeforeReadFailure);

  // A later valid write recovers normally and preserves unknown future keys.
  storage.setItem(SETTINGS_KEY, JSON.stringify({ theme: 'dark', fontSize: 17, futureField: { keep: 2 } }));
  hostWindow.dispatch('storage', storageEvent(storage, storage.raw()));
  assert.equal(module.settings.theme, 'dark');
  assert.equal(module.settings.fontSize, 17);
  assert.deepEqual(module.settings.futureField, { keep: 2 });
});

test('applied preference changes notify open views without writing back', () => {
  const storage = new MemoryStorage();
  const { module, window: hostWindow } = instantiate(storage, fakeMedia(false));
  storage.setItem(SETTINGS_KEY, JSON.stringify({ theme: 'dark' }));
  const writesAfterWrite = storage.writes;
  hostWindow.dispatched.length = 0;

  hostWindow.dispatch('storage', storageEvent(storage, storage.raw()));
  assert.equal(storage.writes, writesAfterWrite, 'notification never echoes to storage');
  assert.equal(hostWindow.dispatched.filter(event => event?.type === PREFERENCES_CHANGED_EVENT).length, 1);

  hostWindow.dispatched.length = 0;
  module.settings.fontSize = 19;
  assert.equal(module.saveSettings(), true);
  assert.equal(hostWindow.dispatched.filter(event => event?.type === PREFERENCES_CHANGED_EVENT).length, 1);
});

test('invalid caller values are sanitized before persistence and can be saved again', () => {
  const storage = new MemoryStorage();
  const { module, root } = instantiate(storage);
  module.settings.fontSize = 'not-a-number';
  module.settings.codeFontSize = 99;
  module.settings.theme = 'bogus';
  assert.equal(module.saveSettings(), true);
  const stored = storage.json();
  assert.equal(stored.fontSize, 14);
  assert.equal(stored.codeFontSize, 16);
  assert.equal(stored.theme, 'system');
  assert.equal(module.settings.fontSize, 14);
  assert.equal(root.properties.get('--content-font-size'), '14px');
  module.settings.fontSize = 15;
  assert.equal(module.saveSettings(), true);
  assert.equal(storage.json().fontSize, 15);
});

test('MindSpace preference helpers merge patches and preserve shared fields', () => {
  const storage = new MemoryStorage({
    [SETTINGS_KEY]: JSON.stringify({ theme: 'dark', textFontFamily: 'Georgia', fontSize: 17 }),
  });
  const saved = savePreferenceFields(storage, { theme: 'light' });
  assert.equal(saved.theme, 'light');
  assert.equal(saved.textFontFamily, 'Georgia');
  assert.equal(saved.fontSize, 17);
  assert.deepEqual(storage.json(), saved);

  const corrupt = new MemoryStorage({ [SETTINGS_KEY]: 'not json' });
  const recovered = savePreferenceFields(corrupt, { theme: 'dark' });
  assert.equal(recovered.theme, 'dark');
  assert.equal(parseStoredSettings(corrupt.raw()).theme, 'dark');

  const merged = mergeSettingsPatch({ theme: 'dark', fontSize: 17 }, { fontSize: 19 });
  assert.equal(merged.theme, 'dark');
  assert.equal(merged.fontSize, 19);
  assert.equal(resolveThemePreference('system', true), 'dark');
  assert.equal(resolveThemePreference('light', true), 'light');
  const vars = contentFontVariables(normalizeSettings({ fontSize: 16, codeFontFamily: 'Mono' }), {
    text: 'sans-serif', code: 'monospace', terminal: 'monospace',
  });
  assert.equal(vars['--content-font-size'], '16px');
  assert.equal(vars['--content-font-delta'], '2px');
  assert.equal(vars['--font-code'], 'Mono, monospace');
  assert.equal(vars['--font-text'], 'sans-serif');
});

test('MindSpace window applies shared preferences before its async initialization and merges theme saves', {
  skip: !existsSync(new URL('../src/mindspace-window.mjs', import.meta.url))
    ? 'MindSpace window source is outside this paused acceptance scope'
    : false,
}, () => {
  const source = readFileSync(new URL('../src/mindspace-window.mjs', import.meta.url), 'utf8');
  assert.match(source, /from '\.\/renderer-preferences\.mjs'/);
  const initializeAt = source.indexOf('async function initialize()');
  const firstApplyAt = source.indexOf('applyPreferences();');
  assert.ok(initializeAt > 0 && firstApplyAt > 0);
  assert.ok(firstApplyAt < initializeAt, 'theme/font preferences must apply before the async connection probe');
  assert.ok(source.includes('savePreferenceFields(storage, { theme: next })'), 'theme toggles merge into the shared key');
  assert.ok(source.includes("window.addEventListener('storage'"), 'MindSpace follows shared preference updates');
});
