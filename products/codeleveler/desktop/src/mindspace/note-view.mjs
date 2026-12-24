// Markdown note view: reading (safe DOM Markdown), direct editing (Live
// Preview CodeMirror 6), and full Markdown source. The workspace owns
// revisions, CAS and conflict state; this module projects them and keeps the
// raw Markdown document as the single truth for every surface.
import { el, iconNode, confirmDialog } from '../ui.mjs';
import { renderMarkdown, scrollToHeading } from '../markdown.mjs';
import { createMarkdownEditorAdapter } from './editor-adapter.mjs';
import {
  displayValue, getTitle, isHiddenManagedField, parseFrontmatter, readingParts, updateFrontmatterField, updateTitle,
} from './frontmatter.mjs';
import { formatTime, parseWikilinkInner } from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

function noteState(ws, nodeId) {
  let note = ws.state.notes[nodeId];
  if (!note) {
    note = {
      detail: null, loading: false, error: null, query: null,
      mode: 'read', savedContent: '', draft: '', baseHash: null, baseRevision: null,
      dirty: false, selection: null, conflict: null, externalChanged: false, saving: false,
      saveError: null, saveUnknown: false, saveTimer: null, pendingSave: false,
      frontmatterView: 'body', propertiesOpen: false, scrollPositions: {}, pendingReveal: null,
      revision: { id: null, detail: null, loading: false, error: null, query: null },
    };
    ws.state.notes[nodeId] = note;
  }
  return note;
}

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
  const note = noteState(ws, nodeId);
  const scroller = host.closest?.('.ms-content') ?? host;
  const previousScroll = Number(scroller?.scrollTop) || 0;
  const article = el('article', 'ms-document ms-note-view');
  host.append(article);
  let adapter = null;
  let destroyed = false;
  let selectionBar = null;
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
    } catch (error) {
      ws.toast(error?.message || '无法更新文档', { tone: 'warning', holdMs: 2600 });
      return false;
    }
    if (next === current) return true;
    if (adapter) adapter.applyDocument(next);
    else note.draft = next;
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
        el('span', undefined, `Frontmatter 无法解析：${fm.errorMessage || '格式无效'}。已保留完整原文，未把 YAML 当正文渲染。`),
      );
      const source = el('button', 'button secondary small', '切到完整源码修复');
      source.type = 'button';
      source.addEventListener('click', () => ws.setNoteMode(nodeId, 'source'));
      warning.append(source);
      article.append(warning);
      const raw = el('pre', 'ms-raw ms-invalid-source');
      raw.setAttribute('aria-label', '完整原始 Markdown（只读）');
      raw.textContent = contentText;
      article.append(raw);
      return;
    }
    const reading = readingParts(contentText);
    const tools = el('div', 'ms-reading-tools');
    let toc = [];
    const tocHost = el('div', 'ms-toc-pop');
    tocHost.hidden = true;
    const body = el('div', 'ms-doc-body markdown');
    const result = renderMarkdown(body, reading.body, {
      resolveWikilink: target => ws.resolveWikilinkTarget?.(target) ?? null,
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
      const tocButton = el('button', 'ms-reading-tool', '目录');
      tocButton.type = 'button';
      tocButton.setAttribute('aria-expanded', 'false');
      tocButton.addEventListener('click', () => {
        tocOpen = !tocOpen;
        tocHost.hidden = !tocOpen;
        tocButton.setAttribute('aria-expanded', String(tocOpen));
      });
      for (const item of toc) {
        const button = el('button', `ms-toc-item ms-toc-depth-${item.depth}`, item.text);
        button.type = 'button';
        button.addEventListener('click', () => {
          scrollToHeading(body, item.id);
          tocOpen = false;
          tocHost.hidden = true;
          tocButton.setAttribute('aria-expanded', 'false');
        });
        tocHost.append(button);
      }
      tools.append(tocButton, tocHost);
    }
    if (tools.childElementCount) article.append(tools);
    article.append(body);
    if (note.pendingAnchor) {
      const anchor = note.pendingAnchor;
      note.pendingAnchor = null;
      setTimeout(() => { if (!destroyed) scrollToHeading(body, anchor); }, 80);
    }
  }

  function buildProperties(article, contentText, { syncTitle = null } = {}) {
    const fm = parseFrontmatter(contentText);
    if (!fm.hasFrontmatter || fm.fields.length === 0) return;
    if (!fm.valid) {
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'alert');
      warning.append(el('span', undefined, `Frontmatter 无法解析：${fm.errorMessage || '格式无效'}。已保留完整源码，请在源码模式修复。`));
      article.append(warning);
      return;
    }
    const details = el('details', 'ms-properties ms-frontmatter-widget');
    details.open = Boolean(note.propertiesOpen);
    details.dataset.frontmatterState = 'valid';
    details.addEventListener('toggle', () => { note.propertiesOpen = details.open; });
    const visibleFields = fm.fields.filter(field => !isHiddenManagedField(field));
    const summary = el('summary', 'ms-properties-summary');
    const managedCount = visibleFields.filter(field => field.managed).length;
    const customCount = visibleFields.filter(field => !field.managed).length;
    summary.append(
      el('span', 'ms-properties-title', `属性 ${visibleFields.length}`),
      el('span', 'ms-properties-meta', `属性摘要 · MindSpace 元数据 ${managedCount} · 自定义属性 ${customCount}`),
      el('span', 'ms-properties-toggle', details.open ? '收起' : '展开'),
    );
    details.addEventListener('toggle', () => {
      const toggle = details.querySelector('.ms-properties-toggle');
      if (toggle) toggle.textContent = details.open ? '收起' : '展开';
    });
    details.append(summary);
    const list = el('div', 'ms-properties-list');
    for (const field of visibleFields) {
      const row = el('div', 'ms-properties-row');
      row.dataset.fieldKey = field.key;
      row.dataset.fieldManaged = String(Boolean(field.managed));
      const labelWrap = el('div', 'ms-property-label');
      labelWrap.append(el('span', 'ms-property-key', field.label || field.key));
      if (field.key !== field.label) labelWrap.append(el('code', 'ms-property-raw-key', field.key));
      if (field.managed) labelWrap.append(el('span', 'ms-property-managed', '托管'));
      row.append(labelWrap);
      const editableCustom = !field.managed && field.editable;
      const editableTitle = field.key === 'mkp_title';
      const editableStatus = field.key === 'mkp_status';
      if (editableCustom || editableTitle || editableStatus) {
        const error = el('div', 'ms-property-error');
        error.hidden = true;
        let control;
        let original;
        let commit;
        if (editableStatus) {
          control = el('select', 'ms-select ms-property-input');
          const currentStatus = String(field.value ?? '').trim() || 'active';
          const options = [['active', 'active'], ['draft', 'draft'], ['archived', 'archived']];
          if (!options.some(([value]) => value === currentStatus)) options.unshift([currentStatus, currentStatus]);
          for (const [value, label] of options) {
            const option = el('option', undefined, label);
            option.value = value;
            control.append(option);
          }
          control.value = currentStatus;
          original = control.value;
          control.setAttribute('aria-label', '编辑属性 mkp_status');
          control.dataset.fieldKey = field.key;
          commit = () => {
            if (control.value === original) return;
            const current = adapter ? adapter.getDocument() : documentFor(note);
            let next;
            try {
              next = updateFrontmatterField(current, field.key, control.value, { allowManaged: true });
            } catch (err) {
              error.textContent = err?.message || '属性值无效，已保留原文';
              error.hidden = false;
              control.value = original;
              return;
            }
            error.hidden = true;
            if (adapter) adapter.applyDocument(next);
            else note.draft = next;
            ws.noteDraftChanged(nodeId, next);
            original = control.value;
          };
        } else {
          control = el('input', 'ms-input ms-property-input');
          control.type = 'text';
          control.value = Array.isArray(field.value) ? field.value.join(', ') : (field.value == null ? '' : String(field.value));
          control.setAttribute('aria-label', `编辑属性 ${field.key}`);
          control.dataset.fieldKey = field.key;
          original = control.value;
          commit = () => {
            if (control.value === original) return;
            const current = adapter ? adapter.getDocument() : documentFor(note);
            let next;
            try {
              next = editableTitle
                ? updateTitle(current, control.value.trim())
                : updateFrontmatterField(current, field.key, control.value);
            } catch (err) {
              error.textContent = err?.message || '属性值无效，已保留原文';
              error.hidden = false;
              return;
            }
            error.hidden = true;
            if (adapter) adapter.applyDocument(next);
            else note.draft = next;
            ws.noteDraftChanged(nodeId, next);
            if (editableTitle) {
              const updatedTitle = getTitle(next, currentTitle);
              original = updatedTitle;
              control.value = updatedTitle;
              syncTitle?.(updatedTitle);
            } else {
              const refreshed = parseFrontmatter(next).fields.find(item => item.key === field.key);
              original = refreshed ? (Array.isArray(refreshed.value) ? refreshed.value.join(', ') : String(refreshed.value ?? '')) : control.value;
              control.value = original;
            }
          };
        }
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
        if (!field.managed && !field.editable) {
          const jump = el('button', 'button ghost small ms-property-source', '源码编辑');
          jump.type = 'button';
          jump.title = `在完整源码中编辑 ${field.key}`;
          jump.addEventListener('click', () => ws.openFieldSource(nodeId, field.key));
          row.append(jump);
        }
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
    box.append(el('p', undefined, conflict.message || '笔记在此次编辑期间发生了变化，未覆盖任何一方。'));
    appendTechnicalDetail(box, conflict.detail);
    const serverText = conflict.serverContent ?? '（未取得服务器内容；请重新加载）';
    const chunks = conflict.serverContent != null ? lineDiffChunks(state.draft || conflict.localDraft || '', serverText) : { local: state.draft || conflict.localDraft || '', server: serverText };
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
    if (chunks.omitted) box.append(el('p', 'ms-muted', '文档较大，差异按完整文本并排显示。'));
    box.append(el('p', 'ms-muted', `基线哈希 ${conflict.expectedHash || '-'} · 当前哈希 ${conflict.actualHash || '-'} · 当前修订 ${conflict.actualRevisionId || '-'}`));
    const actions = el('div', 'ms-row ms-conflict-actions');
    const busy = Boolean(ws.state.action);
    const copy = el('button', 'button secondary small', '复制本地草稿');
    copy.type = 'button';
    copy.addEventListener('click', async () => {
      const ok = await ws.copyToClipboard?.(state.draft || conflict.localDraft || '');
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
    if (conflict.actualHash && conflict.actualRevisionId) {
      const adopt = el('button', 'button primary small', '以服务器版本为基线保存草稿');
      adopt.type = 'button';
      adopt.disabled = busy;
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
      return;
    }
    if (!detail) return;

    const content = documentFor(note);
    const fm = parseFrontmatter(content);
    const mode = fm.hasFrontmatter && !fm.valid && note.mode !== 'read' ? 'source' : note.mode;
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
      warning.append(iconNode('alert', { size: 14 }), el('span', undefined, '笔记已在外部修改；当前草稿保留，保存时会做 CAS 校验，不会直接覆盖。'));
      article.append(warning);
    }
    if (note.saveError && !note.conflict) {
      const banner = el('div', `ms-banner ms-banner-${note.saveUnknown ? 'warning' : 'error'}`);
      banner.setAttribute('role', 'alert');
      banner.append(el('span', 'ms-banner-text', note.saveError));
      if (!note.saving) {
        const retry = el('button', 'button secondary small', note.saveUnknown ? '确认状态并重试保存' : '重试保存');
        retry.type = 'button';
        retry.addEventListener('click', () => ws.saveNote(nodeId));
        banner.append(retry);
      }
      article.append(banner);
    }
    if (note.conflict) article.append(renderConflict(note));

    if (mode === 'read') {
      const titleNode = el('h1', 'ms-doc-title');
      titleNode.textContent = title;
      article.append(titleNode);
      if (detail.content_truncated) {
        article.append(el('div', 'ms-banner ms-banner-warning', `笔记内容超过显示上限（共 ${detail.content_bytes} 字节），仅显示前一部分，当前为只读状态。`));
      }
      buildReading(article, content, notePath, title);
      ws.setActiveEditor(null);
      return;
    }

    const editingSource = mode === 'source';
    if (detail.content_truncated) {
      article.append(el('div', 'ms-state ms-error', '内容超过显示上限，只能只读查看，避免覆盖完整文件。'));
      return;
    }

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
    if (!editingSource) {
      buildProperties(article, content, {
        syncTitle: value => {
          titleInput.textContent = value;
          currentTitle = value;
        },
      });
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

    const initialDoc = note.draft || note.detail.content || '';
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
      },
      onSelectionChange: selection => {
        ws.noteSelectionChanged(nodeId, selection);
        updateSelectionBar();
      },
      onFrontmatterStateChange: state => syncFrontmatterUi(state),
      onSaveRequest: () => ws.saveNote(nodeId),
    });
    adapter.mount(editorHost, {
      doc: initialDoc,
      selection: note.selection,
      readOnly: false,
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
          if (resolved?.type === 'note') ws.openNote(resolved.note.node_id, { title: resolved.note.title || resolved.note.path, mode: 'edit' });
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
