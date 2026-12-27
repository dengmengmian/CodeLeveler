// Safe CommonMark + GFM renderer.
// marked is used for parsing only. Every node below is created through the DOM
// allowlist in this module; untrusted Markdown/HTML never reaches innerHTML.
import { marked } from '../node_modules/marked/lib/marked.esm.js';
import { parseWikilinkInner } from './mindspace/store.mjs';
import { hljs } from './vendor/markdown-deps.mjs';

const entities = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0' };

export function decodeEntities(text) {
  return String(text ?? '').replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos|nbsp);/gi, (raw, name) => {
    if (!name.startsWith('#')) return entities[name.toLowerCase()] ?? raw;
    const code = name[1].toLowerCase() === 'x' ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
    return code > 0 && code <= 0x10ffff && !(code >= 0xd800 && code <= 0xdfff) ? String.fromCodePoint(code) : '\ufffd';
  });
}

export function slugifyHeading(text) {
  const base = String(text ?? '').trim().toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .replace(/\s+/g, '-').replace(/-+/g, '-').replace(/^-|-$/g, '');
  return base || 'section';
}

function safeHttp(href) {
  try {
    const url = new URL(decodeEntities(href));
    return ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password ? url.href : null;
  } catch { return null; }
}

/** Workspace-relative file links only; never an absolute path or another scheme. */
export function fileDestination(href) {
  const decoded = decodeEntities(href).trim();
  if (!decoded || decoded.startsWith('#') || decoded.startsWith('/') || decoded.startsWith('//')) return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(decoded)) return null;
  if (/\s/.test(decoded)) return null;
  let path;
  try { path = decodeURIComponent(decoded); } catch { return null; }
  if (path.startsWith('/') || /^[a-z][a-z0-9+.-]*:/i.test(path) || /[\\\x00-\x1f]/.test(path) || /(^|\/)\.\.(\/|$)/.test(path)) return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(decoded)) return null;
  if (!/\.[A-Za-z0-9]{1,8}(?:#[^\s]*)?$/.test(decoded)) return null;
  return decoded;
}

function copyText(text, button) {
  const done = ok => {
    if (!button) return;
    const label = button.dataset.copyLabel || button.textContent;
    button.dataset.copyLabel = label;
    button.textContent = ok ? '已复制' : '复制失败';
    if (button._copyTimer) clearTimeout(button._copyTimer);
    button._copyTimer = setTimeout(() => {
      try { button.textContent = label; } catch { /* detached */ }
    }, 1400);
  };
  const write = (value, onDone) => {
    const hostCopy = globalThis.window?.desktop?.copyText;
    if (typeof hostCopy === 'function') {
      Promise.resolve(hostCopy(value)).then(result => onDone(result?.ok !== false)).catch(() => fallbackCopy(value, onDone));
      return;
    }
    if (typeof globalThis.navigator !== 'undefined' && globalThis.navigator.clipboard?.writeText) {
      globalThis.navigator.clipboard.writeText(value).then(() => onDone(true)).catch(() => fallbackCopy(value, onDone));
    } else fallbackCopy(value, onDone);
  };
  write(String(text ?? ''), done);
}

function fallbackCopy(text, done) {
  try {
    const document = globalThis.document;
    if (!document?.createElement) { done(false); return; }
    const area = document.createElement('textarea');
    area.value = text;
    area.style.position = 'fixed';
    area.style.opacity = '0';
    document.body.append(area);
    area.select();
    const ok = typeof document.execCommand === 'function' ? document.execCommand('copy') : false;
    area.remove();
    done(ok);
  } catch { done(false); }
}

// highlight.js emits only escaped text and <span class="hljs-*"> wrappers.
// Rebuild that fixed grammar through the same DOM allowlist, never innerHTML.
function writeHighlighted(parent, html, document) {
  const source = String(html ?? '');
  const tagPattern = /<span class="([^"]+)">|<\/span>/gi;
  const safeClass = /^(?:hljs-[a-z0-9_-]+|language[-_][a-z0-9_-]*)$/;
  let cursor = 0;
  let current = parent;
  let match;
  const appendText = (target, raw) => {
    if (raw) target.append(document.createTextNode(decodeEntities(raw)));
  };
  while ((match = tagPattern.exec(source)) !== null) {
    appendText(current, source.slice(cursor, match.index));
    if (match[0].startsWith('</')) {
      if (current !== parent) current = current.parentNode;
      else appendText(current, match[0]);
    } else {
      // A qualified scope can produce "hljs-title function_". Drop
      // unsupported class names but keep the pair of delimiters balanced.
      const span = document.createElement('span');
      span.className = match[1].split(' ').filter(name => safeClass.test(name)).join(' ');
      current.append(span);
      current = span;
    }
    cursor = match.index + match[0].length;
  }
  appendText(current, source.slice(cursor));
}

