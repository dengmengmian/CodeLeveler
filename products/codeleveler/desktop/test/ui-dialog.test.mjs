// Behavior tests for the shared dialog and tablist primitives. They run on
// node:test with a tiny fake DOM so no browser or dependency is required.

import test from 'node:test';
import assert from 'node:assert/strict';
import { openDialog, closeDialog, confirmDialog, wireTabs } from '../src/ui.mjs';

/* --------------------------------------------------------------- fake DOM */

class FakeEvent {
  constructor(type, init = {}) {
    this.type = String(type);
    this.bubbles = init.bubbles ?? false;
    this.cancelable = init.cancelable ?? false;
    this.key = init.key;
    this.button = init.button ?? 0;
    this.altKey = init.altKey ?? false;
    this.ctrlKey = init.ctrlKey ?? false;
    this.metaKey = init.metaKey ?? false;
    this.shiftKey = init.shiftKey ?? false;
    this.target = null;
    this.currentTarget = null;
    this.defaultPrevented = false;
    this._stopped = false;
    this._immediateStopped = false;
  }

  preventDefault() {
    if (this.cancelable) this.defaultPrevented = true;
  }

  stopPropagation() {
    this._stopped = true;
  }

  stopImmediatePropagation() {
    this._stopped = true;
    this._immediateStopped = true;
  }
}

class FakeTarget {
  constructor() {
    this._listeners = new Map();
  }

  addEventListener(type, listener, options = {}) {
    if (typeof listener !== 'function') return;
    const opts = typeof options === 'boolean' ? { capture: options } : (options ?? {});
    if (opts.signal?.aborted) return;
    const capture = !!opts.capture;
    const entries = this._listeners.get(type) ?? [];
    if (entries.some(entry => entry.listener === listener && entry.capture === capture)) return;
    entries.push({ listener, capture, once: !!opts.once });
    this._listeners.set(type, entries);
    if (opts.signal) {
      opts.signal.addEventListener('abort', () => this.removeEventListener(type, listener, opts), { once: true });
    }
  }

  removeEventListener(type, listener, options = {}) {
    const opts = typeof options === 'boolean' ? { capture: options } : (options ?? {});
    const capture = !!opts.capture;
    const entries = this._listeners.get(type);
    if (!entries) return;
    const remaining = entries.filter(entry => !(entry.listener === listener && entry.capture === capture));
    if (remaining.length) this._listeners.set(type, remaining);
    else this._listeners.delete(type);
  }

  _fire(event, capture) {
    if (!capture && this === event.target) {
      const handler = this[`on${event.type}`];
      if (typeof handler === 'function') handler.call(this, event);
    }
    const entries = [...(this._listeners.get(event.type) ?? [])];
    event.currentTarget = this;
    for (const entry of entries) {
      if (entry.capture !== capture) continue;
      if (entry.once) this.removeEventListener(event.type, entry.listener, { capture: entry.capture });
      entry.listener.call(this, event);
      if (event._immediateStopped) break;
    }
  }

  dispatchEvent(event) {
    event.target = this;
    this._fire(event, true);
    if (!event._stopped && !event._immediateStopped) this._fire(event, false);
    return !event.defaultPrevented;
  }
}

