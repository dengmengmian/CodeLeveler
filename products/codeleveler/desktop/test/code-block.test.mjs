import { test } from 'node:test';
import assert from 'node:assert/strict';
import { renderCodeBlock } from '../src/code-block.mjs';

// Minimal DOM contract: assigning innerHTML throws, while nodes preserve
// inspectable text, attributes and listeners. Enough to verify the allowlist writer.
class Node {
  constructor(tag = '', text = '', document = null) {
    this.tag = tag; this.value = text; this.children = []; this.attributes = {}; this.listeners = {};
    this.ownerDocument = document; this.dataset = {}; this.style = {};
    const self = this;
    this.classList = {
      add: (...names) => { const set = new Set(String(self.attributes.class || '').split(/\s+/).filter(Boolean)); names.forEach(n => set.add(n)); self.attributes.class = [...set].join(' '); },
      remove: (...names) => { const set = new Set(String(self.attributes.class || '').split(/\s+/).filter(Boolean)); names.forEach(n => set.delete(n)); self.attributes.class = [...set].join(' '); },
      contains: name => String(self.attributes.class || '').split(/\s+/).includes(name),
      toggle: (name, force) => { const on = force ?? !self.classList.contains(name); if (on) self.classList.add(name); else self.classList.remove(name); return on; },
    };
  }
  append(...children) { for (const child of children) { if (child && typeof child === 'object') child.parentNode = this; this.children.push(child); } }
  replaceChildren(...children) { this.children = []; this.value = ''; this.append(...children); }
  remove() { if (this.parentNode) this.parentNode.children = this.parentNode.children.filter(c => c !== this); }
  select() { this.selected = true; }
  set textContent(value) { this.value = String(value); this.children = []; }
  get textContent() { return this.value + this.children.map(n => n.textContent).join(''); }
  set innerHTML(_value) { throw new Error('Untrusted HTML sink'); }
  addEventListener(name, callback) { this.listeners[name] = callback; }
  get tagName() { return this.tag.toUpperCase(); }
  get childNodes() { return this.children; }
  set className(value) { this.attributes.class = String(value); }
  get className() { return String(this.attributes.class || ''); }
  setAttribute(name, value) { this.attributes[name] = String(value); }
  getAttribute(name) { return this.attributes[name] ?? null; }
  querySelectorAll(selector) {
    const tags = selector.split(',').map(part => part.trim());
    return nodes(this).filter(node => tags.includes(node.tag));
  }
}

function createDom(options = {}) {
  const created = [];
  const dom = {
    created,
    createElement: tag => { const node = new Node(tag, '', dom); created.push(node); return node; },
    createTextNode: text => new Node('', text, dom),
    createDocumentFragment: () => new Node('', '', dom),
    execCommand: options.execCommand,
  };
  dom.body = new Node('body', '', dom);
  return dom;
}

function renderToken(token, moduleOptions = {}, domOptions = {}) {
  const dom = createDom(domOptions);
  const container = new Node('div', '', dom);
  const result = renderCodeBlock(container, token, { document: dom, ...moduleOptions });
  return { dom, container, result };
}

function escapeHtml(text) {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}
function createFakeHljs() {
  return {
    getLanguage: lang => (lang === 'js' ? { name: 'js' } : undefined),
    highlight: (source, options) => {
      if (options?.language !== 'js') throw new Error('unsupported language');
      return { value: escapeHtml(source).replace(/\bconst\b/g, '<span class="hljs-keyword">const</span>') };
    },
  };
}

function nodes(node) { return [node, ...node.children.flatMap(n => typeof n === 'object' ? nodes(n) : [])]; }
function tags(node, tag) { return nodes(node).filter(n => n.tag === tag); }
function byClass(node, name) { return nodes(node).filter(n => String(n.attributes.class || '').split(/\s+/).includes(name)); }
function click(node) { node.listeners.click({ preventDefault() {}, stopPropagation() {} }); }
function hasHljsClass(node) {
  return nodes(node).some(n => String(n.attributes.class || '').split(/\s+/).some(name => name.startsWith('hljs-')));
}
async function flushMicrotasks() { for (let i = 0; i < 6; i += 1) await Promise.resolve(); }
function setGlobal(name, value) {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  return () => {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else delete globalThis[name];
  };
}

