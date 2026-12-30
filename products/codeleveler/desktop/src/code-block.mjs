// Standalone safe code block renderer.
// Every node is created through this DOM allowlist; untrusted code or language
// labels never reach innerHTML. highlight.js output is rebuilt through the
// same allowlist, never innerHTML. The highlighter is injected by the caller so
// this module stays dependency-free.

const entities = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0' };

export function decodeEntities(text) {
  return String(text ?? '').replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos|nbsp);/gi, (raw, name) => {
    if (!name.startsWith('#')) return entities[name.toLowerCase()] ?? raw;
    const code = name[1].toLowerCase() === 'x' ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
    return code > 0 && code <= 0x10ffff && !(code >= 0xd800 && code <= 0xdfff) ? String.fromCodePoint(code) : '\ufffd';
  });
}

function codeLanguage(lang) {
  return String(lang || '').trim().split(/\s+/)[0].replace(/[^\w#+.-]/g, '') || 'text';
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

function defaultSchedule(fn, ms) {
  return setTimeout(fn, ms);
}

function fallbackCopy(text, document, done) {
  try {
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

// The host bridge lives on the main window. A side-chat iframe reaches the
// same bridge through its same-origin parent; only when neither exists may the
// browser clipboard/execCommand fallback run.
function hostCopyFunction() {
  const currentWindow = globalThis.window;
  const host = currentWindow?.desktop;
  if (typeof host?.copyText === 'function') return value => host.copyText(value);
  try {
    const parent = currentWindow?.parent;
    if (parent && parent !== currentWindow && typeof parent.desktop?.copyText === 'function') {
      return value => parent.desktop.copyText(value);
    }
  } catch { /* cross-origin parent: no host bridge */ }
  return null;
}

function failureMessage(error) {
  if (typeof error === 'string' && error) return error;
  if (error?.message) return String(error.message);
  return '无法写入剪贴板';
}

// Callers (markdown.mjs) pass the shared UI toast. Without it, still surface
// the failure in the block's own document instead of swallowing it.
function notifyFailure(options, text) {
  if (typeof options.toast === 'function') {
    options.toast(text, { tone: 'error', holdMs: 4000 });
    return;
  }
  const document = options.document ?? globalThis.document;
  if (!document?.body) return;
  const alert = document.createElement('div');
  alert.className = 'toast';
  alert.dataset.tone = 'error';
  alert.setAttribute('role', 'alert');
  alert.textContent = text;
  document.body.append(alert);
  setTimeout(() => alert.remove(), 4000);
}

/**
 * Copy literal text through the host bridge, the async clipboard API or the
 * textarea fallback, then reflect success/failure on the button label. A host
 * rejection is final: it toasts the original error and never falls back.
 */
function copyText(text, button, options = {}) {
  const schedule = options.schedule ?? defaultSchedule;
  const done = ok => {
    if (!button) return;
    const label = button.dataset.copyLabel || button.textContent;
    button.dataset.copyLabel = label;
    button.textContent = ok ? '已复制' : '复制失败';
    if (button._copyTimer != null && typeof clearTimeout === 'function') clearTimeout(button._copyTimer);
    button._copyTimer = schedule(() => {
      try { button.textContent = label; } catch { /* detached */ }
    }, 1400);
  };
  const fail = error => {
    done(false);
    notifyFailure(options, `复制失败：${failureMessage(error)}`);
  };
  const value = String(text ?? '');
  const document = options.document ?? globalThis.document;
  const hostCopy = hostCopyFunction();
  if (hostCopy) {
    Promise.resolve().then(() => hostCopy(value)).then(result => {
      if (result?.ok === false) {
        const reason = result?.error;
        fail(typeof reason === 'string' ? reason : reason?.message ?? result?.message ?? '主机拒绝写入剪贴板');
      } else done(true);
    }, fail);
    return;
  }
  const writeFallback = clipboardError => fallbackCopy(value, document, ok => {
    if (ok) done(true);
    else fail(clipboardError ?? '浏览器不支持剪贴板写入');
  });
  if (typeof globalThis.navigator !== 'undefined' && globalThis.navigator.clipboard?.writeText) {
    Promise.resolve().then(() => globalThis.navigator.clipboard.writeText(value)).then(() => done(true), writeFallback);
    return;
  }
  writeFallback(null);
}

/**
 * Render a marked code token into an allowlisted DOM block.
 * @param {HTMLElement} parent
 * @param {{lang?: string, text?: string}} token
 * @param {{document?: Document, highlight?: boolean, toast?: (text: string, options: {tone: string, holdMs: number}) => void, hljs?: {getLanguage?: (lang: string) => unknown, highlight?: (code: string, options: object) => {value: string}}, schedule?: (fn: () => void, ms: number) => unknown}} [options]
 */
export function renderCodeBlock(parent, token, options = {}) {
  const document = options.document ?? parent.ownerDocument ?? globalThis.document;
  const lang = codeLanguage(token?.lang);
  const source = String(token?.text ?? '');

  const wrapper = document.createElement('div');
  wrapper.className = 'markdown-code md-code-block';
  wrapper.setAttribute('data-lang', lang);

  const head = document.createElement('div');
  head.className = 'md-code-head';
  head.dataset.uiAction = 'copy-wrap';

  const label = document.createElement('span');
  label.className = 'md-code-lang';
  label.textContent = lang;

  const wrap = document.createElement('button');
  wrap.type = 'button';
  wrap.setAttribute('type', 'button');
  wrap.className = 'md-wrap-btn';
  wrap.textContent = '自动换行';
  wrap.setAttribute('aria-label', '自动换行');
  wrap.setAttribute('aria-pressed', 'false');

  const copy = document.createElement('button');
  copy.type = 'button';
  copy.setAttribute('type', 'button');
  copy.className = 'md-copy-btn tool-copy';
  copy.textContent = '复制';
  copy.dataset.copyLabel = '复制';
  copy.setAttribute('aria-label', `复制 ${lang} 代码`);
  copy.addEventListener('click', event => {
    event.preventDefault();
    event.stopPropagation();
    copyText(source, copy, { document, schedule: options.schedule, toast: options.toast });
  });

  const pre = document.createElement('pre');
  pre.className = 'md-pre';

  wrap.addEventListener('click', event => {
    event.preventDefault();
    event.stopPropagation();
    const wrapped = pre.classList.toggle('wrap');
    wrap.setAttribute('aria-pressed', String(wrapped));
  });

  const code = document.createElement('code');
  code.className = `language-${lang}`;
  const hljs = options.hljs ?? null;
  if (options.highlight !== false && lang !== 'text' && typeof hljs?.getLanguage === 'function' && hljs.getLanguage(lang)) {
    try {
      const highlighted = hljs.highlight(source, { language: lang, ignoreIllegal: true }).value;
      writeHighlighted(code, highlighted, document);
    } catch {
      code.textContent = source;
    }
  } else code.textContent = source;

  head.append(label, wrap, copy);
  pre.append(code);
  wrapper.append(head, pre);
  parent.append(wrapper);
  return { wrapper, head, label, wrapButton: wrap, copyButton: copy, pre, code };
}