function matchSimple(element, selector) {
  if (!selector || !(element instanceof FakeElement)) return false;
  let rest = selector;
  const tag = rest.match(/^[a-zA-Z][a-zA-Z0-9-]*/);
  if (tag) {
    if (element.localName !== tag[0].toLowerCase()) return false;
    rest = rest.slice(tag[0].length);
  }
  while (rest.length) {
    let match;
    if ((match = rest.match(/^#([\w-]+)/))) {
      if (element.id !== match[1]) return false;
    } else if ((match = rest.match(/^\.([\w-]+)/))) {
      if (!element.classList.contains(match[1])) return false;
    } else if ((match = rest.match(/^\[([\w-]+)(?:=(?:"([^"]*)"|'([^']*)'|([^\]]*)))?\]/))) {
      const attr = match[1].toLowerCase();
      const expected = match[2] ?? match[3] ?? match[4];
      if (!element.hasAttribute(attr)) return false;
      if (expected !== undefined && element.getAttribute(attr) !== expected) return false;
    } else {
      return false;
    }
    rest = rest.slice(match[0].length);
  }
  return true;
}

class FakeElement extends FakeTarget {
  constructor(tagName, ownerDocument) {
    super();
    this.tagName = String(tagName).toUpperCase();
    this.localName = String(tagName).toLowerCase();
    this.ownerDocument = ownerDocument;
    this.parentNode = null;
    this._children = [];
    this._attributes = new Map();
    this.style = {};
    this.dataset = {};
    this.hidden = false;
    this.disabled = false;
    this.textContent = '';
    this.type = '';
    this.open = false;
    this.isContentEditable = false;
    this._rect = { left: 0, top: 0, right: 120, bottom: 24, width: 120, height: 24 };
    this._deferClose = false;
    this._pendingClose = false;
    this._showModalCalls = 0;
    this._focusCalls = 0;
  }

  get parentElement() {
    return this.parentNode instanceof FakeElement ? this.parentNode : null;
  }

  get children() {
    return this._children;
  }

  get isConnected() {
    let node = this;
    while (node) {
      if (node === this.ownerDocument) return true;
      node = node.parentNode;
    }
    return false;
  }

  get id() {
    return this.getAttribute('id') ?? '';
  }

  set id(value) {
    this.setAttribute('id', value);
  }

  get className() {
    return this.getAttribute('class') ?? '';
  }

  set className(value) {
    this.setAttribute('class', value ?? '');
  }

  get classList() {
    const element = this;
    return {
      add(...names) {
        const set = new Set(element.className.split(/\s+/).filter(Boolean));
        for (const name of names) if (name) set.add(name);
        element.setAttribute('class', [...set].join(' '));
      },
      remove(...names) {
        const set = new Set(element.className.split(/\s+/).filter(Boolean));
        for (const name of names) set.delete(name);
        element.setAttribute('class', [...set].join(' '));
      },
      contains(name) {
        return element.className.split(/\s+/).includes(name);
      },
      toggle(name, force) {
        const next = force === undefined ? !this.contains(name) : !!force;
        if (next) this.add(name);
        else this.remove(name);
        return next;
      },
    };
  }

  setAttribute(name, value) {
    this._attributes.set(String(name).toLowerCase(), String(value));
  }

  getAttribute(name) {
    const value = this._attributes.get(String(name).toLowerCase());
    return value === undefined ? null : value;
  }

  hasAttribute(name) {
    return this._attributes.has(String(name).toLowerCase());
  }

  removeAttribute(name) {
    this._attributes.delete(String(name).toLowerCase());
  }

  append(...nodes) {
    for (const node of nodes) {
      if (!node) continue;
      if (node instanceof FakeElement) {
        node.remove();
        node.parentNode = this;
        this._children.push(node);
      } else {
        this.textContent += String(node);
      }
    }
  }

  replaceChildren(...nodes) {
    for (const child of [...this._children]) child.remove();
    this.append(...nodes);
  }

  remove() {
    const parent = this.parentNode;
    if (!parent) return;
    const active = this.ownerDocument?._activeElement;
    if (active && (active === this || this.contains(active))) {
      this.ownerDocument._activeElement = this.ownerDocument.body;
    }
    if (parent._children) parent._children = parent._children.filter(child => child !== this);
    this.parentNode = null;
  }

  contains(node) {
    let current = node;
    while (current) {
      if (current === this) return true;
      current = current.parentNode;
    }
    return false;
  }

  matches(selector) {
    return String(selector).split(',').some(part => matchSimple(this, part.trim()));
  }

  closest(selector) {
    let node = this;
    while (node instanceof FakeElement) {
      if (node.matches(selector)) return node;
      node = node.parentElement;
    }
    return null;
  }

  querySelectorAll(selector) {
    const out = [];
    const walk = element => {
      for (const child of element._children) {
        if (child.matches(selector)) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }

  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }

  focus() {
    this._focusCalls += 1;
    if (!this.isConnected || this.disabled || this.hidden) return;
    this.ownerDocument._activeElement = this;
  }

  click() {
    if (!this.isConnected || this.disabled) return;
    this.dispatchEvent(new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
  }

  getBoundingClientRect() {
    return { ...this._rect };
  }

  getClientRects() {
    return this._rect.width > 0 && this._rect.height > 0 ? [{ ...this._rect }] : [];
  }

  dispatchEvent(event) {
    event.target = this;
    const path = [];
    let node = this;
    while (node) {
      path.push(node);
      if (node === this.ownerDocument) break;
      node = node.parentNode;
    }
    for (let i = path.length - 1; i >= 0; i -= 1) {
      if (event._stopped) break;
      path[i]._fire(event, true);
    }
    if (!event._stopped && !event._immediateStopped) this._fire(event, false);
    if (event.bubbles && !event._stopped) {
      for (let i = 1; i < path.length; i += 1) {
        if (event._stopped) break;
        path[i]._fire(event, false);
      }
    }
    return !event.defaultPrevented;
  }

  showModal() {
    if (this.open) throw new Error('InvalidStateError: dialog already open');
    this._showModalCalls += 1;
    this.open = true;
    const autofocus = this.querySelector('[autofocus]');
    if (autofocus && !autofocus.disabled) {
      autofocus.focus();
      return;
    }
    const focusable = this.querySelectorAll('button, [href], input, select, textarea, [tabindex]')
      .find(node => !node.disabled && node.getAttribute('tabindex') !== '-1');
    if (focusable) {
      focusable.focus();
      return;
    }
    if (!this.hasAttribute('tabindex')) this.setAttribute('tabindex', '-1');
    this.focus();
  }

  close() {
    if (!this.open) return;
    this.open = false;
    if (this._deferClose) {
      this._pendingClose = true;
      return;
    }
    this._dispatchClose();
  }

  flushClose() {
    if (!this._pendingClose) return;
    this._pendingClose = false;
    this._dispatchClose();
  }

  _dispatchClose() {
    this.dispatchEvent(new FakeEvent('close', { bubbles: false, cancelable: false }));
  }
}

class FakeDocument extends FakeTarget {
  constructor() {
    super();
    this.body = new FakeElement('body', this);
    this.body.parentNode = this;
    this.documentElement = this.body;
    this._activeElement = this.body;
  }

  get activeElement() {
    return this._activeElement;
  }

  createElement(tag) {
    return new FakeElement(tag, this);
  }

  createElementNS(_namespace, tag) {
    return new FakeElement(tag, this);
  }

  querySelector(selector) {
    if (this.body.matches(selector)) return this.body;
    return this.body.querySelector(selector);
  }

  querySelectorAll(selector) {
    return this.body.querySelectorAll(selector);
  }

  getElementById(id) {
    return this.body.querySelector(`#${id}`);
  }
}

class FakeWindow extends FakeTarget {
  constructor() {
    super();
    this.events = [];
  }

  dispatchEvent(event) {
    this.events.push(event.type);
    return super.dispatchEvent(event);
  }
}

Object.defineProperty(globalThis, 'Event', { value: FakeEvent, configurable: true, writable: true });

/* --------------------------------------------------------------- helpers */

function installDom() {
  const document = new FakeDocument();
  const window = new FakeWindow();
  globalThis.document = document;
  globalThis.window = window;
  return { document, window };
}

function h(tag, { className, text, id } = {}) {
  const node = globalThis.document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  if (id) node.id = id;
  return node;
}

function fire(target, type, init = {}) {
  const event = new FakeEvent(type, init);
  target.dispatchEvent(event);
  return event;
}

function zeroRect() {
  return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
}

function listenerCount(target, type) {
  return (target._listeners.get(type) ?? []).length;
}

function makeDialog() {
  const dialog = h('dialog', { className: 'modal' });
  const card = h('div', { className: 'modal-card' });
  const cancel = h('button', { className: 'button secondary', text: '取消' });
  const confirm = h('button', { className: 'button primary', text: '确认' });
  cancel.type = 'button';
  confirm.type = 'button';
  card.append(cancel, confirm);
  dialog.append(card);
  return { dialog, card, cancel, confirm };
}

function makeTrigger(container = globalThis.document.body) {
  const trigger = h('button', { text: '打开' });
  container.append(trigger);
  return trigger;
}

/* ---------------------------------------------------------- openDialog */

test('openDialog mounts a detached dialog, shows it modal and focuses initialFocus', () => {
  const { document, window } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, confirm } = makeDialog();
  assert.equal(dialog.isConnected, false);

  const result = openDialog(dialog, { initialFocus: confirm });

  assert.equal(result, dialog);
  assert.equal(dialog.isConnected, true);
  assert.equal(dialog.parentNode, document.body);
  assert.equal(dialog.open, true);
  assert.equal(dialog._showModalCalls, 1);
  assert.equal(document.activeElement, confirm);
  assert.deepEqual(window.events, ['ui-overlay-change']);
});

test('openDialog accepts selector and function initialFocus targets inside the dialog', () => {
  const { document } = installDom();
  const { dialog, confirm } = makeDialog();
  confirm.id = 'confirm-action';

  openDialog(dialog, { initialFocus: '#confirm-action' });
  assert.equal(document.activeElement, confirm);
  closeDialog(dialog);

  openDialog(dialog, { initialFocus: () => dialog.querySelectorAll('button')[0] });
  assert.equal(document.activeElement, dialog.querySelectorAll('button')[0]);
  closeDialog(dialog);
});

test('openDialog keeps initial focus inside the dialog and falls back to the first focusable', () => {
  const { document } = installDom();
  const outside = h('button', { text: 'outside' });
  document.body.append(outside);
  const { dialog, cancel } = makeDialog();

  openDialog(dialog, { initialFocus: outside });

  assert.notEqual(document.activeElement, outside);
  assert.equal(document.activeElement, cancel);
});

test('openDialog focuses the dialog itself when it has no focusable child', () => {
  const { document } = installDom();
  const dialog = h('dialog');
  dialog.append(h('p', { text: '正文' }));

  openDialog(dialog);

  assert.equal(document.activeElement, dialog);
  assert.equal(dialog.getAttribute('tabindex'), '-1');
});

test('openDialog respects [autofocus] when initialFocus is omitted', () => {
  const { document } = installDom();
  const { dialog, confirm } = makeDialog();
  confirm.setAttribute('autofocus', '');

  openDialog(dialog);

  assert.equal(document.activeElement, confirm);
});

test('openDialog skips a disabled initialFocus target', () => {
  const { document } = installDom();
  const { dialog, cancel, confirm } = makeDialog();
  confirm.disabled = true;

  openDialog(dialog, { initialFocus: confirm });

  assert.equal(document.activeElement, cancel);
});

test('openDialog restores focus to the original trigger on close', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  const message = h('button', { id: 'message' });
  document.body.append(message);
  trigger.focus();
  const { dialog, confirm } = makeDialog();

  openDialog(dialog, { initialFocus: confirm });
  assert.equal(document.activeElement, confirm);
  closeDialog(dialog, 'done');

  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, trigger);
});

test('openDialog restores focus synchronously before a deferred close event', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, confirm } = makeDialog();
  dialog._deferClose = true;
  const reasons = [];

  openDialog(dialog, { initialFocus: confirm, onClose: reason => reasons.push(reason) });
  closeDialog(dialog, 'done');

  assert.equal(document.activeElement, trigger);
  assert.deepEqual(reasons, ['done']);
  dialog.flushClose();
  assert.deepEqual(reasons, ['done']);
  assert.equal(document.activeElement, trigger);
});

test('openDialog falls back to #message and then #new-session when the trigger is gone', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  const message = h('button', { id: 'message' });
  const newSession = h('button', { id: 'new-session' });
  document.body.append(message, newSession);
  trigger.focus();
  const { dialog, confirm } = makeDialog();

  openDialog(dialog, { initialFocus: confirm });
  trigger.remove();
  closeDialog(dialog);
  assert.equal(document.activeElement, message);

  message._rect = zeroRect();
  openDialog(dialog, { initialFocus: confirm });
  closeDialog(dialog);
  assert.equal(document.activeElement, newSession);

  newSession._rect = zeroRect();
  openDialog(dialog, { initialFocus: confirm });
  assert.doesNotThrow(() => closeDialog(dialog));
  assert.notEqual(document.activeElement, message);
  assert.notEqual(document.activeElement, newSession);
});

test('openDialog ignores a trigger inside an inert subtree', () => {
  const { document } = installDom();
  const panel = h('div');
  document.body.append(panel);
  panel.setAttribute('inert', '');
  const trigger = makeTrigger(panel);
  const message = h('button', { id: 'message' });
  document.body.append(message);
  trigger.focus();
  const { dialog, confirm } = makeDialog();

  openDialog(dialog, { initialFocus: confirm });
  closeDialog(dialog);

  assert.equal(document.activeElement, message);
});

test('openDialog honours explicit returnFocus element, selector and function', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  const other = h('button', { id: 'other' });
  document.body.append(other);
  const { dialog, confirm } = makeDialog();

  trigger.focus();
  openDialog(dialog, { initialFocus: confirm, returnFocus: other });
  closeDialog(dialog);
  assert.equal(document.activeElement, other);

  trigger.focus();
  openDialog(dialog, { initialFocus: confirm, returnFocus: '#other' });
  closeDialog(dialog);
  assert.equal(document.activeElement, other);

  trigger.focus();
  openDialog(dialog, { initialFocus: confirm, returnFocus: () => other });
  closeDialog(dialog);
  assert.equal(document.activeElement, other);

  trigger.focus();
  openDialog(dialog, { initialFocus: confirm, returnFocus: '#missing' });
  closeDialog(dialog);
  assert.equal(document.activeElement, trigger);
});

