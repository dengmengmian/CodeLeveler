// Markdown note view: reading (safe DOM Markdown), direct editing (Live
// Preview CodeMirror 6), and full Markdown source. The workspace owns
// revisions, CAS and conflict state; this module projects them and keeps the
// raw Markdown document as the single truth for every surface.
import { el, iconNode, confirmDialog } from '../ui.mjs';
import { locateExcerpt } from './search.mjs';
import { renderMarkdown, scrollToHeading } from '../markdown.mjs';
import { createMarkdownEditorAdapter } from './editor-adapter.mjs';
import {
  displayValue, getTitle, managedMetadataSignature, parseFrontmatter, readingParts, updateFrontmatterField, updateFrontmatterList, updateTitle, withoutManagedMetadataLines,
} from './frontmatter.mjs';
import { noteWikilink } from './links.mjs';
import { formatTime, parseWikilinkInner } from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

function documentFor(note) {
  return note.dirty ? (note.draft ?? '') : (note.draft || note.detail?.content || '');
}

function lineDiffChunks(localText, serverText) {
  const localLines = String(localText ?? '').split(/\r?\n/);
  const serverLines = String(serverText ?? '').split(/\r?\n/);
  if (localLines.length * serverLines.length > 600000) {
    return { local: localLines.join('\n'), server: serverLines.join('\n'), omitted: true };
  }
  const n = localLines.length;
  const m = serverLines.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      dp[i][j] = localLines[i] === serverLines[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const ops = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (localLines[i] === serverLines[j]) { ops.push({ kind: 'same', local: localLines[i], server: serverLines[j] }); i += 1; j += 1; }
    else if (dp[i + 1][j] >= dp[i][j + 1]) { ops.push({ kind: 'del', local: localLines[i], server: null }); i += 1; }
    else { ops.push({ kind: 'add', local: null, server: serverLines[j] }); j += 1; }
  }
  while (i < n) { ops.push({ kind: 'del', local: localLines[i], server: null }); i += 1; }
  while (j < m) { ops.push({ kind: 'add', local: null, server: serverLines[j] }); j += 1; }
  const keep = new Set();
  for (let index = 0; index < ops.length; index += 1) {
    if (ops[index].kind === 'same') continue;
    for (let k = Math.max(0, index - 2); k <= Math.min(ops.length - 1, index + 2); k += 1) keep.add(k);
  }
  const localOut = [];
  const serverOut = [];
  let skipped = 0;
  const flushSkip = () => {
    if (!skipped) return;
    localOut.push(`… 省略 ${skipped} 行未变化 …`);
    serverOut.push(`… 省略 ${skipped} 行未变化 …`);
    skipped = 0;
  };
  for (let index = 0; index < ops.length; index += 1) {
    if (!keep.has(index)) { skipped += 1; continue; }
    flushSkip();
    const op = ops[index];
    if (op.local != null) localOut.push(op.local);
    if (op.server != null) serverOut.push(op.server);
    if (op.kind === 'del') serverOut.push('（此行在服务器版本中不存在）');
    if (op.kind === 'add') localOut.push('（本地草稿缺少此行）');
  }
  flushSkip();
  return { local: localOut.join('\n'), server: serverOut.join('\n'), omitted: false };
}