/**
 * Render safe Markdown through a DOM allowlist. Navigation is an explicit caller callback.
 * @param {HTMLElement} container
 * @param {string} text
 * @param {object} [options]
 */
export function renderMarkdown(container, text, options = {}) {
  const document = container.ownerDocument;
  const usedIds = new Map();
  function node(tag, className = '') {
    const element = document.createElement(tag);
    if (className) element.className = className;
    return element;
  }
  function literal(parent, value) { parent.append(document.createTextNode(String(value ?? ''))); }

  function uniqueId(value) {
    const base = slugifyHeading(value);
    const count = usedIds.get(base) || 0;
    usedIds.set(base, count + 1);
    return count ? `${base}-${count + 1}` : base;
  }

  function writeText(parent, rawValue) {
    const raw = String(rawValue ?? '');
    if (!options.onWikilink || !raw.includes('[[')) { literal(parent, raw); return; }
    const pattern = /\[\[([^\[\]\n]{1,240})\]\]/g;
    let last = 0;
    let match;
    while ((match = pattern.exec(raw)) !== null) {
      if (match.index > last) literal(parent, raw.slice(last, match.index));
      const link = parseWikilinkInner(match[1]);
      if (!link) { literal(parent, match[0]); last = match.index + match[0].length; continue; }
      const info = options.resolveWikilink?.(link.target) ?? null;
      const button = node('button', 'markdown-link markdown-wikilink md-link md-wikilink');
      button.type = 'button';
      button.setAttribute('data-wikilink', link.target);
      if (link.anchor) button.setAttribute('data-anchor', link.anchor);
      button.title = link.anchor ? `${link.target} # ${link.anchor}` : link.target;
      literal(button, link.alias);
      if (options.resolveWikilink && !info) {
        button.classList.add('md-missing-link', 'markdown-wikilink-missing');
        button.title = `尚未找到目标：${link.target}`;
        button.setAttribute('data-missing', 'true');
      }
      button.addEventListener('click', event => {
        event.preventDefault();
        event.stopPropagation();
        options.onWikilink({ ...link, resolved: info });
      });
      parent.append(button);
      last = match.index + match[0].length;
    }
    if (last < raw.length) literal(parent, raw.slice(last));
  }

  function children(parent, tokens) { for (const token of tokens ?? []) write(parent, token); }
  function writeInline(parent, tokens) { for (const token of tokens ?? []) write(parent, token); }

  function writeCode(parent, token) {
    const lang = String(token.lang || '').trim().split(/\s+/)[0].replace(/[^\w#+.-]/g, '') || 'text';
    const wrapper = node('div', 'markdown-code md-code-block');
    wrapper.setAttribute('data-lang', lang);
    const head = node('div', 'md-code-head');
    const label = node('span', 'md-code-lang');
    label.textContent = lang;
    const copy = node('button', 'md-copy-btn tool-copy');
    copy.type = 'button';
    copy.textContent = '复制';
    copy.dataset.copyLabel = '复制';
    copy.setAttribute('aria-label', `复制 ${lang} 代码`);
    copy.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      copyText(token.text ?? '', copy);
    });
    head.append(label, copy);
    const pre = node('pre', 'md-pre');
    const code = node('code', `language-${lang}`);
    const source = token.text ?? '';
    if (options.highlight !== false && lang !== 'text' && hljs.getLanguage(lang)) {
      try {
        const highlighted = hljs.highlight(source, { language: lang, ignoreIllegal: true }).value;
        writeHighlighted(code, highlighted, document);
      } catch {
        code.textContent = source;
      }
    } else code.textContent = source;
    pre.append(code);
    wrapper.append(head, pre);
    parent.append(wrapper);
  }

  function writeTable(parent, token) {
    const scroll = node('div', 'markdown-table md-table-scroll');
    scroll.setAttribute('tabindex', '0');
    scroll.setAttribute('role', 'region');
    scroll.setAttribute('aria-label', '表格，可横向滚动');
    const table = node('table', 'md-table');
    const thead = node('thead');
    const headRow = node('tr');
    for (const cell of token.header ?? []) {
      const th = node('th');
      if (cell.align) th.setAttribute('style', `text-align:${cell.align}`);
      writeInline(th, cell.tokens ?? []);
      headRow.append(th);
    }
    thead.append(headRow);
    const tbody = node('tbody');
    for (const row of token.rows ?? []) {
      const tr = node('tr');
      row.forEach((cell, index) => {
        const td = node('td');
        const align = cell.align || token.align?.[index];
        if (align) td.setAttribute('style', `text-align:${align}`);
        writeInline(td, cell.tokens ?? []);
        tr.append(td);
      });
      tbody.append(tr);
    }
    table.append(thead, tbody);
    scroll.append(table);
    parent.append(scroll);
  }

  function writeList(parent, token) {
    const element = node(token.ordered ? 'ol' : 'ul', token.items?.some(item => item.task) ? 'md-list md-task-list' : 'md-list');
    if (token.ordered && Number.isSafeInteger(token.start) && token.start > 1) element.setAttribute('start', String(token.start));
    for (const item of token.items ?? []) {
      const li = node('li', item.task ? 'md-task-item' : '');
      if (item.task) {
        const checkbox = node('input', 'markdown-task-checkbox md-task-checkbox');
        checkbox.type = 'checkbox';
        checkbox.setAttribute('type', 'checkbox');
        checkbox.checked = Boolean(item.checked);
        checkbox.disabled = true;
        checkbox.setAttribute('aria-label', item.checked ? '已完成任务' : '未完成任务');
        if (item.checked) checkbox.setAttribute('checked', '');
        const content = node('span', 'md-task-content');
        writeBlocks(content, item.tokens ?? [], true);
        li.append(checkbox, content);
      } else {
        writeBlocks(li, item.tokens ?? [], true);
      }
      element.append(li);
    }
    parent.append(element);
  }

  function createImage(parent, token) {
    const alt = decodeEntities(token.text ?? '');
    const href = decodeEntities(token.href ?? '');
    const src = fileDestination(token.href);
    if (!src) {
      const missing = node('span', 'markdown-image md-image-missing');
      missing.setAttribute('role', 'img');
      missing.setAttribute('aria-label', `图片不可用：${alt || href}`);
      missing.title = '图片路径不在当前工作区内或格式不安全';
      missing.textContent = `[图片不可用：${alt || href}]`;
      parent.append(missing);
      return;
    }
    const info = options.resolveImage?.(src) ?? null;
    if (options.onImage && !options.resolveImage && !options.hydrateImage && !options.imageFigure) {
      // Compatibility path for chat/file preview: caller replaces the placeholder.
      const placeholder = node('span', 'markdown-image');
      placeholder.setAttribute('data-src', src);
      placeholder.setAttribute('data-alt', alt);
      literal(placeholder, `[图片：${alt}]`);
      options.onImage(placeholder, src, alt);
      parent.append(placeholder);
      return;
    }
    if (options.resolveImage && !info) {
      const missing = node('span', 'markdown-image md-image-missing');
      missing.setAttribute('role', 'img');
      missing.setAttribute('aria-label', `图片不可用：${alt || src}`);
      missing.title = `图片不存在或不可访问：${src}`;
      missing.textContent = `[图片不可用：${alt || src}]`;
      parent.append(missing);
      return;
    }
    const figure = node('figure', 'md-figure');
    const img = node('img', 'markdown-image md-image');
    img.alt = alt;
    img.loading = 'lazy';
    img.decoding = 'async';
    if (token.title) img.title = decodeEntities(token.title);
    if (info?.src) img.src = info.src;
    else img.setAttribute('data-src', src);
    img.addEventListener('click', event => {
      event.preventDefault();
      if (!img.getAttribute('src') || img.classList.contains('md-image-missing')) return;
      options.onImage?.({ ...info, src: img.src, href: src, alt, title: token.title ? decodeEntities(token.title) : '' });
    });
    figure.append(img);
    if (alt) {
      const caption = node('figcaption', 'md-figcaption');
      caption.textContent = token.title ? `${alt} · ${decodeEntities(token.title)}` : alt;
      figure.append(caption);
    }
    parent.append(figure);
    if (!info?.src && options.hydrateImage) options.hydrateImage({ figure, img, href: src, alt });
  }

  function writeAnchor(parent, href, token) {
    const link = node('a', 'markdown-link md-link md-external-link');
    const destination = safeHttp(href);
    link.setAttribute('href', destination);
    link.setAttribute('target', '_blank');
    link.setAttribute('rel', 'noopener noreferrer');
    if (token.title) link.title = token.title;
    writeInline(link, token.tokens ?? []);
    if (options.onLink) {
      link.addEventListener('click', event => {
        event.preventDefault();
        event.stopPropagation();
        options.onLink(destination);
      });
    }
    parent.append(link);
  }

  function writeLink(parent, token) {
    const hrefRaw = String(token.href ?? '').trim();
    if (hrefRaw.startsWith('#')) {
      const anchor = node('button', 'markdown-link markdown-anchor-link md-link md-anchor-link');
      anchor.type = 'button';
      writeInline(anchor, token.tokens ?? []);
      anchor.addEventListener('click', event => {
        event.preventDefault();
        event.stopPropagation();
        options.onAnchor?.(decodeEntities(hrefRaw.slice(1)));
      });
      parent.append(anchor);
      return;
    }
    if (safeHttp(hrefRaw)) { writeAnchor(parent, hrefRaw, token); return; }
    if (/^[a-z][a-z0-9+.-]*:/i.test(hrefRaw) && !/^[a-z]:[\\/]/i.test(hrefRaw)) {
      const span = node('span', 'md-link md-rejected-link');
      span.title = '出于安全原因，此协议不会打开';
      span.setAttribute('aria-disabled', 'true');
      writeInline(span, token.tokens ?? []);
      parent.append(span);
      return;
    }
    const clean = fileDestination(hrefRaw);
    if (!clean) {
      const span = node('span', 'md-link md-rejected-link');
      writeInline(span, token.tokens ?? []);
      parent.append(span);
      return;
    }
    if (options.resolveRelative) {
      const resolved = options.resolveRelative(clean, token);
      if (resolved?.type === 'note' || resolved?.type === 'asset') {
        const button = node('button', 'markdown-link markdown-file-link md-link md-file-link');
        button.type = 'button';
        button.title = clean;
        writeInline(button, token.tokens ?? []);
        button.addEventListener('click', event => {
          event.preventDefault();
          event.stopPropagation();
          if (resolved.type === 'asset') options.onOpenAsset?.(resolved.asset, resolved);
          else options.onOpenNote?.(resolved.note, resolved);
        });
        parent.append(button);
        return;
      }
      const broken = node('span', 'md-link md-broken-link');
      broken.title = `链接目标不在当前空间或不可访问：${clean}`;
      broken.setAttribute('role', 'link');
      broken.setAttribute('aria-disabled', 'true');
      writeInline(broken, token.tokens ?? []);
      parent.append(broken);
      return;
    }
    const chip = node(options.onLink ? 'button' : 'span', 'markdown-link markdown-file-link');
    chip.setAttribute('title', clean);
    if (options.onLink) {
      chip.setAttribute('type', 'button');
      chip.addEventListener('click', () => options.onLink(clean));
    }
    writeInline(chip, token.tokens ?? []);
    parent.append(chip);
  }

  function writeHeading(parent, token) {
    const depth = Math.max(1, Math.min(6, token.depth || 1));
    const heading = node(`h${depth}`, 'md-heading');
    writeInline(heading, token.tokens ?? []);
    const id = uniqueId(heading.textContent || token.text || '');
    heading.id = id;
    const anchor = node('button', 'md-anchor-btn');
    anchor.type = 'button';
    anchor.textContent = '#';
    anchor.title = '复制此标题链接';
    anchor.setAttribute('aria-label', `复制标题“${heading.textContent}”的链接`);
    anchor.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      options.onHeadingLink?.(id, heading);
    });
    heading.append(anchor);
    parent.append(heading);
  }

  function write(parent, token) {
    let element;
    switch (token.type) {
      case 'space': case 'def': case 'checkbox': return;
      case 'heading': writeHeading(parent, token); return;
      case 'paragraph': element = node('p'); inline(element, token); parent.append(element); return;
      case 'text':
        if (token.tokens) children(parent, token.tokens);
        else writeText(parent, decodeEntities(token.text));
        return;
      case 'escape': literal(parent, decodeEntities(token.text)); return;
      case 'strong': case 'em': case 'del':
        element = node(token.type); inline(element, token); parent.append(element); return;
      case 'codespan': {
        const path = fileDestination(token.text);
        if (path && options.filePaths?.has(path)) {
          element = node(options.onLink ? 'button' : 'span', 'markdown-link markdown-file-link');
          element.setAttribute('title', path);
          literal(element, token.text);
          if (options.onLink) { element.setAttribute('type', 'button'); element.addEventListener('click', () => options.onLink(path)); }
        } else {
          element = node('code', 'md-inline-code');
          literal(element, token.text);
        }
        parent.append(element); return;
      }
      case 'code': writeCode(parent, token); return;
      case 'br': parent.append(node('br')); return;
      case 'hr': parent.append(node('hr', 'md-hr')); return;
      case 'blockquote': element = node('blockquote', 'md-quote'); children(element, token.tokens ?? []); parent.append(element); return;
      case 'list': writeList(parent, token); return;
      case 'table': writeTable(parent, token); return;
      case 'link': writeLink(parent, token); return;
      case 'image': createImage(parent, token); return;
      case 'html': {
        // Authored HTML is never entered into an HTML parser.
        const raw = String(token.raw ?? token.text ?? '');
        if (raw.includes('\n')) {
          const p = node('p', 'md-literal-html');
          literal(p, raw.replace(/\n$/, ''));
          parent.append(p);
        } else literal(parent, raw);
        return;
      }
      default:
        if (token.tokens) children(parent, token.tokens);
        else literal(parent, token.raw ?? token.text ?? '');
        return;
    }
  }
  function inline(parent, token) { children(parent, token.tokens ?? marked.Lexer.lexInline(token.text ?? '')); }

  function writeBlocks(parent, tokens, inlineMode = false) {
    for (let index = 0; index < (tokens ?? []).length; index += 1) {
      const token = tokens[index];
      if (inlineMode && ['text', 'strong', 'em', 'del', 'codespan', 'link', 'escape', 'br'].includes(token.type)) {
        write(parent, token);
      } else if (inlineMode && token.type === 'paragraph') {
        const span = node('span', 'md-inline-paragraph');
        writeInline(span, token.tokens ?? []);
        parent.append(span);
        if (index < tokens.length - 1) parent.append(node('br'));
      } else write(parent, token);
    }
  }

  const tokens = marked.lexer(String(text ?? ''), { gfm: true, breaks: options.breaks === true });
  const fragment = document.createDocumentFragment();
  children(fragment, tokens);
  container.replaceChildren(fragment);
  const headings = typeof container.querySelectorAll === 'function' ? [...container.querySelectorAll('h2, h3, h4')] : [];
  return {
    toc: headings.map(heading => ({
      id: heading.id,
      text: heading.childNodes?.[0]?.textContent?.trim() || heading.textContent.replace(/#$/, '').trim(),
      depth: Number(heading.tagName.slice(1)),
    })),
  };
}

export function scrollToHeading(container, slugOrText) {
  if (!container) return false;
  let target = String(slugOrText ?? '').trim();
  try { target = decodeURIComponent(target); } catch { /* keep literal */ }
  if (!target) return false;
  const headings = [...container.querySelectorAll('h1,h2,h3,h4,h5,h6')];
  const normalized = text => String(text ?? '').trim().toLowerCase().replace(/\s+/g, ' ');
  let heading = headings.find(item => item.id === target || item.id === slugifyHeading(target));
  if (!heading) {
    heading = headings.find(item => normalized(item.childNodes?.[0]?.textContent || item.textContent) === normalized(target))
      || headings.find(item => normalized(item.childNodes?.[0]?.textContent || item.textContent).includes(normalized(target)));
  }
  if (!heading) return false;
  heading.scrollIntoView?.({ block: 'start', behavior: 'smooth' });
  heading.classList?.add('md-heading-flash');
  setTimeout(() => heading.classList?.remove('md-heading-flash'), 1200);
  return true;
}