test('openDialog cancel closes with reason, restores focus and preserves existing callbacks', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel } = makeDialog();
  let existingCancel = 0;
  let existingClose = 0;
  let propertyClose = 0;
  dialog.addEventListener('cancel', () => { existingCancel += 1; });
  dialog.addEventListener('close', () => { existingClose += 1; });
  dialog.onclose = () => { propertyClose += 1; };
  const originalOnclose = dialog.onclose;
  const reasons = [];

  openDialog(dialog, { initialFocus: cancel, onClose: reason => reasons.push(reason) });
  assert.equal(dialog.onclose, originalOnclose);

  const event = fire(dialog, 'cancel', { cancelable: true });

  assert.equal(event.defaultPrevented, true);
  assert.equal(dialog.open, false);
  assert.deepEqual(reasons, ['cancel']);
  assert.equal(existingCancel, 1);
  assert.equal(existingClose, 1);
  assert.equal(propertyClose, 1);
  assert.equal(document.activeElement, trigger);
});

test('openDialog keeps a dialog open when a cancel listener already prevented default', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, confirm } = makeDialog();
  let busy = true;
  let guard = 0;
  dialog.addEventListener('cancel', event => {
    guard += 1;
    if (busy) event.preventDefault();
  });
  const reasons = [];

  openDialog(dialog, { initialFocus: confirm, closeOnBackdrop: true, onClose: reason => reasons.push(reason) });
  const blocked = fire(dialog, 'cancel', { cancelable: true });

  assert.equal(guard, 1);
  assert.equal(blocked.defaultPrevented, true);
  assert.equal(dialog.open, true);
  assert.deepEqual(reasons, []);
  assert.equal(document.activeElement, confirm);

  busy = false;
  const allowed = fire(dialog, 'cancel', { cancelable: true });

  assert.equal(guard, 2);
  assert.equal(allowed.defaultPrevented, true);
  assert.equal(dialog.open, false);
  assert.deepEqual(reasons, ['cancel']);
  assert.equal(document.activeElement, trigger);
  assert.equal(listenerCount(dialog, 'cancel'), 1);
  assert.equal(listenerCount(dialog, 'close'), 0);
  assert.equal(listenerCount(dialog, 'click'), 0);
  assert.equal(listenerCount(dialog, 'pointerdown'), 0);
});

