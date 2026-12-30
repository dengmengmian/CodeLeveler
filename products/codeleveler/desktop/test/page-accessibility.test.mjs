// Accessibility regressions for the desktop business pages. The shared
// dialog/tablist primitives are exercised on a tiny fake DOM, plus a source
// guard that keeps the views on the shared primitives instead of raw dialogs.

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { openDialog, closeDialog, wireTabs } from '../src/ui.mjs';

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
    } else return false;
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
    this.open = false;
    this.isContentEditable = false;
    this._rect = { left: 0, top: 0, right: 40, bottom: 20, width: 40, height: 20 };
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

  get id() { return this.getAttribute('id') ?? ''; }
  set id(value) { this.setAttribute('id', value); }
  get className() { return this.getAttribute('class') ?? ''; }
  set className(value) { this.setAttribute('class', value ?? ''); }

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
      contains(name) { return element.className.split(/\s+/).includes(name); },
      toggle(name, force) {
        const next = force === undefined ? !this.contains(name) : !!force;
        if (next) this.add(name); else this.remove(name);
        return next;
      },
    };
  }

  setAttribute(name, value) { this._attributes.set(String(name).toLowerCase(), String(value)); }
  getAttribute(name) { return this._attributes.get(String(name).toLowerCase()) ?? null; }
  hasAttribute(name) { return this._attributes.has(String(name).toLowerCase()); }
  removeAttribute(name) { this._attributes.delete(String(name).toLowerCase()); }

  append(...nodes) {
    for (const node of nodes) {
      if (!node) continue;
      if (node instanceof FakeElement) {
        node.remove();
        node.parentNode = this;
        this._children.push(node);
      } else this.textContent += String(node);
    }
  }

  replaceChildren(...nodes) {
    for (const child of [...this._children]) child.remove();
    this.append(...nodes);
  }

  remove() {
    const parent = this.parentNode;
    if (!parent) return;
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

  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }

  focus() {
    if (!this.isConnected || this.disabled || this.hidden) return;
    this.ownerDocument._activeElement = this;
  }

  click() {
    if (!this.isConnected || this.disabled) return;
    this.dispatchEvent(new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
  }

  getBoundingClientRect() { return { ...this._rect }; }

  dispatchEvent(event) {
    event.target = this;
    const path = [];
    let node = this;
    while (node) {
      path.push(node);
      if (node === this.ownerDocument) break;
      node = node.parentNode;
    }
    for (let index = path.length - 1; index >= 0; index -= 1) {
      if (event._stopped) break;
      path[index]._fire(event, true);
    }
    if (!event._stopped && !event._immediateStopped) this._fire(event, false);
    if (event.bubbles && !event._stopped) {
      for (let index = 1; index < path.length; index += 1) {
        if (event._stopped) break;
        path[index]._fire(event, false);
      }
    }
    return !event.defaultPrevented;
  }

  showModal() {
    if (this.open) throw new Error('InvalidStateError: dialog already open');
    this.open = true;
    const autofocus = this.querySelector('[autofocus]');
    const focusable = autofocus ?? this.querySelectorAll('button, [href], input, select, textarea, [tabindex]')
      .find(node => !node.disabled && node.getAttribute('tabindex') !== '-1');
    if (focusable) focusable.focus();
    else {
      if (!this.hasAttribute('tabindex')) this.setAttribute('tabindex', '-1');
      this.focus();
    }
  }

  close() {
    if (!this.open) return;
    this.open = false;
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

  get activeElement() { return this._activeElement; }
  createElement(tag) { return new FakeElement(tag, this); }
  createElementNS(_namespace, tag) { return new FakeElement(tag, this); }
  querySelector(selector) { return this.body.matches(selector) ? this.body : this.body.querySelector(selector); }
  querySelectorAll(selector) { return this.body.querySelectorAll(selector); }
  getElementById(id) { return this.body.querySelector(`#${id}`); }
}

class FakeWindow extends FakeTarget {
  dispatchEvent(event) { return super.dispatchEvent(event); }
}

Object.defineProperty(globalThis, 'Event', { value: FakeEvent, configurable: true, writable: true });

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

function listenerCount(target, type) {
  return (target._listeners.get(type) ?? []).length;
}

/* -------------------------------------------------------- setup dialog */

test('setup dialog refuses to close by Escape while its submission is disabled', () => {
  const { document } = installDom();
  const trigger = h('button', { text: '存储设置' });
  document.body.append(trigger);
  trigger.focus();
  const dialog = h('dialog', { className: 'modal' });
  const cancel = h('button', { text: '取消' });
  const submit = h('button', { text: '创建并启用' });
  dialog.append(cancel, submit);
  let busy = true;
  const reasons = [];
  // Mirrors the MindSpace setup sheet: an in-flight configure action owns Esc.
  dialog.addEventListener('cancel', event => { if (busy) event.preventDefault(); });
  openDialog(dialog, {
    initialFocus: submit,
    removeOnClose: true,
    onClose: reason => reasons.push(reason),
  });

  assert.equal(document.activeElement, submit);
  const blocked = fire(dialog, 'cancel', { cancelable: true });
  assert.equal(blocked.defaultPrevented, true);
  assert.equal(dialog.open, true);
  assert.deepEqual(reasons, []);
  assert.equal(document.activeElement, submit);

  busy = false;
  const allowed = fire(dialog, 'cancel', { cancelable: true });
  assert.equal(allowed.defaultPrevented, true);
  assert.equal(dialog.open, false);
  assert.deepEqual(reasons, ['cancel']);
  assert.equal(dialog.isConnected, false);
  assert.equal(document.activeElement, trigger);
  assert.equal(listenerCount(dialog, 'cancel'), 1);
  assert.equal(listenerCount(dialog, 'close'), 0);
});

test('dialog close button cleanup runs once and restores trigger focus', () => {
  const { document } = installDom();
  const trigger = h('button', { text: '打开' });
  document.body.append(trigger);
  trigger.focus();
  const dialog = h('dialog');
  const close = h('button', { text: '关闭' });
  const open = h('button', { text: '确定' });
  dialog.append(close, open);
  let closed = 0;
  close.addEventListener('click', () => closeDialog(dialog, 'close-button'));
  openDialog(dialog, { initialFocus: open, removeOnClose: true, onClose: () => { closed += 1; } });

  close.click();
  close.click();

  assert.equal(closed, 1);
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, trigger);
  assert.equal(listenerCount(dialog, 'cancel'), 0);
});