test('renders a labeled, highlighted block through the safe DOM allowlist', () => {
  const source = 'const x = "<script>";\nconsole.log(x);  ';
  const { container } = renderToken({ type: 'code', lang: 'js', text: source }, { hljs: createFakeHljs() });
  const wrapper = byClass(container, 'md-code-block')[0];
  assert.ok(wrapper);
  assert.ok(wrapper.classList.contains('markdown-code'));
  assert.equal(wrapper.attributes['data-lang'], 'js');
  const head = byClass(wrapper, 'md-code-head')[0];
  assert.ok(head);
  assert.equal(byClass(container, 'md-code-head').length, 1);
  assert.equal(byClass(container, 'code-banner').length, 0);
  assert.equal(byClass(container, 'code-copy').length, 0);
  assert.equal(head.dataset.uiAction, 'copy-wrap');
  assert.equal(byClass(head, 'md-code-lang')[0].textContent, 'js');
  const copy = byClass(head, 'md-copy-btn')[0];
  assert.ok(copy);
  assert.ok(copy.classList.contains('tool-copy'));
  assert.equal(copy.attributes.type, 'button');
  assert.equal(copy.textContent, '复制');
  assert.equal(copy.dataset.copyLabel, '复制');
  assert.equal(copy.attributes['aria-label'], '复制 js 代码');
  const wrap = byClass(head, 'md-wrap-btn')[0];
  assert.ok(wrap);
  assert.equal(wrap.attributes.type, 'button');
  assert.equal(wrap.attributes['aria-label'], '自动换行');
  assert.equal(wrap.textContent, '自动换行');
  assert.equal(wrap.attributes['aria-pressed'], 'false');
  const pre = tags(wrapper, 'pre')[0];
  assert.ok(pre.classList.contains('md-pre'));
  assert.equal(pre.classList.contains('wrap'), false);
  const code = tags(pre, 'code')[0];
  assert.ok(code.classList.contains('language-js'));
  assert.equal(code.textContent, source);
  assert.ok(byClass(code, 'hljs-keyword').length > 0);
  assert.equal(tags(container, 'script').length, 0);
  for (const node of nodes(container)) {
    for (const key of Object.keys(node.attributes)) assert.ok(!key.startsWith('on'), key);
  }
});

test('highlighter output is rebuilt through the class allowlist and never creates markup', () => {
  const malicious = {
    getLanguage: () => ({ name: 'js' }),
    highlight: () => ({
      value: '<span class="hljs-keyword evil">const</span><script>alert(1)</script>',
    }),
  };
  const { container } = renderToken({ type: 'code', lang: 'js', text: 'const x' }, { hljs: malicious });
  const code = tags(container, 'code')[0];
  const spans = tags(code, 'span');
  assert.equal(spans.length, 1);
  assert.equal(spans[0].attributes.class, 'hljs-keyword');
  assert.equal(spans[0].textContent, 'const');
  assert.equal(tags(container, 'script').length, 0);
  assert.equal(code.textContent, 'const<script>alert(1)</script>');
  for (const node of nodes(container)) {
    for (const key of Object.keys(node.attributes)) assert.ok(!key.startsWith('on'), key);
  }
});

test('unknown languages render literal text with the language label intact', () => {
  const source = '<img src=x onerror=alert(1)>\n  keep  ';
  const { container } = renderToken({ type: 'code', lang: 'notalang', text: source }, { hljs: createFakeHljs() });
  const wrapper = byClass(container, 'md-code-block')[0];
  assert.equal(wrapper.attributes['data-lang'], 'notalang');
  assert.equal(byClass(container, 'md-code-lang')[0].textContent, 'notalang');
  assert.equal(byClass(container, 'md-copy-btn')[0].attributes['aria-label'], '复制 notalang 代码');
  const code = tags(container, 'code')[0];
  assert.equal(code.textContent, source);
  assert.equal(hasHljsClass(code), false);
  assert.equal(tags(container, 'img').length, 0);
});

test('empty language defaults to text and unsafe characters never reach attributes', () => {
  const empty = renderToken({ type: 'code', lang: '   ', text: 'plain' }, { hljs: createFakeHljs() });
  assert.equal(byClass(empty.container, 'md-code-block')[0].attributes['data-lang'], 'text');
  assert.equal(byClass(empty.container, 'md-code-lang')[0].textContent, 'text');
  assert.equal(byClass(empty.container, 'md-copy-btn')[0].attributes['aria-label'], '复制 text 代码');
  assert.equal(hasHljsClass(tags(empty.container, 'code')[0]), false);

  const missing = renderToken({ type: 'code', text: 'plain' }, { hljs: createFakeHljs() });
  assert.equal(byClass(missing.container, 'md-code-block')[0].attributes['data-lang'], 'text');

  const unsafe = renderToken({ type: 'code', lang: 'js" onmouseover="alert(1)', text: 'const a = 1;' }, { hljs: createFakeHljs() });
  const wrapper = byClass(unsafe.container, 'md-code-block')[0];
  assert.equal(wrapper.attributes['data-lang'], 'js');
  assert.equal(byClass(unsafe.container, 'md-copy-btn')[0].attributes['aria-label'], '复制 js 代码');
  assert.equal(tags(unsafe.container, 'script').length, 0);
  for (const node of nodes(unsafe.container)) {
    for (const key of Object.keys(node.attributes)) assert.ok(!key.startsWith('on'), key);
  }
  assert.ok(byClass(unsafe.container, 'hljs-keyword').length > 0);
});