test('openDialog ignores the stale close event after cancel', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel } = makeDialog();
  dialog._deferClose = true;
  const reasons = [];

  openDialog(dialog, { initialFocus: cancel, onClose: reason => reasons.push(reason) });
  fire(dialog, 'cancel', { cancelable: true });
  assert.deepEqual(reasons, ['cancel']);
  assert.equal(dialog.open, false);

  dialog.flushClose();
  assert.deepEqual(reasons, ['cancel']);
  assert.equal(document.activeElement, trigger);
});

test('openDialog handles an external native close and restores focus', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, confirm } = makeDialog();
  dialog._deferClose = true;
  const reasons = [];

  openDialog(dialog, { initialFocus: confirm, onClose: reason => reasons.push(reason) });
  dialog.close();
  assert.equal(dialog.open, false);
  assert.deepEqual(reasons, []);

  dialog.flushClose();
  assert.deepEqual(reasons, ['close']);
  assert.equal(document.activeElement, trigger);
  assert.equal(dialog.isConnected, true);
});

test('openDialog leaves backdrop clicks inert unless closeOnBackdrop is enabled', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel } = makeDialog();
  const reasons = [];

  openDialog(dialog, { initialFocus: cancel, onClose: reason => reasons.push(reason) });
  fire(dialog, 'pointerdown', { bubbles: true, cancelable: true });
  fire(dialog, 'click', { bubbles: true, cancelable: true, button: 0 });
  assert.equal(dialog.open, true);
  assert.deepEqual(reasons, []);
  closeDialog(dialog);
});

test('openDialog closes on a backdrop click when closeOnBackdrop is enabled', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel } = makeDialog();
  const reasons = [];

  openDialog(dialog, { initialFocus: cancel, closeOnBackdrop: true, onClose: reason => reasons.push(reason) });
  fire(dialog, 'pointerdown', { bubbles: true, cancelable: true });
  fire(dialog, 'click', { bubbles: true, cancelable: true, button: 0 });

  assert.equal(dialog.open, false);
  assert.deepEqual(reasons, ['backdrop']);
  assert.equal(document.activeElement, trigger);
});

test('openDialog backdrop ignores inner clicks, drags and non-primary buttons', () => {
  const { document } = installDom();
  const { dialog, cancel } = makeDialog();
  const reasons = [];

  openDialog(dialog, { initialFocus: cancel, closeOnBackdrop: true, onClose: reason => reasons.push(reason) });

  fire(cancel, 'pointerdown', { bubbles: true, cancelable: true });
  fire(cancel, 'click', { bubbles: true, cancelable: true, button: 0 });
  assert.equal(dialog.open, true);

  fire(cancel, 'pointerdown', { bubbles: true, cancelable: true });
  fire(dialog, 'click', { bubbles: true, cancelable: true, button: 0 });
  assert.equal(dialog.open, true);

  fire(dialog, 'pointerdown', { bubbles: true, cancelable: true });
  fire(dialog, 'click', { bubbles: true, cancelable: true, button: 2 });
  assert.equal(dialog.open, true);

  fire(dialog, 'click', { bubbles: true, cancelable: true, button: 0 });
  assert.equal(dialog.open, true);

  assert.deepEqual(reasons, []);
  closeDialog(dialog);
});

