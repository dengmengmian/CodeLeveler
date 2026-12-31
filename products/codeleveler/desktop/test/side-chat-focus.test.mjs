import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const source = readFileSync(join(here, '..', 'src', 'side-chat.mjs'), 'utf8');

function extractFocus() {
  const start = source.indexOf('function focus(tab) {');
  assert.ok(start >= 0, 'side-chat.mjs must define function focus(tab)');
  let depth = 0;
  for (let i = source.indexOf('{', start); i < source.length; i += 1) {
    if (source[i] === '{') depth += 1;
    else if (source[i] === '}') {
      depth -= 1;
      if (depth === 0) return source.slice(start, i + 1);
    }
  }
  throw new Error('unterminated focus function');
}

const focusSource = extractFocus();

function makeFocus(records, disposed = false) {
  return new Function('records', 'disposed', `${focusSource}\nreturn focus;`)(records, disposed);
}

function makeFrame({ connected = true, hidden = false, doc = undefined } = {}) {
  const calls = { listeners: [], frameFocus: [] };
  const frame = {
    isConnected: connected,
    hidden,
    contentDocument: doc,
    addEventListener(...args) { calls.listeners.push(args); },
    focus(...args) { calls.frameFocus.push(args); },
  };
  return { frame, calls };
}

function makeDoc(input) {
  const doc = {
    activeElement: null,
    getElementById(id) { return id === 'message' ? input : null; },
  };
  if (input) {
    input.focus = (options) => {
      input.focusCalls = (input.focusCalls ?? 0) + 1;
      input.lastOptions = options;
      doc.activeElement = input;
    };
  }
  return doc;
}

function setup({ record = {}, frameOptions = {}, input = {} } = {}) {
  const doc = makeDoc(input);
  const { frame, calls } = makeFrame({ doc, ...frameOptions });
  const fullRecord = { closed: false, frameHidden: false, frame, ...record };
  const records = new Map([['tab-1', fullRecord]]);
  const focus = makeFocus(records);
  return { focus, frame, calls, input, doc, records, fullRecord };
}

test('unready frame (no contentDocument) returns false without throwing', () => {
  const { focus, input, calls } = setup({ frameOptions: { doc: null } });
  assert.equal(focus({ id: 'tab-1' }), false);
  assert.equal(input.focusCalls ?? 0, 0);
  assert.deepEqual(calls.listeners, []);
  assert.deepEqual(calls.frameFocus, []);
});

test('missing message input returns false', () => {
  const { focus } = setup({ input: null });
  assert.equal(focus({ id: 'tab-1' }), false);
});

test('disconnected frame returns false and does not focus', () => {
  const { focus, input, calls } = setup({ frameOptions: { connected: false } });
  assert.equal(focus({ id: 'tab-1' }), false);
  assert.equal(input.focusCalls ?? 0, 0);
  assert.deepEqual(calls.listeners, []);
  assert.deepEqual(calls.frameFocus, []);
});

test('hidden frame returns false and does not focus', () => {
  const { focus, input } = setup({ frameOptions: { hidden: true } });
  assert.equal(focus({ id: 'tab-1' }), false);
  assert.equal(input.focusCalls ?? 0, 0);
});

test('frameHidden record returns false and does not focus', () => {
  const { focus, input } = setup({ record: { frameHidden: true } });
  assert.equal(focus({ id: 'tab-1' }), false);
  assert.equal(input.focusCalls ?? 0, 0);
});

test('closed or missing record returns false', () => {
  const closed = setup({ record: { closed: true } });
  assert.equal(closed.focus({ id: 'tab-1' }), false);
  assert.equal(closed.input.focusCalls ?? 0, 0);
  const missing = setup();
  assert.equal(missing.focus({ id: 'other' }), false);
  assert.equal(missing.input.focusCalls ?? 0, 0);
});

test('real focus focuses input without scrolling and returns true from activeElement', () => {
  const { focus, input, calls } = setup();
  assert.equal(focus({ id: 'tab-1' }), true);
  assert.equal(input.focusCalls, 1);
  assert.deepEqual(input.lastOptions, { preventScroll: true });
  assert.deepEqual(calls.listeners, []);
  assert.deepEqual(calls.frameFocus, []);
});

test('focus that does not take effect reports false (no fake success)', () => {
  const { focus, input, doc } = setup();
  input.focus = () => {};
  doc.activeElement = null;
  assert.equal(focus({ id: 'tab-1' }), false);
});

test('never registers load listeners and never calls frame.focus', () => {
  const { focus, calls } = setup();
  focus({ id: 'tab-1' });
  assert.equal(calls.listeners.length, 0);
  assert.equal(calls.frameFocus.length, 0);
  assert.doesNotMatch(focusSource, /addEventListener/);
  assert.doesNotMatch(focusSource, /frame\.focus\s*\(/);
  assert.doesNotMatch(focusSource, /\bcatch\b/);
});
