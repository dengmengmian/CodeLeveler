import { test } from 'node:test';
import assert from 'node:assert/strict';
import { renderMarkdown, scrollToHeading, slugifyHeading } from '../src/markdown.mjs';

// Minimal DOM contract: dangerous sinks throw, while nodes preserve inspectable
// text/attributes/listeners. This is enough to verify the allowlist writer.
class Node {
  constructor(tag = '', text = '', document = null) {
    this.tag = tag; this.value = text; this.children = []; this.attributes = {}; this.listeners = {};
    this.ownerDocument = document; this.dataset = {}; this.style = {};
    this.classList = {
      add: (...names) => { const set = new Set(String(this.attributes.class || '').split(/\s+/).filter(Boolean)); names.forEach(n => set.add(n)); this.attributes.class = [...set].join(' '); },
      remove: (...names) => { const set = new Set(String(this.attributes.class || '').split(/\s+/).filter(Boolean)); names.forEach(n => set.delete(n)); this.attributes.class = [...set].join(' '); },
      contains: name => String(this.attributes.class || '').split(/\s+/).includes(name),
      toggle: (name, force) => { const on = force ?? !this.classList.contains(name); if (on) this.classList.add(name); else this.classList.remove(name); return on; },
    };
  }
  append(...children) { for (const child of children) { if (child && typeof child === 'object') child.parentNode = this; this.children.push(child); } }
  replaceChildren(...children) { this.children = []; this.value = ''; this.append(...children); }
  remove() { if (this.parentNode) this.parentNode.children = this.parentNode.children.filter(c => c !== this); }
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
const dom = {
  createElement: tag => new Node(tag, '', dom),
  createTextNode: text => new Node('', text, dom),
  createDocumentFragment: () => new Node(),
};
function render(text, options) { const container = new Node('div', '', dom); const result = renderMarkdown(container, text, options); return { container, result }; }
function nodes(node) { return [node, ...node.children.flatMap(n => typeof n === 'object' ? nodes(n) : [])]; }
function tags(node, tag) { return nodes(node).filter(n => n.tag === tag); }
function byClass(node, name) { return nodes(node).filter(n => String(n.attributes.class || '').split(' ').includes(name)); }

test('renders CommonMark/GFM structure with heading ids, TOC and task checkboxes', () => {
  const { container, result } = render('# Result\n\n### Nested Heading\n\n## Plan\n\n**Strong** and *emphasis* with `inline` and ~~old~~\n\n- first\n  - nested\n- second\n\n- [x] done\n- [ ] todo\n\n3. third\n4. fourth\n\n> quote\n\n| Name | Count |\n| --- | ---: |\n| files | 3 |\n\n## Plan\n\nText.');
  for (const tag of ['h1', 'h2', 'h3', 'strong', 'em', 'del', 'code', 'ul', 'ol', 'li', 'blockquote', 'table', 'thead', 'tbody', 'th', 'td', 'input']) {
    assert.ok(tags(container, tag).length, `${tag} is missing`);
  }
  assert.equal(tags(container, 'strong')[0].textContent, 'Strong');
  assert.equal(tags(container, 'code')[0].textContent, 'inline');
  assert.equal(tags(container, 'ul')[0].children[0].textContent, 'firstnested');
  assert.equal(tags(container, 'ol')[0].attributes.start, '3');
  const headings = tags(container, 'h2');
  assert.equal(headings[0].id, 'plan');
  assert.equal(headings[1].id, 'plan-2');
  assert.deepEqual(result.toc.map(item => item.id), ['nested-heading', 'plan', 'plan-2']);
  const boxes = tags(container, 'input');
  assert.equal(boxes.length, 2);
  assert.equal(boxes[0].attributes.type, 'checkbox');
  assert.equal(boxes[0].disabled, true);
  assert.equal(boxes[0].checked, true);
  assert.equal(boxes[1].checked, false);
  assert.equal(byClass(container, 'md-task-list').length, 1);
  assert.equal(container.textContent.includes('☑'), false);
  const tableWrapper = byClass(container, 'markdown-table')[0];
  assert.equal(tableWrapper.attributes.tabindex, '0');
  assert.equal(tableWrapper.attributes.role, 'region');
});

test('fenced code is literal, labeled, highlighted and supports an unfinished streaming fence', () => {
  const text = '```html\n<script>window.bad=true</script>\n**not bold**';
  const { container } = render(text);
  assert.equal(tags(container, 'pre').length, 1);
  assert.equal(tags(container, 'code')[0].textContent, '<script>window.bad=true</script>\n**not bold**');
  assert.equal(tags(container, 'strong').length, 0);
  const block = byClass(container, 'markdown-code')[0];
  assert.equal(block.attributes['data-lang'], 'html');
  assert.equal(byClass(container, 'md-code-lang')[0].textContent, 'html');
  assert.equal(byClass(container, 'md-copy-btn')[0].attributes['aria-label'], '复制 html 代码');
  assert.ok(byClass(container, 'hljs-keyword').length + byClass(container, 'hljs-tag').length > 0);
  assert.equal(tags(container, 'script').length, 0);
  const second = render(text + '\n```\n\n**finished**').container;
  assert.equal(tags(second, 'strong')[0].textContent, 'finished');
});

test('raw HTML, event handlers, SVG, remote images and malicious links never create executable nodes or network loads', () => {
  const attack = '<script>alert(1)</script>\n\n<img src="https://example.com/track" onerror="alert(1)">\n\n<svg onload="alert(1)"></svg>\n\n[bad](javascript:alert%281%29) [data](data:text/html,evil) ![tracking](https://example.com/track)';
  const { container } = render(attack);
  for (const tag of ['script', 'svg', 'iframe', 'object', 'a', 'input']) assert.equal(tags(container, tag).length, 0, tag);
  assert.equal(tags(container, 'img').length, 0);
  assert.match(container.textContent, /<script>/);
  assert.match(container.textContent, /tracking/);
  for (const node of nodes(container)) {
    for (const key of Object.keys(node.attributes)) {
      assert.ok(!key.startsWith('on') && !['srcdoc'].includes(key), key);
      if (key === 'src' || key === 'href') assert.match(node.attributes[key], /^https?:\/\//i);
    }
  }
});

test('external links are safe anchors with target/rel; callback fires only on activation', () => {
  const opened = [];
  const { container } = render('[docs](https://example.com/docs) [secret](https://user:pass@example.com/) [bad](javascript:alert%281%29) [file](file:///secret)', { onLink: url => opened.push(url) });
  const links = tags(container, 'a');
  assert.equal(links.length, 1);
  assert.equal(links[0].attributes.href, 'https://example.com/docs');
  assert.equal(links[0].attributes.target, '_blank');
  assert.equal(links[0].attributes.rel, 'noopener noreferrer');
  assert.equal(opened.length, 0);
  links[0].listeners.click({ preventDefault() {}, stopPropagation() {} });
  assert.deepEqual(opened, ['https://example.com/docs']);
  assert.match(container.textContent, /secret/);
  assert.match(container.textContent, /bad/);
  assert.equal(byClass(container, 'md-rejected-link').length, 3);
});

test('entities render as text rather than activating markup and updates replace old content', () => {
  const { container } = render('Fish &amp; chips &#x3c;script&#x3e;');
  assert.equal(container.textContent, 'Fish & chips <script>');
  assert.equal(tags(container, 'script').length, 0);
  renderMarkdown(container, '**next**');
  assert.equal(container.textContent, 'next');
});

test('workspace-relative file links are chips; traversal, absolute and protocol escapes are rejected', () => {
  const { container } = render('[src](src/main.ts#L24) [readme](README.md) [abs](/etc/passwd) [up](../../secret.ts) [space](my%20file.ts) [protocol](file:///secret) [encoded](%2e%2e/secret.ts) [win](src%5c..%5csecret.ts)');
  const links = byClass(container, 'markdown-link');
  assert.deepEqual(links.map(n => n.attributes.title), ['src/main.ts#L24', 'README.md', 'my%20file.ts']);
});

test('relative link resolver classifies notes/assets and exposes explicit open callbacks', () => {
  const opened = [];
  const { container } = render('[note](other.md#h1) [asset](files/a.pdf) [missing](none.md)', {
    resolveRelative: href => href === 'other.md#h1' ? { type: 'note', note: { path: 'other.md' }, anchor: 'h1' } : href === 'files/a.pdf' ? { type: 'asset', asset: { path: 'files/a.pdf' } } : null,
    onOpenNote: (note, info) => opened.push(['note', note.path, info.anchor]),
    onOpenAsset: asset => opened.push(['asset', asset.path]),
  });
  const buttons = byClass(container, 'md-file-link');
  assert.equal(buttons.length, 2);
  buttons[0].listeners.click({ preventDefault() {}, stopPropagation() {} });
  buttons[1].listeners.click({ preventDefault() {}, stopPropagation() {} });
  assert.deepEqual(opened, [['note', 'other.md', 'h1'], ['asset', 'files/a.pdf']]);
  assert.equal(byClass(container, 'md-broken-link').length, 1);
});

test('local images render as figures with captions; unsafe or missing images show visible placeholders', () => {
  const { container } = render('![pixel](pixel.png "Title") ![remote](https://example.com/a.png) ![escape](../a.png)');
  const figures = byClass(container, 'md-figure');
  assert.equal(figures.length, 1);
  const img = tags(figures[0], 'img')[0];
  assert.equal(img.attributes['data-src'], 'pixel.png');
  assert.equal(img.alt, 'pixel');
  assert.equal(byClass(container, 'md-figcaption')[0].textContent, 'pixel · Title');
  assert.equal(byClass(container, 'md-image-missing').length, 2);
  const resolved = render('![pixel](pixel.png)', { resolveImage: src => src === 'pixel.png' ? { src: 'data:image/png;base64,AA==' } : null }).container;
  const resolvedImg = tags(resolved, 'img')[0];
  assert.equal(resolvedImg.src, 'data:image/png;base64,AA==');
  const missing = render('![gone](gone.png)', { resolveImage: () => null }).container;
  assert.equal(tags(missing, 'img').length, 0);
  assert.equal(byClass(missing, 'md-image-missing').length, 1);
});

test('image hydration callback receives figure context for async runtime asset loading', () => {
  const seen = [];
  const { container } = render('![diagram](assets/diagram.svg)', { hydrateImage: info => seen.push(info) });
  assert.equal(tags(container, 'img').length, 1);
  assert.equal(seen.length, 1);
  assert.equal(seen[0].href, 'assets/diagram.svg');
  assert.equal(seen[0].img.alt, 'diagram');
});

test('wikilinks invoke explicit callback and missing targets remain visibly marked', () => {
  const opened = [];
  const { container } = render('See [[Other#Part|Alias]] and [[Missing]] and [[Open#Deep]].', {
    resolveWikilink: target => target === 'Open' ? { type: 'note', note: { node_id: 'nd_open' } } : null,
    onWikilink: link => opened.push(link),
  });
  const links = byClass(container, 'markdown-wikilink');
  assert.equal(links.length, 3);
  assert.equal(links[0].textContent, 'Alias');
  assert.equal(links[0].attributes['data-anchor'], 'Part');
  assert.equal(links[1].attributes['data-missing'], 'true');
  links[0].listeners.click({ preventDefault() {}, stopPropagation() {} });
  assert.equal(opened[0].target, 'Other');
  assert.equal(opened[0].anchor, 'Part');
});

test('inline code becomes a chip only with confirmed file evidence', () => {
  const opened = [];
  const { container } = render('[Readme](README.md) `src/util.ts` `imaginary.ts` `add(a, b)`', { onLink: path => opened.push(path), filePaths: new Set(['src/util.ts']) });
  const chips = byClass(container, 'markdown-file-link');
  assert.deepEqual(chips.map(n => n.attributes.title), ['README.md', 'src/util.ts']);
  chips[1].listeners.click();
  assert.deepEqual(opened, ['src/util.ts']);
  assert.equal(tags(container, 'code').filter(n => n.textContent === 'imaginary.ts').length, 1);
});

test('breaks option keeps typed single newlines as line breaks for user messages', () => {
  const text = 'first line\nsecond line\n\n## Heading\n\n- item';
  const plain = render(text).container;
  const user = render(text, { breaks: true }).container;
  assert.equal(tags(plain, 'br').length, 0);
  assert.equal(tags(user, 'br').length, 1);
  assert.equal(tags(user, 'h2')[0].textContent, 'Heading#');
  assert.equal(tags(user, 'li')[0].textContent, 'item');
});

test('heading helper scrolls to matched anchors', () => {
  let scrolled = null;
  const { container } = render('## Intro\n\nBody');
  const heading = tags(container, 'h2')[0];
  heading.scrollIntoView = options => { scrolled = options; };
  assert.equal(slugifyHeading('Hello World!'), 'hello-world');
  assert.equal(scrollToHeading(container, 'intro'), true);
  assert.deepEqual(scrolled, { block: 'start', behavior: 'smooth' });
  assert.equal(scrollToHeading(container, 'missing'), false);
});

test('qualified highlight scopes keep the original code literal without exposing span markup', () => {
  const source = 'const x = "<script>";\nconsole.log(x);';
  const { container } = render('```js\n' + source + '\n```');
  assert.equal(tags(container, 'code')[0].textContent, source);
  assert.equal(tags(container, 'script').length, 0);
  assert.ok(byClass(container, 'hljs-title').length);
});