test('openDialog removeOnClose controls whether the dialog stays mounted', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel, confirm } = makeDialog();

  openDialog(dialog, { initialFocus: confirm });
  closeDialog(dialog);
  assert.equal(dialog.isConnected, true);

  openDialog(dialog, { initialFocus: cancel });
  assert.equal(document.activeElement, cancel);
  closeDialog(dialog);

  openDialog(dialog, { initialFocus: confirm, removeOnClose: true });
  closeDialog(dialog);
  assert.equal(dialog.isConnected, false);
  assert.equal(document.activeElement, trigger);

  openDialog(dialog, { initialFocus: confirm, removeOnClose: true });
  assert.equal(dialog.isConnected, true);
  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, confirm);
  closeDialog(dialog);
  assert.equal(dialog.isConnected, false);
});

test('openDialog is idempotent while the same dialog is already open', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel, confirm } = makeDialog();
  const firstReasons = [];
  const secondReasons = [];

  openDialog(dialog, { initialFocus: cancel, closeOnBackdrop: true, onClose: reason => firstReasons.push(reason) });
  const counts = {
    cancel: listenerCount(dialog, 'cancel'),
    close: listenerCount(dialog, 'close'),
    click: listenerCount(dialog, 'click'),
    pointerdown: listenerCount(dialog, 'pointerdown'),
  };

  openDialog(dialog, { initialFocus: confirm, closeOnBackdrop: true, onClose: reason => secondReasons.push(reason) });

  assert.equal(dialog._showModalCalls, 1);
  assert.equal(document.activeElement, cancel);
  assert.equal(listenerCount(dialog, 'cancel'), counts.cancel);
  assert.equal(listenerCount(dialog, 'close'), counts.close);
  assert.equal(listenerCount(dialog, 'click'), counts.click);
  assert.equal(listenerCount(dialog, 'pointerdown'), counts.pointerdown);

  closeDialog(dialog, 'once');
  assert.deepEqual(firstReasons, ['once']);
  assert.deepEqual(secondReasons, []);
});

test('openDialog removes its listeners after close and keeps pre-existing ones', () => {
  const { document } = installDom();
  const { dialog } = makeDialog();
  const existing = () => {};
  dialog.addEventListener('cancel', existing);
  dialog.addEventListener('close', existing);

  openDialog(dialog, { closeOnBackdrop: true });
  assert.equal(listenerCount(dialog, 'cancel'), 2);
  assert.equal(listenerCount(dialog, 'close'), 2);
  assert.equal(listenerCount(dialog, 'click'), 1);
  assert.equal(listenerCount(dialog, 'pointerdown'), 1);

  closeDialog(dialog);

  assert.equal(listenerCount(dialog, 'cancel'), 1);
  assert.equal(listenerCount(dialog, 'close'), 1);
  assert.equal(listenerCount(dialog, 'click'), 0);
  assert.equal(listenerCount(dialog, 'pointerdown'), 0);
});

test('openDialog reopens a dialog whose deferred close event has not arrived yet', () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();
  const { dialog, cancel, confirm } = makeDialog();
  dialog._deferClose = true;
  const reasons = [];

  openDialog(dialog, { initialFocus: cancel, onClose: reason => reasons.push(`first:${reason}`) });
  dialog.close();
  openDialog(dialog, { initialFocus: confirm, onClose: reason => reasons.push(`second:${reason}`) });

  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, confirm);
  assert.deepEqual(reasons, ['first:close']);

  dialog.flushClose();
  assert.equal(dialog.open, true);
  assert.deepEqual(reasons, ['first:close']);

  closeDialog(dialog, 'bye');
  assert.equal(dialog.open, false);
  assert.deepEqual(reasons, ['first:close', 'second:bye']);
  assert.equal(document.activeElement, trigger);
});

test('openDialog manages an already open dialog without calling showModal twice', () => {
  const { document } = installDom();
  const { dialog, cancel } = makeDialog();
  document.body.append(dialog);
  dialog.showModal();
  assert.equal(dialog._showModalCalls, 1);

  openDialog(dialog, { initialFocus: cancel });
  assert.equal(dialog._showModalCalls, 1);
  assert.equal(listenerCount(dialog, 'cancel'), 1);

  closeDialog(dialog);
  assert.equal(dialog.open, false);
  assert.equal(listenerCount(dialog, 'cancel'), 0);
});

test('closeDialog falls back to native close when no session is active', () => {
  const { document } = installDom();
  const { dialog } = makeDialog();
  document.body.append(dialog);
  dialog.showModal();

  assert.equal(closeDialog(dialog), false);
  assert.equal(dialog.open, false);
});

test('openDialog rejects elements that are not native dialogs', () => {
  installDom();
  assert.throws(() => openDialog(null), TypeError);
  assert.throws(() => openDialog(undefined), TypeError);
  assert.throws(() => openDialog(h('div')), TypeError);
});

/* --------------------------------------------------------- confirmDialog */

test('confirmDialog resolves true on confirm, removes itself and restores the trigger', async () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  const message = h('button', { id: 'message' });
  document.body.append(message);
  trigger.focus();

  const promise = confirmDialog({ title: '删除项目', body: '不可恢复', confirm: '删除', cancel: '取消', danger: true });
  const dialog = document.querySelector('dialog');
  assert.ok(dialog?.open);
  assert.equal(dialog.getAttribute('aria-label'), '删除项目');
  const [cancelButton, confirmButton] = dialog.querySelectorAll('button');
  assert.equal(document.activeElement, cancelButton);
  assert.ok(confirmButton.classList.contains('danger'));

  confirmButton.click();
  assert.equal(document.activeElement, trigger);
  assert.equal(await promise, true);
  assert.equal(dialog.isConnected, false);
});