test('missing highlighter or highlight: false keeps source literal', () => {
  const source = 'const x = "<b>";';
  const disabled = renderToken({ type: 'code', lang: 'js', text: source }, { hljs: createFakeHljs(), highlight: false });
  assert.equal(tags(disabled.container, 'code')[0].textContent, source);
  assert.equal(hasHljsClass(tags(disabled.container, 'code')[0]), false);

  const absent = renderToken({ type: 'code', lang: 'js', text: source });
  assert.equal(tags(absent.container, 'code')[0].textContent, source);
  assert.equal(hasHljsClass(tags(absent.container, 'code')[0]), false);
});

test('copy button copies exact token.text, preserving whitespace', async () => {
  const copied = [];
  const scheduled = [];
  const restoreWindow = setGlobal('window', {
    desktop: { copyText: value => { copied.push(value); return Promise.resolve({ ok: true }); } },
  });
  try {
    const source = '  function a() {\n\n\treturn "  spaced  ";  \n}\n';
    const { container } = renderToken(
      { type: 'code', lang: 'js', text: source },
      { hljs: createFakeHljs(), schedule: (fn, ms) => { scheduled.push({ fn, ms }); return scheduled.length; } },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    assert.deepEqual(copied, [source]);
    assert.equal(copy.textContent, '已复制');
    assert.equal(scheduled.length, 1);
    assert.equal(scheduled[0].ms, 1400);
    scheduled[0].fn();
    assert.equal(copy.textContent, '复制');
  } finally {
    restoreWindow();
  }
});

test('copy failure is reported and the original label is restored', async () => {
  const scheduled = [];
  const notices = [];
  const execCalls = [];
  const restoreWindow = setGlobal('window', { desktop: { copyText: () => Promise.resolve({ ok: false }) } });
  try {
    const { dom, container } = renderToken(
      { type: 'code', lang: 'text', text: 'x' },
      { toast: (text, options) => notices.push({ text, options }), schedule: fn => { scheduled.push(fn); return scheduled.length; } },
      { execCommand: command => { execCalls.push(command); return true; } },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    assert.equal(copy.textContent, '复制失败');
    assert.equal(copy.dataset.copyLabel, '复制');
    assert.equal(notices.length, 1);
    assert.match(notices[0].text, /^复制失败：/);
    assert.equal(notices[0].options.tone, 'error');
    assert.equal(dom.created.some(node => node.tag === 'textarea'), false);
    assert.deepEqual(execCalls, []);
    scheduled.shift()();
    assert.equal(copy.textContent, '复制');
  } finally {
    restoreWindow();
  }
});

test('rejected host copy reports failure with the original error and never falls back', async () => {
  const scheduled = [];
  const notices = [];
  const execCalls = [];
  let clipboardWrites = 0;
  const restoreWindow = setGlobal('window', { desktop: { copyText: () => Promise.reject(new Error('host denied clipboard')) } });
  const restoreNavigator = setGlobal('navigator', { clipboard: { writeText: () => { clipboardWrites += 1; return Promise.resolve(); } } });
  try {
    const source = '  keep\n\tspaces  ';
    const { dom, container } = renderToken(
      { type: 'code', lang: 'text', text: source },
      { toast: (text, options) => notices.push({ text, options }), schedule: fn => { scheduled.push(fn); return scheduled.length; } },
      { execCommand: command => { execCalls.push(command); return true; } },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    assert.equal(dom.created.some(node => node.tag === 'textarea'), false);
    assert.deepEqual(execCalls, []);
    assert.equal(clipboardWrites, 0);
    assert.equal(copy.textContent, '复制失败');
    assert.equal(notices.length, 1);
    assert.match(notices[0].text, /^复制失败：/);
    assert.match(notices[0].text, /host denied clipboard/);
    assert.equal(notices[0].options.tone, 'error');
    scheduled.shift()();
    assert.equal(copy.textContent, '复制');
  } finally {
    restoreNavigator();
    restoreWindow();
  }
});

test('without a host bridge, copy falls back to execCommand and preserves exact text', async () => {
  const scheduled = [];
  const notices = [];
  const restoreWindow = setGlobal('window', {});
  const restoreNavigator = setGlobal('navigator', {});
  try {
    const source = '  keep\n\tspaces  ';
    const { dom, container } = renderToken(
      { type: 'code', lang: 'text', text: source },
      { toast: (text, options) => notices.push({ text, options }), schedule: fn => { scheduled.push(fn); return scheduled.length; } },
      { execCommand: command => command === 'copy' },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    const area = dom.created.find(node => node.tag === 'textarea');
    assert.ok(area);
    assert.equal(area.value, source);
    assert.equal(area.selected, true);
    assert.equal(copy.textContent, '已复制');
    assert.deepEqual(notices, []);
    scheduled.shift()();
  } finally {
    restoreNavigator();
    restoreWindow();
  }
});

test('copy failure is shown when no host or browser fallback is available', async () => {
  const scheduled = [];
  const notices = [];
  const restoreWindow = setGlobal('window', {});
  const restoreNavigator = setGlobal('navigator', {});
  try {
    const { container } = renderToken(
      { type: 'code', lang: 'text', text: 'x' },
      { toast: (text, options) => notices.push({ text, options }), schedule: fn => { scheduled.push(fn); return scheduled.length; } },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    assert.equal(copy.textContent, '复制失败');
    assert.equal(notices.length, 1);
    assert.match(notices[0].text, /^复制失败：/);
    assert.equal(notices[0].options.tone, 'error');
    scheduled.shift()();
    assert.equal(copy.textContent, '复制');
  } finally {
    restoreNavigator();
    restoreWindow();
  }
});

test('side-chat iframe resolves the parent host bridge and copies exact text', async () => {
  const copied = [];
  const notices = [];
  const scheduled = [];
  const parent = { desktop: { copyText: value => { copied.push(value); return Promise.resolve({ ok: true }); } } };
  const fakeWindow = { parent };
  const restoreWindow = setGlobal('window', fakeWindow);
  try {
    const source = '  parent\thost  \n';
    const { container } = renderToken(
      { type: 'code', lang: 'js', text: source },
      { toast: (text, options) => notices.push({ text, options }), schedule: fn => { scheduled.push(fn); return scheduled.length; } },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    assert.deepEqual(copied, [source]);
    assert.equal(copy.textContent, '已复制');
    assert.deepEqual(notices, []);
    scheduled.shift()();
  } finally {
    restoreWindow();
  }
});

test('side-chat parent host rejection is surfaced instead of falling back', async () => {
  const execCalls = [];
  const notices = [];
  const scheduled = [];
  const parent = { desktop: { copyText: () => Promise.reject(new Error('parent denied clipboard')) } };
  const restoreWindow = setGlobal('window', { parent });
  try {
    const { dom, container } = renderToken(
      { type: 'code', lang: 'text', text: 'x' },
      { toast: (text, options) => notices.push({ text, options }), schedule: fn => { scheduled.push(fn); return scheduled.length; } },
      { execCommand: command => { execCalls.push(command); return true; } },
    );
    const copy = byClass(container, 'md-copy-btn')[0];
    click(copy);
    await flushMicrotasks();
    assert.equal(dom.created.some(node => node.tag === 'textarea'), false);
    assert.deepEqual(execCalls, []);
    assert.equal(copy.textContent, '复制失败');
    assert.equal(notices.length, 1);
    assert.match(notices[0].text, /^复制失败：/);
    assert.match(notices[0].text, /parent denied clipboard/);
    assert.equal(notices[0].options.tone, 'error');
    scheduled.shift()();
  } finally {
    restoreWindow();
  }
});

test('wrap button toggles pre.wrap and reflects state in aria-pressed', () => {
  const { container } = renderToken({ type: 'code', lang: 'text', text: 'a very long single line' });
  const head = byClass(container, 'md-code-head')[0];
  const pre = tags(container, 'pre')[0];
  const wrap = byClass(container, 'md-wrap-btn')[0];
  assert.ok(head.children.includes(wrap));
  assert.equal(pre.classList.contains('wrap'), false);
  assert.equal(wrap.attributes['aria-pressed'], 'false');
  click(wrap);
  assert.equal(pre.classList.contains('wrap'), true);
  assert.equal(wrap.attributes['aria-pressed'], 'true');
  click(wrap);
  assert.equal(pre.classList.contains('wrap'), false);
  assert.equal(wrap.attributes['aria-pressed'], 'false');
});