export function renderNoteView(ws, host, nodeId) {
  const note = ws.ensureNote(nodeId);
  const scroller = host.closest?.('.ms-content') ?? host;
  const previousScroll = Number(scroller?.scrollTop) || 0;
  const article = el('article', 'ms-document ms-note-view');
  host.append(article);
  let adapter = null;
  let destroyed = false;
  let selectionBar = null;
  let removeSuggestions = null;
  let currentTitle = '';
  let lightbox = null;
  let findState = null;
  let tocOpen = false;
  let composed = false;

  function saveScroll() {
    if (!note.scrollPositions) note.scrollPositions = {};
    note.scrollPositions[note.mode] = Number(scroller?.scrollTop) || 0;
  }
  let scrollTimer = null;
  const onScroll = () => {
    if (!scroller?.addEventListener) return;
    if (scrollTimer) clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => { scrollTimer = null; saveScroll(); }, 80);
  };
  scroller?.addEventListener?.('scroll', onScroll, { passive: true });
  article.addEventListener('click', event => {
    if (!adapter || event.defaultPrevented || event.button !== 0) return;
    if (event.target.closest?.('button, a, input, textarea, select, summary, details, [contenteditable="true"], .cm-editor, .ms-properties, .ms-conflict, .ms-banner')) return;
    event.preventDefault();
    adapter.focusEnd?.();
  });

  function applyDocument(mutator, { titleInput = null } = {}) {
    const current = adapter ? adapter.getDocument() : documentFor(note);
    let next;
    try {
      next = mutator(current);
      if (next === current) return true;
      if (adapter) adapter.applyDocument(next, { preserveHistory: false });
      else note.draft = next;
    } catch (error) {
      ws.toast(error?.message || '无法更新文档', { tone: 'warning', holdMs: 3000 });
      return false;
    }
    ws.noteDraftChanged(nodeId, next);
    return true;
  }

  function closeLightbox() {
    if (!lightbox) return;
    const restore = lightbox.restore;
    lightbox.element.remove();
    document.removeEventListener('keydown', lightbox.onKey, true);
    lightbox = null;
    restore?.focus?.();
  }

  function openLightbox(info) {
    closeLightbox();
    const overlay = el('div', 'ms-lightbox');
    overlay.setAttribute('role', 'dialog');
    overlay.setAttribute('aria-modal', 'true');
    overlay.setAttribute('aria-label', info.alt || '图片预览');
    const card = el('div', 'ms-lightbox-card');
    const img = el('img', 'ms-lightbox-image');
    img.src = info.src;
    img.alt = info.alt || '';
    const close = el('button', 'ms-lightbox-close', '×');
    close.type = 'button';
    close.setAttribute('aria-label', '关闭图片预览');
    close.addEventListener('click', closeLightbox);
    card.append(img);
    if (info.alt || info.title) card.append(el('div', 'ms-lightbox-caption', [info.alt, info.title].filter(Boolean).join(' · ')));
    overlay.append(close, card);
    overlay.addEventListener('click', event => { if (event.target === overlay) closeLightbox(); });
    const onKey = event => {
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeLightbox(); }
    };
    document.addEventListener('keydown', onKey, true);
    document.body.append(overlay);
    lightbox = { element: overlay, onKey, restore: document.activeElement };
    close.focus();
  }

  function clearFindHighlights() {
    try { CSS.highlights?.delete?.('ms-find'); CSS.highlights?.delete?.('ms-find-current'); } catch { /* unsupported */ }
  }

  function revealSearch({ query, snippet }) {
    // Wait for the view's own scroll restoration before revealing the hit.
    requestAnimationFrame(() => {
      if (destroyed || !note.detail) return;
      clearFindHighlights();
      if (adapter) {
        const doc = adapter.getDocument();
        const start = readingParts(doc).bodyStart;
        const match = locateExcerpt(doc.slice(start), query, snippet);
        if (match) {
          adapter.selectOffset(start + match.from, start + match.to);
          return;
        }
      }
      for (const root of [article.querySelector('.ms-doc-body'), article.querySelector('.ms-doc-title')]) {
        if (!root) continue;
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
          acceptNode: node => node.parentElement?.closest('.md-copy-btn, .md-anchor-btn') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
        });
        const runs = [];
        let text = '';
        let node;
        while ((node = walker.nextNode())) {
          runs.push({ node, start: text.length });
          text += node.nodeValue;
        }
        const match = locateExcerpt(text, query, snippet);
        if (!match) continue;
        const first = runs.findLast(run => run.start <= match.from);
        const last = runs.findLast(run => run.start < match.to);
        const range = document.createRange();
        range.setStart(first.node, match.from - first.start);
        range.setEnd(last.node, match.to - last.start);
        if (globalThis.CSS?.highlights && typeof Highlight !== 'undefined') {
          CSS.highlights.set('ms-find-current', new Highlight(range));
        }
        const bounds = range.getBoundingClientRect();
        scroller.scrollTop += bounds.top - scroller.getBoundingClientRect().top - scroller.clientHeight / 2;
        return;
      }
      ws.toast?.(note.detail.content_truncated ? '仅显示笔记开头，未能在预览部分定位。' : '当前正文中未找到相同文字，可能匹配了路径或其他属性。', { tone: 'info' });
    });
  }

  function createFindBar(body) {
    const bar = el('div', 'ms-find-bar');
    bar.setAttribute('role', 'search');
    const input = el('input', 'ms-input ms-find-input');
    input.type = 'search';
    input.placeholder = '在文档中查找';
    input.setAttribute('aria-label', '在文档中查找');
    const count = el('span', 'ms-find-count', '0/0');
    const prev = el('button', 'ms-tool-btn', '↑');
    prev.type = 'button';
    prev.setAttribute('aria-label', '上一个匹配');
    const next = el('button', 'ms-tool-btn', '↓');
    next.type = 'button';
    next.setAttribute('aria-label', '下一个匹配');
    const close = el('button', 'ms-tool-btn', '×');
    close.type = 'button';
    close.setAttribute('aria-label', '关闭查找');
    bar.append(input, count, prev, next, close);
    const state = { bar, input, count, ranges: [], index: 0, body };
    prev.addEventListener('click', () => moveFind(-1));
    next.addEventListener('click', () => moveFind(1));
    close.addEventListener('click', () => closeFind());
    input.addEventListener('input', () => runFind(state.input.value));
    input.addEventListener('keydown', event => {
      if (event.key === 'Escape') { event.preventDefault(); closeFind(); }
      else if (event.key === 'Enter') { event.preventDefault(); moveFind(event.shiftKey ? -1 : 1); }
    });
    return state;
  }

  function runFind(query) {
    if (!findState) return;
    clearFindHighlights();
    const needle = String(query ?? '');
    findState.ranges = [];
    findState.index = 0;
    if (!needle) { findState.count.textContent = '0/0'; return; }
    const root = findState.body;
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode: node => (node.parentElement?.closest?.('.md-copy-btn, .md-anchor-btn') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT),
    });
    const lower = needle.toLowerCase();
    const ranges = [];
    let node;
    while ((node = walker.nextNode())) {
      const text = node.nodeValue ?? '';
      const lowerText = text.toLowerCase();
      let from = 0;
      while (from <= lowerText.length) {
        const at = lowerText.indexOf(lower, from);
        if (at < 0) break;
        const range = document.createRange();
        range.setStart(node, at);
        range.setEnd(node, at + needle.length);
        ranges.push(range);
        from = at + Math.max(1, needle.length);
      }
    }
    findState.ranges = ranges;
    findState.count.textContent = ranges.length ? `1/${ranges.length}` : '0/0';
    try {
      if (globalThis.CSS?.highlights && typeof Highlight !== 'undefined' && ranges.length) {
        CSS.highlights.set('ms-find', new Highlight(...ranges));
      }
    } catch { /* CSS Custom Highlight unsupported: navigation still scrolls */ }
    if (ranges.length) focusFindMatch(0);
  }

  function highlightCurrentFind() {
    if (!findState?.ranges.length) return;
    const range = findState.ranges[findState.index];
    if (!range) return;
    try {
      if (globalThis.CSS?.highlights && typeof Highlight !== 'undefined') {
        CSS.highlights.set('ms-find-current', new Highlight(range));
      }
    } catch { /* unsupported */ }
    findState.count.textContent = `${findState.index + 1}/${findState.ranges.length}`;
  }

  function focusFindMatch(index) {
    if (!findState?.ranges.length) return;
    const total = findState.ranges.length;
    findState.index = (index + total) % total;
    const range = findState.ranges[findState.index];
    highlightCurrentFind();
    const anchor = range.startContainer?.parentElement;
    anchor?.scrollIntoView?.({ block: 'center', behavior: 'smooth' });
  }

  function moveFind(delta) {
    if (!findState?.ranges.length) return;
    focusFindMatch(findState.index + delta);
  }

  function closeFind() {
    if (!findState) return;
    clearFindHighlights();
    findState.bar.remove();
    findState = null;
  }

  function openFind() {
    if (!findState || !findState.bar.isConnected) return;
    findState.bar.hidden = false;
    findState.input.focus();
    findState.input.select?.();
  }

  function buildReading(article, contentText, notePath, title) {
    const fm = parseFrontmatter(contentText);
    if (fm.hasFrontmatter && !fm.valid) {
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'alert');
      warning.append(
        iconNode('alert', { size: 14 }),
        el('span', undefined, `文档 Frontmatter 无法解析：${(fm.errorMessage || '格式无效').replace(/。$/, '')}。原始内容已保留，没有被当作正文覆盖。`),
      );
      const source = el('button', 'button secondary small', note.detail?.content_out_of_sync ? '查看只读源码' : '查看可修复区域');
      source.disabled = ws.statusBrowsing() || Boolean(note.detail?.content_truncated);
      source.type = 'button';
      source.addEventListener('click', () => ws.setNoteMode(nodeId, 'source'));
      warning.append(source);
      article.append(warning);
      const safe = withoutManagedMetadataLines(contentText).replace(/^\s*\n/, '');
      if (safe.trim()) {
        const raw = el('pre', 'ms-raw ms-invalid-source');
        raw.setAttribute('aria-label', 'Markdown 诊断内容（系统元数据已隐藏）');
        raw.textContent = safe;
        article.append(raw);
      }
      return;
    }
    const reading = readingParts(contentText);
    const tools = el('div', 'ms-reading-tools');
    let toc = [];
    const tocHost = el('div', 'ms-toc-pop');
    tocHost.hidden = true;
    const body = el('div', 'ms-doc-body markdown');
    const result = renderMarkdown(body, reading.body, {
      resolveWikilink: target => ws.resolveWikilinkTarget?.(target, nodeId) ?? null,
      onWikilink: link => ws.openWikilink(nodeId, link),
      resolveRelative: href => ws.resolveRelativeTarget?.(notePath, href) ?? null,
      onOpenNote: (target, info) => {
        ws.openNote(target.node_id, { title: target.title || target.path, mode: 'read' });
        if (info?.anchor) ws.queueAnchorScroll?.(info.anchor);
      },
      onOpenAsset: asset => ws.openAsset(asset.asset_id),
      hydrateImage: ({ figure, img, href, alt }) => {
        img.classList.add('md-image-loading');
        Promise.resolve(ws.loadNoteImage?.(notePath, href)).then(url => {
          if (!img.isConnected) return;
          img.classList.remove('md-image-loading');
          if (url) { img.src = url; img.classList.add('md-image-loaded'); return; }
          img.classList.add('md-image-missing');
          img.removeAttribute('src');
          img.setAttribute('aria-label', `图片不可用：${alt || href}`);
          img.title = `图片不存在或不可访问：${href}`;
          figure.classList.add('md-figure-missing');
          if (!figure.querySelector('.md-image-missing-note')) {
            const missing = el('span', 'md-image-missing md-image-missing-note', `[图片不可用：${alt || href}]`);
            figure.append(missing);
          }
        }).catch(() => {
          img.classList.remove('md-image-loading');
          img.classList.add('md-image-missing');
        });
      },
      onImage: info => openLightbox(info),
      onAnchor: anchor => scrollToHeading(body, anchor),
      onHeadingLink: async id => {
        const ok = await ws.copyToClipboard?.(`#${id}`);
        ws.toast?.(ok ? '已复制标题链接' : '复制链接失败', { tone: ok ? 'success' : 'error', holdMs: 1800 });
      },
      onLink: href => ws.openExternal(href),
    });
    toc = result?.toc ?? [];
    if (toc.length) {
      const tocLabel = open => `${open ? '▾' : '▸'} 目录（${toc.length}）`;
      const tocButton = el('button', 'ms-reading-tool ms-toc-pill', tocLabel(false));
      tocButton.type = 'button';
      tocButton.setAttribute('aria-expanded', 'false');
      tocButton.addEventListener('click', () => {
        tocOpen = !tocOpen;
        tocHost.hidden = !tocOpen;
        tocButton.textContent = tocLabel(tocOpen);
        tocButton.setAttribute('aria-expanded', String(tocOpen));
      });
      for (const item of toc) {
        const button = el('button', `ms-toc-item ms-toc-depth-${item.depth}`, item.text);
        button.type = 'button';
        button.addEventListener('click', () => {
          scrollToHeading(body, item.id);
          tocOpen = false;
          tocHost.hidden = true;
          tocButton.textContent = tocLabel(false);
          tocButton.setAttribute('aria-expanded', 'false');
        });
        tocHost.append(button);
      }
      tools.append(tocButton, tocHost);
    }
    if (tools.childElementCount) article.append(tools);
    body.addEventListener('dblclick', event => {
      if (event.target.closest?.('a, button, pre, code')) return;
      ws.setNoteMode(nodeId, 'edit');
    });
    article.append(body);
  }

  function revealAnchor() {
    if (!note.pendingAnchor || destroyed || !note.detail || note.loading) return;
    const anchor = note.pendingAnchor;
    note.pendingAnchor = null;
    const body = article.querySelector('.ms-doc-body');
    if (body && scrollToHeading(body, anchor)) return;
    if (adapter) {
      const match = [...adapter.getDocument().matchAll(/^#{1,6}\s+(.+)$/gm)]
        .find(hit => hit[1].trim().toLowerCase() === anchor.toLowerCase());
      if (match) { adapter.selectOffset(match.index); return; }
    }
    ws.toast?.('这篇笔记中未找到目标标题。', { tone: 'info', holdMs: 2600 });
  }

  function buildProperties(article, contentText, { readOnly = false } = {}) {
    const fm = parseFrontmatter(contentText);
    if (!fm.hasFrontmatter || fm.fields.length === 0) return;
    if (!fm.valid) {
      if (readOnly) return;
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'alert');
      warning.append(el('span', undefined, 'Frontmatter 暂时无法解析；原始内容已保留，请先修复格式后再编辑属性。'));
      article.append(warning);
      return;
    }
    // System `mkp_*` fields never enter the ordinary Properties panel. Only
    // fields owned by the user are projected and editable here.
    const customFields = fm.fields.filter(field => {
      if (field.managed) return false;
      if (field.key === 'title' && String(field.value ?? '').trim() === String(currentTitle ?? '').trim()) return false;
      return true;
    });
    if (!customFields.length) return;
    const details = el('details', 'ms-properties ms-frontmatter-widget');
    details.open = Boolean(note.propertiesOpen);
    details.dataset.frontmatterState = 'valid';
    details.addEventListener('toggle', () => { note.propertiesOpen = details.open; });
    const summary = el('summary', 'ms-properties-summary');
    const toggleLabel = el('span', 'ms-properties-toggle', details.open ? '收起' : '展开');
    summary.append(
      el('span', 'ms-properties-title', `属性 ${customFields.length}`),
      toggleLabel,
    );
    details.addEventListener('toggle', () => {
      toggleLabel.textContent = details.open ? '收起' : '展开';
    });
    details.append(summary);
    const list = el('div', 'ms-properties-list');
    for (const field of customFields) {
      const row = el('div', 'ms-properties-row');
      row.dataset.fieldKey = field.key;
      row.dataset.fieldManaged = 'false';
      const labelWrap = el('div', 'ms-property-label');
      labelWrap.append(el('span', 'ms-property-key', field.key));
      row.append(labelWrap);
      const isStringArray = Array.isArray(field.value) && field.value.every(v => v == null || ['string', 'number', 'boolean'].includes(typeof v));
      if (readOnly) {
        if (isStringArray) {
          const pills = el('div', 'ms-tag-pills');
          for (const item of field.value.filter(v => v != null && String(v).trim())) {
            pills.append(el('span', 'ms-tag-pill', String(item)));
          }
          if (!pills.childElementCount) pills.append(el('span', 'ms-muted ms-small', '无'));
          row.append(pills);
        } else {
          const valueText = field.multiline && typeof field.value === 'string'
            ? (() => {
                const lines = field.value.split('\n');
                return lines.slice(0, 6).join('\n') + (lines.length > 6 ? '\n…' : '');
              })()
            : displayValue(field);
          row.append(el('div', 'ms-property-readonly', valueText));
        }
        list.append(row);
        continue;
      }
      if (isStringArray) {
        const tagEditor = el('div', 'ms-tag-editor');
        const pillsWrap = el('div', 'ms-tag-pills');
        let currentItems = field.value.map(v => String(v ?? '').trim()).filter(Boolean);
        const error = el('div', 'ms-property-error');
        error.setAttribute('role', 'alert');
        error.hidden = true;
        const commitItems = nextItems => {
          const current = adapter ? adapter.getDocument() : documentFor(note);
          try {
            const next = updateFrontmatterList(current, field.key, nextItems);
            if (adapter) adapter.applyDocument(next, { preserveHistory: false });
            else note.draft = next;
            error.hidden = true;
            currentItems = nextItems;
            ws.noteDraftChanged(nodeId, next);
            renderPills();
          } catch (err) {
            error.textContent = err?.message || '标签保存失败';
            error.hidden = false;
          }
        };
        const renderPills = () => {
          pillsWrap.replaceChildren();
          for (let idx = 0; idx < currentItems.length; idx += 1) {
            const item = currentItems[idx];
            const pill = el('span', 'ms-tag-pill ms-tag-pill-edit');
            pill.append(el('span', undefined, item));
            const del = el('button', 'ms-tag-remove', '×');
            del.type = 'button';
            del.setAttribute('aria-label', `删除 ${item}`);
            del.addEventListener('click', () => commitItems(currentItems.filter((_, i) => i !== idx)));
            pill.append(del);
            pillsWrap.append(pill);
          }
          const addInput = el('input', 'ms-tag-add-input');
          addInput.type = 'text';
          addInput.placeholder = '+ 添加标签';
          addInput.setAttribute('aria-label', `添加 ${field.key}`);
          addInput.addEventListener('keydown', event => {
            if (event.key === 'Enter' || event.key === ',' || event.key === '，') {
              event.preventDefault();
              const val = addInput.value.trim();
              if (!val) return;
              if (!currentItems.includes(val)) commitItems([...currentItems, val]);
              else addInput.value = '';
            }
          });
          pillsWrap.append(addInput);
        };
        renderPills();
        tagEditor.append(pillsWrap, error);
        row.append(tagEditor);
        list.append(row);
        continue;
      }
      if (field.editable) {
        const error = el('div', 'ms-property-error');
        error.setAttribute('role', 'alert');
        error.hidden = true;
        const control = el('input', 'ms-input ms-property-input');
        control.type = 'text';
        control.value = Array.isArray(field.value) ? field.value.join(', ') : (field.value == null ? '' : String(field.value));
        control.setAttribute('aria-label', `编辑属性 ${field.key}`);
        control.dataset.fieldKey = field.key;
        let original = control.value;
        const commit = () => {
          if (control.value === original) return;
          const current = adapter ? adapter.getDocument() : documentFor(note);
          let next;
          try {
            next = updateFrontmatterField(current, field.key, control.value);
            if (adapter) adapter.applyDocument(next, { preserveHistory: false });
            else note.draft = next;
          } catch (err) {
            error.textContent = err?.message || '属性值无效，已保留原文';
            error.hidden = false;
            return;
          }
          error.hidden = true;
          ws.noteDraftChanged(nodeId, next);
          const refreshed = parseFrontmatter(next).fields.find(item => item.key === field.key);
          original = refreshed ? (Array.isArray(refreshed.value) ? refreshed.value.join(', ') : String(refreshed.value ?? '')) : control.value;
          control.value = original;
        };
        control.addEventListener('change', commit);
        control.addEventListener('keydown', event => {
          if (event.key === 'Enter') { event.preventDefault(); control.blur(); }
          else if (event.key === 'Escape') { event.preventDefault(); control.value = original; error.hidden = true; control.blur(); }
        });
        const valueWrap = el('div', 'ms-property-value');
        valueWrap.append(control, error);
        row.append(valueWrap);
      } else {
        const value = el('div', 'ms-property-readonly', displayValue(field));
        if (field.multiline && typeof field.value === 'string') value.textContent = field.value.split('\n').slice(0, 4).join('\n');
        row.append(value);
        const jump = el('button', 'button ghost small ms-property-source', '源码编辑');
        jump.type = 'button';
        jump.title = `在源码中编辑 ${field.key}`;
        jump.addEventListener('click', () => ws.openFieldSource(nodeId, field.key));
        row.append(jump);
      }
      list.append(row);
    }
    details.append(list);
    article.append(details);
  }

  function updateSelectionBar() {
    if (!selectionBar) return;
    if (note.mode !== 'edit' || !adapter) { selectionBar.hidden = true; return; }
    const rect = adapter.getSelectionRect?.();
    if (!rect) { selectionBar.hidden = true; return; }
    selectionBar.hidden = false;
    const width = 300;
    const left = Math.max(8, Math.min(innerWidth - width - 8, (rect.left + rect.right) / 2 - width / 2));
    const top = Math.max(8, rect.top - 44);
    selectionBar.style.left = `${left}px`;
    selectionBar.style.top = `${top}px`;
  }

  function createSelectionBar() {
    const bar = el('div', 'ms-selection-bar');
    bar.setAttribute('role', 'toolbar');
    bar.setAttribute('aria-label', '选区格式');
    bar.hidden = true;
    const add = (label, title, kind) => {
      const button = el('button', 'ms-selection-btn', label);
      button.type = 'button';
      button.title = title;
      button.setAttribute('aria-label', title);
      button.addEventListener('mousedown', event => event.preventDefault());
      button.addEventListener('click', () => {
        ws.formatActive(kind);
        setTimeout(updateSelectionBar, 0);
      });
      bar.append(button);
      return button;
    };
    add('B', '加粗（⌘B）', 'bold');
    add('I', '斜体（⌘I）', 'italic');
    add('`', '行内代码', 'code');
    add('[[ ]]', 'Wikilink（⌘K）', 'wikilink');
    const menuWrap = el('div', 'ms-selection-menu-wrap');
    const menuButton = el('button', 'ms-selection-btn', 'Aa');
    menuButton.type = 'button';
    menuButton.title = '更多格式';
    menuButton.setAttribute('aria-label', '更多格式');
    menuButton.setAttribute('aria-haspopup', 'menu');
    menuButton.setAttribute('aria-expanded', 'false');
    const menu = el('div', 'ms-selection-menu');
    menu.setAttribute('role', 'menu');
    menu.hidden = true;
    for (const [label, kind] of [['标题', 'heading'], ['引用', 'quote'], ['无序列表', 'bullet'], ['有序列表', 'ordered'], ['任务列表', 'task'], ['删除线', 'strike'], ['链接', 'link'], ['代码块', 'codeblock']]) {
      const item = el('button', 'ms-selection-menu-item', label);
      item.type = 'button';
      item.setAttribute('role', 'menuitem');
      item.addEventListener('mousedown', event => event.preventDefault());
      item.addEventListener('click', () => {
        ws.formatActive(kind);
        menu.hidden = true;
        menuButton.setAttribute('aria-expanded', 'false');
        setTimeout(updateSelectionBar, 0);
      });
      menu.append(item);
    }
    menuButton.addEventListener('click', () => {
      menu.hidden = !menu.hidden;
      menuButton.setAttribute('aria-expanded', String(!menu.hidden));
    });
    menuWrap.append(menuButton, menu);
    bar.append(menuWrap);
    document.body.append(bar);
    selectionBar = bar;
  }

  function renderConflict(state) {
    const conflict = state.conflict;
    const box = el('section', 'ms-conflict');
    box.setAttribute('role', 'alert');
    box.append(el('h3', undefined, '保存冲突：未覆盖任何一方内容'));
    box.append(el('p', undefined, conflict.message || '文件在其他位置被修改。你的编辑内容仍然保留，请查看差异后处理。'));
    const localRaw = state.draft ?? conflict.localDraft ?? '';
    const localView = withoutManagedMetadataLines(localRaw);
    const serverRaw = conflict.serverContent;
    const serverView = serverRaw != null ? withoutManagedMetadataLines(serverRaw) : null;
    const serverText = serverView ?? '（未取得服务器内容；请重新加载）';
    const chunks = serverRaw != null
      ? lineDiffChunks(localView, serverView)
      : { local: localView, server: serverText };
    const metadataDiffers = serverRaw != null
      && managedMetadataSignature(localRaw) !== managedMetadataSignature(serverRaw);
    const compare = el('div', 'ms-conflict-compare');
    const left = el('div', 'ms-conflict-side');
    left.append(el('h4', undefined, '我的本地草稿'));
    const leftPre = el('pre', 'ms-raw ms-conflict-diff');
    leftPre.textContent = chunks.local;
    left.append(leftPre);
    const right = el('div', 'ms-conflict-side');
    right.append(el('h4', undefined, '服务器当前版本'));
    const rightPre = el('pre', 'ms-raw ms-conflict-diff');
    rightPre.textContent = chunks.server;
    right.append(rightPre);
    compare.append(left, right);
    box.append(compare);
    if (metadataDiffers) box.append(el('p', 'ms-muted', '系统管理信息也存在差异（原始字段已隐藏）；请重新加载服务器版本或以服务器版本为基线保存草稿。'));
    if (chunks.omitted) box.append(el('p', 'ms-muted', '文档较大，差异按完整文本并排显示。'));
    const actions = el('div', 'ms-row ms-conflict-actions');
    const busy = Boolean(ws.state.action);
    const copy = el('button', 'button secondary small', '复制本地草稿');
    copy.type = 'button';
    copy.addEventListener('click', async () => {
      const ok = await ws.copyToClipboard?.(state.draft ?? conflict.localDraft ?? '');
      ws.toast?.(ok ? '已复制本地草稿' : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 2000 });
    });
    actions.append(copy);
    const reload = el('button', 'button secondary small', '重新加载服务器版本');
    reload.type = 'button';
    reload.disabled = busy;
    reload.addEventListener('click', () => {
      confirmDialog({
        title: '重新加载服务器版本？',
        body: '这会丢弃本地草稿并显示服务器上的当前版本。此操作不可撤销；如仍需本地内容，请先复制草稿。',
        confirm: '丢弃草稿并重新加载', cancel: '取消', danger: true,
      }).then(ok => { if (ok) ws.reloadServerNote(nodeId); });
    });
    actions.append(reload);
    if (ws.statusActive() && conflict.actualHash && conflict.actualRevisionId && conflict.serverContent != null) {
      const adopt = el('button', 'button primary small', '以服务器版本为基线保存草稿');
      adopt.type = 'button';
      adopt.disabled = busy || Boolean(state.detail?.content_out_of_sync);
      adopt.addEventListener('click', () => ws.adoptConflictBase(nodeId));
      actions.append(adopt);
    }
    const later = el('button', 'button ghost small', '保留冲突稍后处理');
    later.type = 'button';
    later.addEventListener('click', () => ws.toast?.('冲突与本地草稿已保留，自动保存保持暂停。', { tone: 'info', holdMs: 2400 }));
    actions.append(later);
    box.append(actions);
    return box;
  }

  function paint() {
    if (destroyed) return;
    removeSuggestions?.();
    if (selectionBar) { selectionBar.hidden = true; }
    if (lightbox) closeLightbox();
    if (findState) closeFind();
    clearFindHighlights();
    const detail = note.detail;
    const summary = detail?.node;
    article.replaceChildren();
    if (!detail && note.loading) {
      article.append(el('div', 'ms-state ms-loading', '正在读取笔记…'));
      return;
    }
    if (!detail && note.error) {
      const copy = localizeRuntimeError(note.error, { context: 'note' });
      article.append(el('div', 'ms-state ms-error'));
      article.lastChild.append(el('strong', undefined, '笔记不可用'), el('p', undefined, copy.message));
      appendTechnicalDetail(article.lastChild, copy.detail);
      const retry = el('button', 'button secondary small', '重新读取');
      retry.type = 'button';
      retry.addEventListener('click', () => ws.reloadNote(nodeId));
      article.lastChild.append(retry);
      if (note.dirty || note.conflict || note.saveUnknown) {
        const draft = el('textarea', 'ms-raw ms-recovered-draft');
        draft.setAttribute('aria-label', '本地未保存草稿');
        draft.readOnly = true;
        draft.rows = 10;
        draft.style.width = '100%';
        draft.style.resize = 'vertical';
        draft.value = withoutManagedMetadataLines(note.draft ?? '');
        const select = el('button', 'button secondary small', '全选草稿');
        select.type = 'button';
        select.addEventListener('click', () => { draft.focus(); draft.select(); });
        const actions = el('div', 'ms-row');
        actions.append(el('strong', undefined, '本地未保存草稿'), select);
        article.append(actions, el('p', 'ms-muted ms-small', '原笔记暂时无法读取。可先复制下方的正文和自定义属性，系统字段已隐藏。'), draft);
      }
      return;
    }
    if (!detail) return;

    const content = documentFor(note);
    const fm = parseFrontmatter(content);
    const preview = ws.statusBrowsing() || detail.content_truncated;
    const readOnly = preview || Boolean(detail.content_out_of_sync);
    const mode = preview || note.mode === 'read' || (readOnly && note.mode !== 'source') ? 'read'
      : fm.hasFrontmatter && !fm.valid ? 'source' : note.mode;
    const title = getTitle(content, summary.title || summary.path || '未命名笔记');
    currentTitle = title;
    article.dataset.nodeId = nodeId;
    article.dataset.mode = mode;
    const notePath = summary.path || '';

    if (note.error) {
      const copy = localizeRuntimeError(note.error, { context: 'note' });
      const banner = el('div', 'ms-banner ms-banner-warning');
      banner.setAttribute('role', 'status');
      banner.append(el('span', 'ms-banner-text', copy.message));
      appendTechnicalDetail(banner, copy.detail);
      article.append(banner);
    }
    if (note.externalChanged && note.dirty) {
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'status');
      warning.append(iconNode('alert', { size: 14 }), el('span', undefined, '文件已在别处修改，保存前请核对差异。当前草稿已保留。'));
      article.append(warning);
    }
    if (note.saveError && !note.conflict) {
      const banner = el('div', `ms-banner ms-banner-${note.saveUnknown ? 'warning' : 'error'}`);
      banner.setAttribute('role', 'alert');
      banner.append(el('span', 'ms-banner-text', note.saveError));
      if (!note.saving && (!readOnly || note.saveUnknown)) {
        const retry = el('button', 'button secondary small', note.saveUnknown ? '确认保存状态' : '重试保存');
        retry.type = 'button';
        retry.addEventListener('click', () => {
          if (note.saveUnknown) ws.confirmUnknownSave?.(nodeId);
          else ws.saveNote(nodeId);
        });
        banner.append(retry);
      }
      article.append(banner);
    }
    if (detail.content_out_of_sync) {
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'status');
      const reload = el('button', 'button secondary small', '重新读取');
      reload.type = 'button';
      reload.addEventListener('click', () => ws.reloadNote(nodeId));
      warning.append(el('span', 'ms-banner-text', note.dirty
        ? '文件已在别处修改。草稿已保留，请在同步后核对差异。'
        : fm.hasFrontmatter && !fm.valid
          ? '文件属性有误，无法同步。请在原文件中修复格式后重新读取。'
          : '文件已在别处修改，正在等待版本同步。当前仅供预览。'), reload);
      article.append(warning);
    }
    if (note.conflict) article.append(renderConflict(note));

    if (mode === 'read') {
      const titleNode = el('h1', 'ms-doc-title');
      titleNode.textContent = title;
      article.append(titleNode);
      if (detail.content_truncated) {
        article.append(el('div', 'ms-banner ms-banner-warning', '笔记内容超过显示上限，当前只读显示前一部分，不会修改原文件。'));
      }
      buildProperties(article, content, { readOnly: true });
      buildReading(article, content, notePath, title);
      ws.setActiveEditor(null);
      return;
    }

    const editingSource = mode === 'source';
    if (readOnly) {
      article.append(el('h1', 'ms-doc-title', title));
    } else {
      const titleInput = el('h1', 'ms-doc-title ms-inline-title');
      titleInput.contentEditable = 'true';
      titleInput.spellcheck = false;
      titleInput.setAttribute('role', 'textbox');
      titleInput.setAttribute('aria-label', '笔记标题');
      titleInput.setAttribute('aria-multiline', 'false');
      titleInput.textContent = title;
      titleInput.addEventListener('compositionstart', () => { composed = true; });
      titleInput.addEventListener('compositionend', () => {
        composed = false;
        titleInput.dispatchEvent(new Event('input', { bubbles: true }));
      });
      titleInput.addEventListener('keydown', event => {
        if (event.isComposing || composed) return;
        if (event.key === 'Enter') {
          event.preventDefault();
          titleInput.blur();
          adapter?.focusBody?.();
        } else if (event.key === 'Escape') {
          event.preventDefault();
          titleInput.textContent = currentTitle;
          titleInput.blur();
        }
      });
      titleInput.addEventListener('paste', event => {
        event.preventDefault();
        const text = String(event.clipboardData?.getData('text/plain') ?? '').replace(/\s+/g, ' ');
        document.execCommand('insertText', false, text);
      });
      const commitTitle = () => {
        const nextTitleText = String(titleInput.textContent ?? '').replace(/\s+/g, ' ').trim();
        if (!nextTitleText) { titleInput.textContent = currentTitle; return; }
        if (nextTitleText === currentTitle) return;
        const ok = applyDocument(current => updateTitle(current, nextTitleText), { titleInput });
        if (ok) currentTitle = nextTitleText;
        else {
          const current = adapter ? adapter.getDocument() : documentFor(note);
          titleInput.textContent = getTitle(current, currentTitle);
        }
      };
      titleInput.addEventListener('input', () => {
        if (composed || titleInput.isComposing) return;
        const nextTitleText = String(titleInput.textContent ?? '').replace(/\s+/g, ' ').trim();
        if (!nextTitleText) return;
        if (nextTitleText === currentTitle) return;
        const ok = applyDocument(current => updateTitle(current, nextTitleText), { titleInput });
        if (ok) currentTitle = nextTitleText;
      });
      titleInput.addEventListener('blur', commitTitle);
      article.append(titleInput);
    }
    if (!editingSource) {
      buildProperties(article, content);
    }

    const editorWrap = el('div', 'ms-editor-wrap');
    editorWrap.dataset.frontmatterView = editingSource ? 'source' : 'body';
    editorWrap.dataset.frontmatterState = fm.hasFrontmatter ? (fm.valid ? 'valid' : 'invalid') : 'none';
    const editorHost = el('div', 'ms-editor-host');
    editorHost.dataset.nodeId = nodeId;
    editorWrap.append(editorHost);
    const emptyHint = editingSource ? null : el('button', 'ms-editor-empty-hint', '开始输入正文…');
    if (emptyHint) {
      emptyHint.type = 'button';
      emptyHint.addEventListener('click', () => adapter?.focusEnd?.());
      editorWrap.append(emptyHint);
    }
    editorWrap.addEventListener('mousedown', event => {
      if (!adapter || event.button !== 0) return;
      if (event.target.closest?.('button, a, input, textarea, select, .cm-line')) return;
      if (!event.target.closest?.('.cm-editor')) return;
      event.preventDefault();
      event.stopPropagation();
      adapter.focusEnd?.();
    }, true);
    editorWrap.addEventListener('click', event => {
      if (!adapter || event.defaultPrevented || event.button !== 0) return;
      if (event.target.closest?.('button, a, input, textarea, select')) return;
      if (event.target.closest?.('.cm-editor')) {
        if (document.activeElement?.closest?.('.cm-editor')) adapter.ensureVisibleSelection?.();
        else adapter.focusBody?.();
        return;
      }
      event.preventDefault();
      adapter.focusEnd?.();
    });
    if (!editingSource) {
      const fmtBar = el('div', 'ms-format-bar');
      fmtBar.setAttribute('role', 'toolbar');
      fmtBar.setAttribute('aria-label', '快捷格式工具栏');
      const addFmt = (label, title, onRun) => {
        const b = el('button', 'ms-format-btn', label);
        b.type = 'button';
        b.title = title;
        b.addEventListener('mousedown', e => e.preventDefault());
        b.addEventListener('click', onRun);
        fmtBar.append(b);
      };
      addFmt('H2', '二级标题', () => ws.formatActive('h2'));
      addFmt('H3', '三级标题', () => ws.formatActive('h3'));
      addFmt('B', '加粗', () => ws.formatActive('bold'));
      addFmt('I', '斜体', () => ws.formatActive('italic'));
      addFmt('列表', '无序列表', () => ws.formatActive('bullet'));
      addFmt('待办', '任务列表', () => ws.formatActive('task'));
      addFmt('代码', '代码块', () => ws.formatActive('codeblock'));
      addFmt('引用', '引用块', () => ws.formatActive('quote'));
      addFmt('[[ 双链', '插入双向链接（输入 [[ 可自动补全）', () => {
        adapter?.insertText?.('[[');
        setTimeout(updateWikilinkSuggest, 10);
      });
      article.append(fmtBar);
    }
    const suggestPop = el('div', 'ms-wikilink-suggest');
    suggestPop.setAttribute('role', 'listbox');
    suggestPop.hidden = true;
    let suggestItems = [];
    let suggestIndex = 0;
    let suggestRange = null;
    let searchTimer;
    const closeWikilinkSuggest = () => {
      clearTimeout(searchTimer);
      suggestPop.hidden = true;
      suggestItems = [];
      suggestRange = null;
    };
    const pickWikilink = item => {
      if (!adapter || !suggestRange || !item) return;
      const text = noteWikilink(item);
      if (!text) { ws.toast?.('此路径无法表示为双链。', { tone: 'info' }); return; }
      adapter.replaceRange(suggestRange.from, suggestRange.to, text);
      closeWikilinkSuggest();
    };
    const renderWikilinkSuggest = () => {
      suggestPop.replaceChildren();
      if (!suggestItems.length) { suggestPop.hidden = true; return; }
      for (let i = 0; i < suggestItems.length; i += 1) {
        const item = suggestItems[i];
        const row = el('button', `ms-wikilink-option${i === suggestIndex ? ' active' : ''}`);
        row.type = 'button';
        row.setAttribute('role', 'option');
        row.setAttribute('aria-selected', String(i === suggestIndex));
        row.append(
          el('span', 'ms-wikilink-opt-title', item.title || item.path),
          el('span', 'ms-wikilink-opt-path', item.path || ''),
        );
        row.addEventListener('mousedown', e => { e.preventDefault(); pickWikilink(item); });
        suggestPop.append(row);
      }
      const coords = adapter?.getCursorCoords?.();
      if (coords) {
        const estH = Math.min(240, suggestItems.length * 46 + 14);
        const placeAbove = coords.bottom + 8 + estH > window.innerHeight - 28;
        suggestPop.style.left = `${Math.max(12, Math.min(window.innerWidth - 310, coords.left))}px`;
        suggestPop.style.top = `${placeAbove ? Math.max(12, coords.top - estH - 6) : coords.bottom + 6}px`;
      }
      suggestPop.hidden = false;
    };
    const updateWikilinkSuggest = () => {
      if (destroyed || !suggestPop.isConnected || editingSource || !adapter || readOnly) { closeWikilinkSuggest(); return; }
      const sel = adapter.getSelection?.();
      if (!sel || sel.from !== sel.to) { closeWikilinkSuggest(); return; }
      const doc = adapter.getDocument?.() ?? '';
      const before = doc.slice(Math.max(0, sel.head - 80), sel.head);
      const match = /\[\[([^\[\]\n\r]*)$/.exec(before);
      if (!match) { closeWikilinkSuggest(); return; }
      const query = match[1].trim().toLowerCase();
      clearTimeout(searchTimer);
      const range = { from: sel.head - match[0].length, to: sel.head + (doc.startsWith(']]', sel.head) ? 2 : 0) };
      suggestRange = range;
      const visible = n => n.node_id !== nodeId && n.status !== 'deleted'
        && (!query || [n.title, n.path].some(value => value?.toLowerCase().includes(query)));
      suggestItems = (ws.listKnownNotes?.() ?? []).filter(visible).slice(0, 8);
      suggestIndex = 0;
      renderWikilinkSuggest();
      if (query && ws.searchGraphNodes && suggestItems.length < 8) {
        searchTimer = setTimeout(async () => {
          const result = await ws.searchGraphNodes(query, 30);
          if (destroyed || suggestRange !== range || !suggestPop.isConnected || result.error) return;
          const known = new Map(suggestItems.map(item => [item.node_id, item]));
          for (const item of result.items) if (visible(item)) known.set(item.node_id, item);
          suggestItems = [...known.values()].slice(0, 8);
          renderWikilinkSuggest();
        }, 180);
      }
    };
    removeSuggestions = () => { closeWikilinkSuggest(); suggestPop.remove(); };
    editorWrap.addEventListener('focusout', e => {
      if (!editorWrap.contains(e.relatedTarget)) closeWikilinkSuggest();
    });
    editorWrap.addEventListener('keydown', event => {
      if (event.isComposing) return;
      if (suggestPop.hidden || !suggestItems.length) return;
      if (event.key === 'ArrowDown') { event.preventDefault(); event.stopPropagation(); suggestIndex = (suggestIndex + 1) % suggestItems.length; renderWikilinkSuggest(); }
      else if (event.key === 'ArrowUp') { event.preventDefault(); event.stopPropagation(); suggestIndex = (suggestIndex - 1 + suggestItems.length) % suggestItems.length; renderWikilinkSuggest(); }
      else if (event.key === 'Enter' || event.key === 'Tab') { event.preventDefault(); event.stopPropagation(); pickWikilink(suggestItems[suggestIndex]); }
      else if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeWikilinkSuggest(); }
    }, true);
    document.body.append(suggestPop);
    article.append(editorWrap);

    const syncFrontmatterUi = state => {
      if (!state) return;
      const view = editingSource ? 'source' : (state.viewMode === 'source' ? 'source' : 'body');
      const fmState = !state.hasFrontmatter ? 'none' : (state.valid ? 'valid' : 'invalid');
      editorHost.dataset.frontmatterView = view;
      editorHost.dataset.frontmatterState = fmState;
      editorWrap.dataset.frontmatterView = view;
      editorWrap.dataset.frontmatterState = fmState;
    };

    const initialDoc = content;
    const updateEmptyHint = text => {
      if (!emptyHint) return;
      emptyHint.hidden = readingParts(text).body.trim().length > 0;
    };
    updateEmptyHint(initialDoc);
    adapter = createMarkdownEditorAdapter({
      onDocChange: text => {
        updateEmptyHint(text);
        ws.noteDraftChanged(nodeId, text);
        if (selectionBar && !selectionBar.hidden) setTimeout(updateSelectionBar, 0);
        setTimeout(updateWikilinkSuggest, 0);
      },
      onSelectionChange: selection => {
        ws.noteSelectionChanged(nodeId, selection);
        updateSelectionBar();
        setTimeout(updateWikilinkSuggest, 0);
      },
      onFrontmatterStateChange: state => syncFrontmatterUi(state),
      onSaveRequest: () => ws.saveNote(nodeId),
    });
    adapter.mount(editorHost, {
      doc: initialDoc,
      selection: note.selection,
      readOnly,
      theme: ws.currentTheme(),
      frontmatterView: editingSource ? 'source' : 'body',
    });
    syncFrontmatterUi(adapter.getFrontmatterState());
    ws.setActiveEditor(adapter);
    if (note.pendingReveal) {
      const reveal = note.pendingReveal;
      note.pendingReveal = null;
      requestAnimationFrame(() => { if (!destroyed) adapter?.selectOffset(reveal.from, reveal.to); });
    } else if (note.focusEditor) {
      note.focusEditor = false;
      requestAnimationFrame(() => { if (!destroyed) adapter?.focus(); });
    }
    // Moving the CodeMirror selection reveals raw Markdown and removes the
    // link before click. Keep the target mounted unless editing with Alt.
    editorHost.addEventListener('mousedown', event => {
      if (event.button !== 0 || event.altKey || !event.target.closest?.('.cm-lp-link, .cm-lp-wikilink')) return;
      event.preventDefault();
      event.stopPropagation();
    }, true);
    editorHost.addEventListener('click', event => {
      if (event.altKey) return;
      const wikilink = event.target.closest?.('.cm-lp-wikilink');
      if (wikilink) {
        const parsed = parseWikilinkInner(wikilink.dataset.wikilink || '');
        if (parsed) { event.preventDefault(); ws.openWikilink(nodeId, parsed); }
        return;
      }
      const link = event.target.closest?.('.cm-lp-link');
      if (link) {
        event.preventDefault();
        const href = String(link.dataset.href || '');
        if (/^https?:\/\//i.test(href)) ws.openExternal(href);
        else {
          const resolved = ws.resolveRelativeTarget?.(notePath, href);
          if (resolved?.type === 'note') ws.openNote(resolved.note.node_id, { title: resolved.note.title || resolved.note.path });
          else if (resolved?.type === 'asset') ws.openAsset(resolved.asset.asset_id);
          else ws.toast?.(`链接目标不在当前空间或不可访问：${href}`, { tone: 'info', holdMs: 2600 });
        }
      }
    });
    editorHost.addEventListener('keydown', event => {
      if ((event.metaKey || event.ctrlKey) && !event.altKey && String(event.key).toLowerCase() === 'f') {
        event.preventDefault();
        ws.toast?.('编辑模式使用浏览器/编辑器查找；阅读模式按 ⌘F 搜索文档。', { tone: 'info', holdMs: 2200 });
      }
    });
    if (!selectionBar) createSelectionBar();
  }

  paint();
  if (note.mode === 'read' && note.dirty) ws.setActiveEditor(null);

  const restoreTarget = note.scrollPositions?.[note.mode] ?? (note.scrollPositions?.[note.mode] === 0 ? 0 : previousScroll);
  requestAnimationFrame(() => {
    if (destroyed) return;
    const target = note.scrollPositions?.[note.mode] ?? previousScroll;
    if (scroller) scroller.scrollTop = Number(target) || 0;
    revealAnchor();
  });

  return {
    destroy() {
      destroyed = true;
      saveScroll();
      if (scrollTimer) clearTimeout(scrollTimer);
      scroller?.removeEventListener?.('scroll', onScroll);
      if (findState) closeFind();
      clearFindHighlights();
      if (lightbox) closeLightbox();
      removeSuggestions?.();
      if (selectionBar) { selectionBar.remove(); selectionBar = null; }
      if (adapter) {
        const state = adapter.unmount();
        if (state && !note.discardAdapterOnUnmount) {
          note.draft = state.doc;
          note.selection = state.selection;
        }
        note.discardAdapterOnUnmount = false;
        if (ws.editorAdapter === adapter) ws.setActiveEditor(null);
        adapter = null;
      }
    },
    revealSearch,
    revealAnchor,
    focusEditor() {
      if (destroyed) return;
      adapter?.focus();
    },
    openFind() {
      if (destroyed) return;
      if (note.mode !== 'read') return;
      const body = article.querySelector('.ms-doc-body');
      if (!body) return;
      if (!findState) {
        findState = createFindBar(body);
        article.insertBefore(findState.bar, article.querySelector('.ms-reading-tools') ?? body);
      }
      findState.bar.hidden = false;
      findState.input.focus();
    },
    refresh() { paint(); },
  };
}