test('confirmDialog resolves false on cancel click and restores the trigger', async () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();

  const promise = confirmDialog({ title: '提示', body: '继续？' });
  const dialog = document.querySelector('dialog');
  const [cancelButton, confirmButton] = dialog.querySelectorAll('button');
  assert.ok(confirmButton.classList.contains('primary'));

  cancelButton.click();
  assert.equal(document.activeElement, trigger);
  assert.equal(await promise, false);
  assert.equal(dialog.isConnected, false);
});

test('confirmDialog resolves false on Escape/cancel and restores focus', async () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();

  const promise = confirmDialog({ title: '提示', body: '继续？' });
  const dialog = document.querySelector('dialog');
  const event = fire(dialog, 'cancel', { cancelable: true });

  assert.equal(event.defaultPrevented, true);
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, trigger);
  assert.equal(await promise, false);
  assert.equal(dialog.isConnected, false);
});

test('confirmDialog falls back to #message and #new-session when no trigger is available', async () => {
  const { document } = installDom();
  const message = h('button', { id: 'message' });
  const newSession = h('button', { id: 'new-session' });
  document.body.append(message, newSession);

  let promise = confirmDialog({ title: '提示', body: '继续？' });
  let dialog = document.querySelector('dialog');
  dialog.querySelectorAll('button')[0].click();
  assert.equal(await promise, false);
  assert.equal(document.activeElement, message);

  message._rect = zeroRect();
  promise = confirmDialog({ title: '提示', body: '继续？' });
  dialog = document.querySelector('dialog');
  dialog.querySelectorAll('button')[0].click();
  assert.equal(await promise, false);
  assert.equal(document.activeElement, newSession);
});

test('confirmDialog falls back to the page target when the trigger disappears mid-dialog', async () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  const message = h('button', { id: 'message' });
  document.body.append(message);
  trigger.focus();

  const promise = confirmDialog({ title: '提示', body: '继续？' });
  trigger.remove();
  const dialog = document.querySelector('dialog');
  dialog.querySelectorAll('button')[0].click();

  assert.equal(await promise, false);
  assert.equal(document.activeElement, message);
});

test('danger confirm refuses implicit Enter while keeping explicit activation', async () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();

  const promise = confirmDialog({ title: '删除', body: '不可恢复', confirm: '删除', cancel: '取消', danger: true });
  const dialog = document.querySelector('dialog');
  const [cancelButton, confirmButton] = dialog.querySelectorAll('button');
  assert.equal(document.activeElement, cancelButton);

  dialog.setAttribute('tabindex', '-1');
  dialog.focus();
  const implicit = fire(dialog, 'keydown', { key: 'Enter', bubbles: true, cancelable: true });
  assert.equal(implicit.defaultPrevented, true);

  let settled = null;
  promise.then(value => { settled = value; });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(settled, null);
  assert.equal(dialog.open, true);

  const otherKey = fire(dialog, 'keydown', { key: 'Tab', bubbles: true, cancelable: true });
  assert.equal(otherKey.defaultPrevented, false);

  confirmButton.focus();
  const explicit = fire(confirmButton, 'keydown', { key: 'Enter', bubbles: true, cancelable: true });
  assert.equal(explicit.defaultPrevented, false);

  confirmButton.click();
  assert.equal(await promise, true);
  assert.equal(document.activeElement, trigger);
});

test('danger confirm starts on Cancel so Enter cancels safely by default', async () => {
  const { document } = installDom();
  const trigger = makeTrigger();
  trigger.focus();

  const promise = confirmDialog({ title: '删除', body: '不可恢复', confirm: '删除', cancel: '取消', danger: true });
  const dialog = document.querySelector('dialog');
  const focused = document.activeElement;
  assert.equal(focused, dialog.querySelectorAll('button')[0]);

  const event = fire(focused, 'keydown', { key: 'Enter', bubbles: true, cancelable: true });
  assert.equal(event.defaultPrevented, false);
  focused.click();

  assert.equal(await promise, false);
  assert.equal(document.activeElement, trigger);
});

test('non-danger confirm also blocks implicit Enter default', async () => {
  const { document } = installDom();
  const promise = confirmDialog({ title: '提示', body: '继续？' });
  const dialog = document.querySelector('dialog');

  dialog.setAttribute('tabindex', '-1');
  dialog.focus();
  const event = fire(dialog, 'keydown', { key: 'Enter', bubbles: true, cancelable: true });
  assert.equal(event.defaultPrevented, true);

  dialog.querySelectorAll('button')[0].click();
  assert.equal(await promise, false);
});

test('confirmDialog ignores backdrop clicks by default', async () => {
  const { document } = installDom();
  const promise = confirmDialog({ title: '提示', body: '继续？' });
  const dialog = document.querySelector('dialog');

  fire(dialog, 'pointerdown', { bubbles: true, cancelable: true });
  fire(dialog, 'click', { bubbles: true, cancelable: true, button: 0 });
  assert.equal(dialog.open, true);

  let settled = null;
  promise.then(value => { settled = value; });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(settled, null);

  fire(dialog, 'cancel', { cancelable: true });
  assert.equal(await promise, false);
});

test('confirmDialog resolves false when the native dialog is closed externally', async () => {
  const { document } = installDom();
  const promise = confirmDialog({ title: '提示', body: '继续？' });
  const dialog = document.querySelector('dialog');

  dialog.close();

  assert.equal(await promise, false);
  assert.equal(dialog.isConnected, false);
});

/* -------------------------------------------------------------- wireTabs */

function makeTablist({ vertical = false, count = 3 } = {}) {
  const tablist = h('div', { className: 'tabs' });
  if (vertical) tablist.setAttribute('aria-orientation', 'vertical');
  const tabs = Array.from({ length: count }, (_, index) => {
    const tab = h('button', { className: 'tab', text: `标签${index + 1}`, id: `tab-${index}` });
    tab.type = 'button';
    tablist.append(tab);
    return tab;
  });
  globalThis.document.body.append(tablist);
  return { tablist, tabs };
}

