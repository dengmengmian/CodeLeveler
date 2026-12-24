// Safe CommonMark + GFM reading renderer.
// marked is used for parsing only. Every node below is created through the DOM
// allowlist in this module; untrusted HTML is never assigned to innerHTML.
import { marked } from '../vendor/marked.esm.js';

const ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0' };

export function decodeEntities(text) {
  return String(text ?? '').replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos|nbsp);/gi, (raw, name) => {
    if (!name.startsWith('#')) return ENTITIES[name.toLowerCase()] ?? raw;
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

function parseWikilink(inner) {
  const raw = String(inner ?? '');
  if (!raw || raw.length > 240) return null;
  const [targetPart, ...aliasParts] = raw.split('|');
  const [targetText, ...anchorParts] = targetPart.split('#');
  const target = targetText.trim();
  if (!target) return null;
  return {
    target, anchor: anchorParts.join('#').trim() || null,
    alias: aliasParts.join('|').trim() || target, raw: `[[${raw}]]`,
  };
}

function nodeFrom(document, tag, className) {
  const el = document.createElement(tag);
  if (className) el.className = className;
  return el;
}

function copyText(text, button) {
  const done = ok => {
    if (!button) return;
    const label = button.dataset.label || button.textContent;
    button.textContent = ok ? '已复制' : '复制失败';
    clearTimeout(button._copyTimer);
    button._copyTimer = setTimeout(() => { button.textContent = label; }, 1400);
  };
  if (navigator.clipboard?.writeText) {
    navigator.clipboard.writeText(text).then(() => done(true)).catch(() => fallbackCopy(text, done));
  } else fallbackCopy(text, done);
}

function fallbackCopy(text, done) {
  try {
    const area = document.createElement('textarea');
    area.value = text; area.style.position = 'fixed'; area.style.opacity = '0';
    document.body.append(area); area.select();
    const ok = document.execCommand('copy'); area.remove(); done(ok);
  } catch { done(false); }
}

export function renderMarkdown(container, markdown, options = {}) {
  const document = container.ownerDocument;
  const usedIds = new Map();
  function literal(parent, value) { parent.append(document.createTextNode(String(value ?? ''))); }

  function uniqueId(text) {
    const base = slugifyHeading(text);
    const count = usedIds.get(base) || 0;
    usedIds.set(base, count + 1);
    return count ? `${base}-${count + 1}` : base;
  }

  function writeText(parent, value) {
    const raw = String(value ?? '');
    const pattern = /\[\[([^\[\]\n]{1,240})\]\]/g;
    let last = 0;
    let match;
    while ((match = pattern.exec(raw)) !== null) {
      if (match.index > last) literal(parent, decodeEntities(raw.slice(last, match.index)));
      const link = parseWikilink(match[1]);
      if (!link) { literal(parent, match[0]); last = match.index + match[0].length; continue; }
      const resolved = options.resolveWikilink?.(link.target) || null;
      const button = nodeFrom(document, 'button', 'md-link md-wikilink');
      button.type = 'button';
      button.dataset.target = link.target;
      button.title = link.anchor ? `${link.target} # ${link.anchor}` : link.target;
      if (resolved) {
        button.append(document.createTextNode(link.alias));
        button.addEventListener('click', event => {
          event.preventDefault(); event.stopPropagation();
          if (resolved.type === 'asset') options.onOpenAsset?.(resolved.asset, { anchor: link.anchor });
          else options.onOpenNote?.(resolved.note, { anchor: link.anchor });
        });
      } else {
        button.classList.add('md-missing-link');
        button.title = `尚未找到笔记：${link.target}`;
        button.append(document.createTextNode(link.alias));
        button.addEventListener('click', event => {
          event.preventDefault(); event.stopPropagation();
          options.onMissingLink?.(link);
        });
      }
      parent.append(button);
      last = match.index + match[0].length;
    }
    if (last < raw.length) literal(parent, decodeEntities(raw.slice(last)));
  }

  function writeInline(parent, tokens) {
    for (const token of tokens ?? []) writeToken(parent, token, true);
  }

  function writeLink(parent, token) {
    const hrefRaw = token.href ?? '';
    const href = String(hrefRaw).trim();
    if (href.startsWith('#')) {
      const button = nodeFrom(document, 'button', 'md-link md-anchor-link');
      button.type = 'button';
      writeInline(button, token.tokens);
      button.addEventListener('click', event => {
        event.preventDefault(); event.stopPropagation();
        options.onAnchor?.(decodeEntities(href.slice(1)));
      });
      parent.append(button);
      return;
    }
    const external = safeHttp(href);
    if (external) {
      const link = nodeFrom(document, 'a', 'md-link md-external-link');
      link.href = external;
      link.target = '_blank'; link.rel = 'noopener noreferrer';
      if (token.title) link.title = token.title;
      writeInline(link, token.tokens);
      parent.append(link);
      return;
    }
    if (/^[a-z][a-z0-9+.-]*:/i.test(href) && !/^[a-z]:[\\/]/i.test(href)) {
      const span = nodeFrom(document, 'span', 'md-link md-rejected-link');
      span.title = '出于安全原因，此协议不会在原型中打开';
      writeInline(span, token.tokens);
      parent.append(span);
      return;
    }
    const resolved = options.resolveRelative?.(href);
    if (resolved?.type === 'note' || resolved?.type === 'asset') {
      const button = nodeFrom(document, 'button', 'md-link md-file-link');
      button.type = 'button'; button.title = decodeEntities(href);
      writeInline(button, token.tokens);
      button.addEventListener('click', event => {
        event.preventDefault(); event.stopPropagation();
        if (resolved.type === 'asset') options.onOpenAsset?.(resolved.asset, {});
        else options.onOpenNote?.(resolved.note, { anchor: resolved.anchor, path: resolved.path });
      });
      parent.append(button);
      return;
    }
    const broken = nodeFrom(document, 'span', 'md-link md-broken-link');
    broken.title = `链接目标不在当前演示空间：${decodeEntities(href)}`;
    broken.setAttribute('role', 'link');
    broken.setAttribute('aria-disabled', 'true');
    writeInline(broken, token.tokens);
    parent.append(broken);
  }

  function writeCode(parent, token) {
    const lang = String(token.lang || '').trim().split(/\s+/)[0] || 'text';
    const wrapper = nodeFrom(document, 'div', 'md-code-block');
    wrapper.dataset.lang = lang;
    const head = nodeFrom(document, 'div', 'md-code-head');
    const label = nodeFrom(document, 'span', 'md-code-lang');
    label.textContent = lang;
    const copy = nodeFrom(document, 'button', 'md-copy-btn');
    copy.type = 'button'; copy.textContent = '复制'; copy.dataset.label = '复制';
    copy.setAttribute('aria-label', `复制 ${lang} 代码`);
    copy.addEventListener('click', event => { event.preventDefault(); event.stopPropagation(); copyText(token.text ?? '', copy); });
    head.append(label, copy);
    const pre = nodeFrom(document, 'pre', 'md-pre');
    const code = nodeFrom(document, 'code', `language-${lang}`);
    code.textContent = token.text ?? '';
    pre.append(code);
    wrapper.append(head, pre);
    const known = window.hljs?.getLanguage?.(lang);
    if (known) {
      try { window.hljs.highlightElement(code); } catch { /* code stays plain text */ }
    }
    parent.append(wrapper);
  }

  function writeTable(parent, token) {
    const scroll = nodeFrom(document, 'div', 'md-table-scroll');
    scroll.tabIndex = 0;
    scroll.setAttribute('role', 'region');
    scroll.setAttribute('aria-label', '表格，可横向滚动');
    const table = nodeFrom(document, 'table', 'md-table');
    const thead = nodeFrom(document, 'thead');
    const headRow = nodeFrom(document, 'tr');
    for (const cell of token.header ?? []) {
      const th = nodeFrom(document, 'th');
      if (cell.align) th.style.textAlign = cell.align;
      writeInline(th, cell.tokens);
      headRow.append(th);
    }
    thead.append(headRow);
    const tbody = nodeFrom(document, 'tbody');
    for (const row of token.rows ?? []) {
      const tr = nodeFrom(document, 'tr');
      row.forEach((cell, index) => {
        const td = nodeFrom(document, 'td');
        const align = cell.align || token.align?.[index];
        if (align) td.style.textAlign = align;
        writeInline(td, cell.tokens);
        tr.append(td);
      });
      tbody.append(tr);
    }
    table.append(thead, tbody);
    scroll.append(table);
    parent.append(scroll);
  }

  function writeList(parent, token, depth = 0) {
    const list = nodeFrom(document, token.ordered ? 'ol' : 'ul', token.items?.some(i => i.task) ? 'md-list md-task-list' : 'md-list');
    if (token.ordered && Number.isSafeInteger(token.start) && token.start > 1) list.start = token.start;
    for (const item of token.items ?? []) {
      const li = nodeFrom(document, 'li', item.task ? 'md-task-item' : '');
      if (item.task) {
        const checkbox = nodeFrom(document, 'input', 'md-task-checkbox');
        checkbox.type = 'checkbox'; checkbox.checked = Boolean(item.checked); checkbox.disabled = true;
        checkbox.setAttribute('aria-label', item.checked ? '已完成任务' : '未完成任务');
        const content = nodeFrom(document, 'span', 'md-task-content');
        writeBlocks(content, item.tokens ?? [], depth + 1, true);
        li.append(checkbox, content);
      } else {
        writeBlocks(li, item.tokens ?? [], depth + 1, true);
      }
      list.append(li);
    }
    parent.append(list);
  }

  function writeImage(parent, token) {
    const alt = decodeEntities(token.text ?? '');
    const info = options.resolveImage?.(token.href ?? '');
    if (!info) {
      const missing = nodeFrom(document, 'span', 'md-image-missing');
      missing.setAttribute('role', 'img');
      missing.setAttribute('aria-label', `图片不可用：${alt || token.href}`);
      missing.title = `图片不存在或不可访问：${decodeEntities(token.href ?? '')}`;
      missing.textContent = `[图片不可用：${alt || decodeEntities(token.href ?? '')}]`;
      parent.append(missing);
      return;
    }
    const figure = nodeFrom(document, 'figure', 'md-figure');
    const img = nodeFrom(document, 'img', 'md-image');
    img.src = info.src; img.alt = alt; img.loading = 'lazy'; img.decoding = 'async';
    if (token.title) img.title = decodeEntities(token.title);
    img.addEventListener('click', event => { event.preventDefault(); options.onImage?.({ ...info, alt, title: token.title }); });
    figure.append(img);
    if (alt) {
      const caption = nodeFrom(document, 'figcaption', 'md-figcaption');
      caption.textContent = token.title ? `${alt} · ${decodeEntities(token.title)}` : alt;
      figure.append(caption);
    }
    parent.append(figure);
  }

  function writeHeading(parent, token) {
    const depth = Math.max(1, Math.min(6, token.depth || 1));
    const heading = nodeFrom(document, `h${depth}`, 'md-heading');
    writeInline(heading, token.tokens);
    const id = uniqueId(heading.textContent || token.text || '');
    heading.id = id;
    const anchor = nodeFrom(document, 'button', 'md-anchor-btn');
    anchor.type = 'button'; anchor.textContent = '#'; anchor.title = '复制此标题链接';
    anchor.setAttribute('aria-label', `复制标题“${heading.textContent}”的链接`);
    anchor.addEventListener('click', event => {
      event.preventDefault(); event.stopPropagation();
      options.onHeadingLink?.(id);
    });
    heading.append(anchor);
    parent.append(heading);
  }

  function writeToken(parent, token, inlineMode = false, depth = 0) {
    if (!token) return;
    switch (token.type) {
      case 'space': case 'def': case 'checkbox': return;
      case 'heading': writeHeading(parent, token); return;
      case 'paragraph': {
        const p = nodeFrom(document, 'p');
        writeInline(p, token.tokens ?? marked.Lexer.lexInline(token.text ?? ''));
        parent.append(p); return;
      }
      case 'text':
        if (token.tokens) writeInline(parent, token.tokens); else writeText(parent, token.text);
        return;
      case 'escape': writeText(parent, token.text); return;
      case 'strong': case 'em': case 'del': {
        const el = nodeFrom(document, token.type); writeInline(el, token.tokens);
        parent.append(el); return;
      }
      case 'codespan': {
        const code = nodeFrom(document, 'code', 'md-inline-code');
        code.textContent = decodeEntities(token.text);
        parent.append(code); return;
      }
      case 'code': writeCode(parent, token); return;
      case 'br': parent.append(nodeFrom(document, 'br')); return;
      case 'hr': parent.append(nodeFrom(document, 'hr', 'md-hr')); return;
      case 'blockquote': {
        const quote = nodeFrom(document, 'blockquote', 'md-quote');
        writeBlocks(quote, token.tokens ?? [], depth + 1, false);
        parent.append(quote); return;
      }
      case 'list': writeList(parent, token, depth); return;
      case 'table': writeTable(parent, token); return;
      case 'link': writeLink(parent, token); return;
      case 'image': writeImage(parent, token); return;
      case 'html': {
        // Model/user-authored HTML is never entered into an HTML parser.
        const raw = String(token.raw ?? token.text ?? '');
        if (inlineMode) literal(parent, raw);
        else { const p = nodeFrom(document, 'p', 'md-literal-html'); literal(p, raw.replace(/\n$/, '')); parent.append(p); }
        return;
      }
      default:
        if (token.tokens) writeInline(parent, token.tokens);
        else literal(parent, decodeEntities(token.text ?? token.raw ?? ''));
    }
  }

  function writeBlocks(parent, tokens, depth = 0, inline = false) {
    for (const token of tokens ?? []) {
      if (inline && ['text', 'strong', 'em', 'del', 'codespan', 'link', 'escape', 'br'].includes(token.type)) writeToken(parent, token, true, depth);
      else if (inline && token.type === 'paragraph') {
        const span = nodeFrom(document, 'span', 'md-inline-paragraph'); writeInline(span, token.tokens ?? []);
        parent.append(span);
        if (depth > 0 && tokens.indexOf(token) < tokens.length - 1) parent.append(nodeFrom(document, 'br'));
      } else writeToken(parent, token, false, depth);
    }
  }

  const tokens = marked.lexer(String(markdown ?? ''), { gfm: true, breaks: false });
  const fragment = document.createDocumentFragment();
  writeBlocks(fragment, tokens);
  container.replaceChildren(fragment);
  return {
    toc: [...container.querySelectorAll('h2, h3, h4')].map(h => ({ id: h.id, text: h.childNodes[0]?.textContent?.trim() || h.textContent.replace(/#$/, '').trim(), depth: Number(h.tagName.slice(1)) })),
  };
}

export function scrollToHeading(container, slugOrText) {
  if (!container) return false;
  const target = decodeURIComponent(String(slugOrText ?? '')).trim();
  if (!target) return false;
  const idMatch = [...container.querySelectorAll('[id]')].find(el => el.id === target || el.id === slugifyHeading(target));
  let heading = idMatch;
  if (!heading) {
    const norm = s => String(s).trim().toLowerCase().replace(/\s+/g, ' ');
    heading = [...container.querySelectorAll('h1,h2,h3,h4,h5,h6')].find(h => norm(h.childNodes[0]?.textContent || h.textContent) === norm(target))
      || [...container.querySelectorAll('h1,h2,h3,h4,h5,h6')].find(h => norm(h.childNodes[0]?.textContent || h.textContent).includes(norm(target)));
  }
  if (!heading) return false;
  heading.scrollIntoView({ block: 'start', behavior: 'smooth' });
  heading.classList.add('md-heading-flash');
  setTimeout(() => heading.classList.remove('md-heading-flash'), 1200);
  return true;
}