/* ------------------------------------------------------------ workspaces */

function buildTabHost(host, state, keys) {
  const tabs = [];
  for (const key of keys) {
    const active = state.active === key;
    const button = h('button', { className: `ms-tab${active ? ' active' : ''}`, text: key });
    button.type = 'button';
    button.setAttribute('role', 'tab');
    button.setAttribute('data-key', key);
    button.setAttribute('aria-selected', String(active));
    button.setAttribute('tabindex', active ? '0' : '-1');
    button.addEventListener('click', () => {
      if (state.active === key) return;
      state.active = key;
      host.replaceChildren(...buildTabHost(host, state, keys));
      wireTabs(host);
    });
    tabs.push(button);
  }
  return tabs;
}

test('workspace tablist keeps focus and ARIA state when a click rebuilds the tabs', () => {
  const { document } = installDom();
  const host = h('div', { className: 'ms-tabs' });
  host.setAttribute('role', 'tablist');
  host.setAttribute('aria-label', '工作区标签页');
  document.body.append(host);
  const state = { active: 'home' };
  host.append(...buildTabHost(host, state, ['home', 'note:1', 'graph']));
  wireTabs(host);

  const second = host.querySelector('[data-key="note:1"]');
  second.focus();
  second.click();

  const active = host.querySelector('[data-key="note:1"]');
  assert.notEqual(active, second);
  assert.equal(document.activeElement, active);
  assert.equal(active.isConnected, true);
  assert.equal(active.getAttribute('aria-selected'), 'true');
  assert.equal(active.getAttribute('tabindex'), '0');
  for (const tab of host.querySelectorAll('[role="tab"]')) {
    assert.equal(tab.getAttribute('tabindex'), tab === active ? '0' : '-1');
    assert.equal(tab.getAttribute('aria-selected'), tab === active ? 'true' : 'false');
  }
});