test('wireTabs syncs roles, aria-selected and roving tabindex from the active class', () => {
  const { tablist, tabs } = makeTablist();
  tabs[1].classList.add('active');

  const result = wireTabs(tablist);

  assert.equal(result, tablist);
  assert.equal(tablist.getAttribute('role'), 'tablist');
  tabs.forEach((tab, index) => {
    assert.equal(tab.getAttribute('role'), 'tab');
    assert.equal(tab.getAttribute('aria-selected'), index === 1 ? 'true' : 'false');
    assert.equal(tab.getAttribute('tabindex'), index === 1 ? '0' : '-1');
  });
});

test('wireTabs detects aria-selected markup and otherwise selects the first enabled tab', () => {
  installDom();
  const first = makeTablist();
  first.tabs[2].setAttribute('aria-selected', 'true');
  wireTabs(first.tablist);
  assert.equal(first.tabs[2].getAttribute('aria-selected'), 'true');
  assert.equal(first.tabs[0].getAttribute('aria-selected'), 'false');

  const second = makeTablist();
  second.tabs[0].disabled = true;
  wireTabs(second.tablist);
  assert.equal(second.tabs[0].getAttribute('aria-selected'), 'false');
  assert.equal(second.tabs[1].getAttribute('aria-selected'), 'true');
  assert.equal(second.tabs[1].getAttribute('tabindex'), '0');
});

test('wireTabs delegates clicks to existing handlers and then syncs ARIA', () => {
  const { tablist, tabs } = makeTablist();
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));
  wireTabs(tablist);

  tabs[2].click();

  assert.deepEqual(clicks, [2]);
  assert.equal(tabs[2].getAttribute('aria-selected'), 'true');
  assert.equal(tabs[2].getAttribute('tabindex'), '0');
  assert.equal(tabs[0].getAttribute('aria-selected'), 'false');
  assert.equal(tabs[0].getAttribute('tabindex'), '-1');
});

test('wireTabs syncs ARIA after an existing handler moves the active class', () => {
  const { tablist, tabs } = makeTablist();
  tabs.forEach(tab => tab.addEventListener('click', () => {
    for (const item of tabs) item.classList.remove('active');
    tab.classList.add('active');
  }));
  wireTabs(tablist);

  tabs[1].click();

  assert.ok(tabs[1].classList.contains('active'));
  assert.equal(tabs[1].getAttribute('aria-selected'), 'true');
  assert.equal(tabs[0].getAttribute('aria-selected'), 'false');
});

test('wireTabs arrow keys move, wrap, activate existing clicks and keep focus', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist();
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));
  wireTabs(tablist);

  tabs[0].focus();
  const right = fire(tabs[0], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.equal(right.defaultPrevented, true);
  assert.deepEqual(clicks, [1]);
  assert.equal(document.activeElement, tabs[1]);
  assert.equal(tabs[1].getAttribute('aria-selected'), 'true');

  tabs[2].focus();
  fire(tabs[2], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1, 0]);
  assert.equal(document.activeElement, tabs[0]);

  tabs[0].focus();
  fire(tabs[0], 'keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1, 0, 2]);
  assert.equal(document.activeElement, tabs[2]);
  assert.equal(tabs[2].getAttribute('aria-selected'), 'true');
});

test('wireTabs arrow keys skip disabled tabs', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist();
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));
  tabs[1].disabled = true;
  wireTabs(tablist);

  assert.equal(tabs[1].getAttribute('tabindex'), '-1');
  assert.equal(tabs[1].getAttribute('aria-selected'), 'false');

  tabs[0].focus();
  fire(tabs[0], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [2]);
  assert.equal(document.activeElement, tabs[2]);

  fire(tabs[2], 'keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [2, 0]);
  assert.equal(document.activeElement, tabs[0]);
});

test('wireTabs Home and End jump to first and last enabled tabs', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist({ count: 4 });
  tabs[0].disabled = true;
  tabs[3].setAttribute('aria-disabled', 'true');
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));
  wireTabs(tablist);

  assert.equal(tabs[1].getAttribute('aria-selected'), 'true');

  tabs[2].focus();
  fire(tabs[2], 'keydown', { key: 'Home', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1]);
  assert.equal(document.activeElement, tabs[1]);

  tabs[2].focus();
  fire(tabs[2], 'keydown', { key: 'End', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1, 2]);
  assert.equal(document.activeElement, tabs[2]);
  assert.equal(tabs[3].getAttribute('tabindex'), '-1');
});

test('wireTabs uses ArrowUp/ArrowDown for vertical tablists', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist({ vertical: true });
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));
  wireTabs(tablist);

  tabs[0].focus();
  const ignored = fire(tabs[0], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.equal(ignored.defaultPrevented, false);
  assert.deepEqual(clicks, []);
  assert.equal(document.activeElement, tabs[0]);

  fire(tabs[0], 'keydown', { key: 'ArrowDown', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1]);
  assert.equal(document.activeElement, tabs[1]);

  fire(tabs[1], 'keydown', { key: 'ArrowUp', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1, 0]);
  assert.equal(document.activeElement, tabs[0]);
});

test('wireTabs ignores navigation when every tab is disabled', () => {
  const { tablist, tabs } = makeTablist();
  for (const tab of tabs) tab.setAttribute('aria-disabled', 'true');
  wireTabs(tablist);

  for (const tab of tabs) {
    assert.equal(tab.getAttribute('aria-selected'), 'false');
    assert.equal(tab.getAttribute('tabindex'), '-1');
  }
  const event = fire(tablist, 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.equal(event.defaultPrevented, false);
});

test('wireTabs does not bind duplicate listeners when called repeatedly', () => {
  const { tablist, tabs } = makeTablist();
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));

  wireTabs(tablist);
  wireTabs(tablist);
  wireTabs(tablist);

  assert.equal(listenerCount(tablist, 'keydown'), 1);
  assert.equal(listenerCount(tablist, 'click'), 1);

  tabs[0].focus();
  fire(tabs[0], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, [1]);

  tabs[2].click();
  assert.deepEqual(clicks, [1, 2]);
  assert.equal(tabs[2].getAttribute('aria-selected'), 'true');
});

test('wireTabs ignores disabled tab clicks and nested controls', () => {
  const { tablist, tabs } = makeTablist();
  tabs[1].setAttribute('aria-disabled', 'true');
  wireTabs(tablist);

  tabs[1].click();
  assert.equal(tabs[1].getAttribute('aria-selected'), 'false');
  assert.equal(tabs[0].getAttribute('aria-selected'), 'true');

  const label = h('span', { text: '内部标签' });
  tabs[2].append(label);
  label.click();
  assert.equal(tabs[2].getAttribute('aria-selected'), 'true');

  const nestedButton = h('button', { text: '更多' });
  tabs[0].append(nestedButton);
  nestedButton.click();
  assert.equal(tabs[0].getAttribute('aria-selected'), 'false');
  assert.equal(tabs[2].getAttribute('aria-selected'), 'true');

  tablist.click();
  assert.equal(tabs[2].getAttribute('aria-selected'), 'true');
});

test('wireTabs ignores modifier combinations and editable targets', () => {
  const { tablist, tabs } = makeTablist();
  const clicks = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => clicks.push(index)));
  wireTabs(tablist);

  tabs[0].focus();
  const modified = fire(tabs[0], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true, ctrlKey: true });
  assert.equal(modified.defaultPrevented, false);
  assert.deepEqual(clicks, []);

  const input = h('input');
  tabs[0].append(input);
  input.focus();
  const typing = fire(input, 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.equal(typing.defaultPrevented, false);
  assert.deepEqual(clicks, []);
});

test('wireTabs collects data-tab tabs when role is missing', () => {
  const { document } = installDom();
  const tablist = h('div');
  const first = h('button', { text: 'A' });
  const second = h('button', { text: 'B' });
  first.setAttribute('data-tab', 'a');
  second.setAttribute('data-tab', 'b');
  tablist.append(first, second);
  document.body.append(tablist);

  wireTabs(tablist);

  assert.equal(first.getAttribute('role'), 'tab');
  assert.equal(second.getAttribute('role'), 'tab');
  assert.equal(first.getAttribute('aria-selected'), 'true');
  assert.equal(second.getAttribute('tabindex'), '-1');
});

test('wireTabs restores focus when a click handler rebuilds the same tablist', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist();
  tabs.forEach((tab, index) => tab.setAttribute('data-tab', `view-${index}`));
  const rebuilt = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => {
    const next = [];
    for (let item = 0; item < 3; item += 1) {
      const button = h('button', { className: `tab${item === index ? ' active' : ''}`, text: `标签${item + 1}` });
      button.type = 'button';
      button.setAttribute('data-tab', `view-${item}`);
      next.push(button);
    }
    tablist.replaceChildren(...next);
    rebuilt.splice(0, rebuilt.length, ...next);
    wireTabs(tablist);
  }));
  wireTabs(tablist);

  tabs[2].focus();
  tabs[2].click();

  assert.equal(document.activeElement, rebuilt[2]);
  assert.equal(rebuilt[2].getAttribute('aria-selected'), 'true');
  assert.equal(rebuilt[2].getAttribute('tabindex'), '0');
  assert.equal(rebuilt[0].getAttribute('aria-selected'), 'false');
});

test('wireTabs restores focus when a click handler replaces the whole tablist', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist();
  tabs.forEach((tab, index) => tab.setAttribute('data-tab', `scope-${index}`));
  let rebuilt = null;
  tabs.forEach((tab, index) => tab.addEventListener('click', () => {
    const host = h('div', { className: 'tabs' });
    rebuilt = [];
    for (let item = 0; item < 3; item += 1) {
      const button = h('button', { className: `tab${item === index ? ' active' : ''}`, text: `标签${item + 1}` });
      button.type = 'button';
      button.setAttribute('data-tab', `scope-${item}`);
      host.append(button);
      rebuilt.push(button);
    }
    document.body.replaceChildren(host);
    wireTabs(host);
  }));
  wireTabs(tablist);

  tabs[1].focus();
  tabs[1].click();

  assert.equal(document.activeElement, rebuilt[1]);
  assert.equal(rebuilt[1].getAttribute('aria-selected'), 'true');
  assert.equal(rebuilt[1].getAttribute('tabindex'), '0');
  assert.equal(rebuilt[0].getAttribute('aria-selected'), 'false');
});

test('wireTabs keeps focus on the rebuilt tab after keyboard activation', () => {
  const { document } = installDom();
  const { tablist, tabs } = makeTablist();
  tabs.forEach((tab, index) => tab.setAttribute('data-tab', `key-${index}`));
  const rebuilt = [];
  tabs.forEach((tab, index) => tab.addEventListener('click', () => {
    const next = [];
    for (let item = 0; item < 3; item += 1) {
      const button = h('button', { className: `tab${item === index ? ' active' : ''}`, text: `标签${item + 1}` });
      button.type = 'button';
      button.setAttribute('data-tab', `key-${item}`);
      next.push(button);
    }
    tablist.replaceChildren(...next);
    rebuilt.splice(0, rebuilt.length, ...next);
    wireTabs(tablist);
  }));
  wireTabs(tablist);

  tabs[0].focus();
  fire(tabs[0], 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });

  assert.equal(document.activeElement, rebuilt[1]);
  assert.equal(rebuilt[1].getAttribute('aria-selected'), 'true');
});

test('wireTabs tolerates missing tablists', () => {
  assert.equal(wireTabs(null), null);
  assert.equal(wireTabs(undefined), undefined);
});