test('workspace tablist keyboard navigation follows rebuilt tabs and wraps', () => {
  const { document } = installDom();
  const host = h('div', { className: 'ms-tabs' });
  host.setAttribute('role', 'tablist');
  document.body.append(host);
  const state = { active: 'home' };
  host.append(...buildTabHost(host, state, ['home', 'note:1', 'graph']));
  wireTabs(host);

  host.querySelector('[data-key="home"]').focus();
  fire(host.querySelector('[data-key="home"]'), 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  let active = host.querySelector('[data-key="note:1"]');
  assert.equal(state.active, 'note:1');
  assert.equal(document.activeElement, active);
  assert.equal(active.getAttribute('aria-selected'), 'true');

  fire(active, 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  active = host.querySelector('[data-key="graph"]');
  assert.equal(state.active, 'graph');
  assert.equal(document.activeElement, active);

  fire(active, 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  active = host.querySelector('[data-key="home"]');
  assert.equal(state.active, 'home');
  assert.equal(document.activeElement, active);
  assert.equal(host.querySelectorAll('[role="tab"]').filter(tab => tab.getAttribute('aria-selected') === 'true').length, 1);
});

test('disabled tabs stay unselected and are skipped by keyboard navigation', () => {
  const { document } = installDom();
  const host = h('div', { className: 'ms-segmented' });
  document.body.append(host);
  const keys = ['pending', 'approved', 'applied'];
  const clicks = [];
  for (const key of keys) {
    const button = h('button', { className: key === 'pending' ? 'active' : '', text: key });
    button.type = 'button';
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', String(key === 'pending'));
    button.setAttribute('data-tab', key);
    if (key === 'approved') { button.disabled = true; button.setAttribute('aria-disabled', 'true'); }
    button.addEventListener('click', () => {
      clicks.push(key);
      for (const node of host.querySelectorAll('[role="tab"]')) node.classList.toggle('active', node === button);
    });
    host.append(button);
  }
  wireTabs(host);

  const pending = host.querySelector('[data-tab="pending"]');
  const approved = host.querySelector('[data-tab="approved"]');
  const applied = host.querySelector('[data-tab="applied"]');
  assert.equal(host.getAttribute('role'), 'tablist');
  assert.equal(approved.getAttribute('aria-selected'), 'false');
  assert.equal(approved.getAttribute('tabindex'), '-1');

  approved.click();
  assert.deepEqual(clicks, []);
  assert.equal(applied.getAttribute('aria-selected'), 'false');

  pending.focus();
  fire(pending, 'keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
  assert.deepEqual(clicks, ['applied']);
  assert.equal(document.activeElement, applied);
  assert.equal(applied.getAttribute('aria-selected'), 'true');
  assert.equal(approved.getAttribute('aria-selected'), 'false');

  fire(applied, 'keydown', { key: 'End', bubbles: true, cancelable: true });
  assert.equal(document.activeElement, applied);
  assert.deepEqual(clicks, ['applied']);
});

test('tabs rebuilt from aria-selected markup keep a single selected tab', () => {
  const { document } = installDom();
  const host = h('div');
  document.body.append(host);
  for (const [id, selected] of [['proposals', false], ['issues', true]]) {
    const button = h('button', { className: selected ? 'active' : '', text: id });
    button.type = 'button';
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', String(selected));
    button.setAttribute('data-tab', id);
    host.append(button);
  }
  wireTabs(host);
  assert.equal(host.querySelector('[data-tab="issues"]').getAttribute('aria-selected'), 'true');
  assert.equal(host.querySelector('[data-tab="proposals"]').getAttribute('aria-selected'), 'false');
  assert.equal(host.querySelector('[data-tab="issues"]').getAttribute('tabindex'), '0');
});

test('rebuilding an unselected tablist prefers the business active class over stale state', () => {
  const { document } = installDom();
  const host = h('div');
  document.body.append(host);
  const first = h('button', { className: 'active', text: 'A' });
  first.type = 'button';
  first.setAttribute('data-key', 'a');
  host.append(first);
  wireTabs(host);
  assert.equal(first.getAttribute('aria-selected'), 'true');

  const second = h('button', { className: 'active', text: 'B' });
  second.type = 'button';
  second.setAttribute('data-key', 'b');
  host.replaceChildren(second);
  wireTabs(host);

  assert.equal(second.getAttribute('aria-selected'), 'true');
  assert.equal(second.getAttribute('tabindex'), '0');
  assert.equal(host.querySelectorAll('[role="tab"]').length, 1);
});

/* ------------------------------------------------------- source guard */

function source(relative) {
  return readFileSync(new URL(`../src/${relative}`, import.meta.url), 'utf8');
}

test('business dialogs delegate to openDialog and closeDialog without raw showModal', () => {
  for (const file of ['bot-sidebar.mjs', 'bots.mjs', 'knowledge.mjs', 'mindspace/workspace.mjs']) {
    const text = source(file);
    assert.match(text, /openDialog/, `${file} must use the shared openDialog`);
    assert.match(text, /closeDialog/, `${file} must close through closeDialog`);
    assert.doesNotMatch(text, /\.showModal\s*\(/, `${file} must not call showModal directly`);
    assert.doesNotMatch(text, /addEventListener\('close'/, `${file} must not duplicate dialog close cleanup`);
  }
});

test('business tablists delegate ARIA and keyboard handling to wireTabs', () => {
  for (const file of [
    'bots.mjs', 'knowledge.mjs', 'mindspace/workspace.mjs',
    'mindspace/graph-view.mjs', 'mindspace/maintenance-view.mjs', 'mindspace/review-view.mjs',
  ]) {
    const text = source(file);
    assert.match(text, /wireTabs/, `${file} must use the shared wireTabs`);
    assert.doesNotMatch(text, /addEventListener\('keydown',\s*event\s*=>\s*\{[\s\S]{0,200}ArrowLeft/, `${file} must not keep a private tab keyboard handler`);
  }
});
