// CodeMirror 6 writing surface for the prototype.
// One EditorView is reused for every tab and for both writing and full-source
// modes. Tabs store independent EditorState values (cursor, selection, undo
// history); switching never destroys and recreates the view.
import {
  Compartment, Decoration, EditorSelection, EditorState, EditorView, HighlightStyle,
  StateField, WidgetType, defaultKeymap, drawSelection, dropCursor, highlightActiveLine,
  history, historyKeymap, highlightSelectionMatches, indentWithTab, keymap, markdown,
  markdownLanguage, markdownKeymap, syntaxHighlighting, tags, undo, redo,
} from '../vendor/codemirror6.mjs';
import { headingLineAfter, parseFrontmatter } from './frontmatter.js';

const highlightStyle = HighlightStyle.define([
  { tag: [tags.heading1, tags.heading2, tags.heading3, tags.heading4, tags.heading5, tags.heading6], color: 'var(--text-primary)', fontWeight: '680' },
  { tag: tags.strong, color: 'var(--text-primary)', fontWeight: '680' },
  { tag: tags.emphasis, fontStyle: 'italic' },
  { tag: tags.strikethrough, textDecoration: 'line-through', color: 'var(--text-tertiary)' },
  { tag: [tags.link, tags.url], color: 'var(--text-link)' },
  { tag: tags.monospace, color: 'var(--text-link)' },
  { tag: tags.quote, color: 'var(--text-secondary)' },
  { tag: [tags.list, tags.contentSeparator, tags.processingInstruction, tags.meta, tags.punctuation], color: 'var(--text-tertiary)' },
  { tag: tags.keyword, color: 'var(--text-link)' },
  { tag: tags.string, color: 'var(--text-secondary)' },
  { tag: [tags.number, tags.bool, tags.atom], color: 'var(--accent-text)' },
  { tag: tags.invalid, color: 'var(--error)' },
]);

const editorTheme = EditorView.theme({
  '&': { color: 'var(--text-primary)', backgroundColor: 'transparent', fontSize: 'var(--ms-editor-size, 15px)' },
  '.cm-scroller': {
    fontFamily: 'var(--font-text)', lineHeight: '1.82', overflow: 'visible',
    padding: '0', overscrollBehavior: 'contain',
  },
  '.cm-content': { padding: '0 0 96px', caretColor: 'var(--text-primary)', minHeight: '52vh' },
  '.cm-line': { padding: '0' },
  '&.cm-focused': { outline: 'none' },
  '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text-primary)', borderLeftWidth: '1.7px' },
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
    backgroundColor: 'color-mix(in srgb, var(--accent) 24%, transparent)',
  },
  '.cm-activeLine': { backgroundColor: 'transparent' },
  '.cm-selectionMatch': { backgroundColor: 'color-mix(in srgb, var(--accent) 13%, transparent)' },
  '.cm-matchingBracket': { backgroundColor: 'color-mix(in srgb, var(--accent) 16%, transparent)', outline: 'none' },
});

class HiddenRangeWidget extends WidgetType {
  eq() { return true; }
  toDOM() { const span = document.createElement('span'); span.className = 'cm-hidden-range'; return span; }
  ignoreEvent() { return true; }
}

class BulletWidget extends WidgetType {
  eq() { return true; }
  toDOM() { const span = document.createElement('span'); span.className = 'cm-lp-bullet'; span.textContent = '•'; return span; }
  ignoreEvent() { return true; }
}

let activeMode = 'edit';
let bypassGuard = false;

function protectedRanges(docText) {
  const fm = parseFrontmatter(docText);
  const ranges = [];
  if (fm.hasFrontmatter && fm.valid) ranges.push({ from: 0, to: fm.bodyStart, kind: 'frontmatter' });
  const h1 = headingLineAfter(docText, fm.bodyStart);
  if (h1) ranges.push({ from: h1.start, to: h1.fullEnd, kind: 'title' });
  return { ranges, fm, h1 };
}

function buildLivePreview(state) {
  const doc = state.doc;
  const text = doc.toString();
  const { ranges: hidden, fm } = protectedRanges(text);
  const decorations = [];
  const hideBlock = (from, to) => {
    if (to <= from) return;
    decorations.push(Decoration.replace({ widget: new HiddenRangeWidget(), block: true }).range(from, to));
  };
  if (fm.hasFrontmatter && fm.valid && fm.bodyStart > 0) hideBlock(0, fm.bodyStart);
  const h1 = headingLineAfter(text, fm.bodyStart);
  if (h1 && h1.fullEnd > h1.start) hideBlock(h1.start, h1.fullEnd);

  const visibleStart = Math.max(...hidden.map(r => r.to), 0);
  const main = state.selection.main;
  const activeFromLine = doc.lineAt(main.from).number;
  const activeToLine = doc.lineAt(main.to).number;
  const isActiveLine = line => line.number >= activeFromLine && line.number <= activeToLine;

  let inCode = false;
  const lines = [];
  for (let n = 1; n <= doc.lines; n += 1) {
    const line = doc.line(n);
    if (line.to <= visibleStart && visibleStart > 0) continue;
    if (hidden.some(r => line.from < r.to && line.to > r.from)) continue;
    if (line.from < visibleStart) continue;
    lines.push(line);
  }

  for (const line of lines) {
    const raw = line.text;
    if (/^\s*(```|~~~)/.test(raw)) {
      const fence = /^\s*(```|~~~)/.exec(raw)[0];
      inCode = !inCode;
      // The fence marker toggles block state; mark this line too.
      decorations.push(Decoration.line({ class: 'cm-lp-code-fence' }).range(line.from));
      continue;
    }
    if (inCode) {
      decorations.push(Decoration.line({ class: 'cm-lp-code' }).range(line.from));
      continue;
    }
    const active = isActiveLine(line);
    const heading = /^(#{1,6})\s+/.exec(raw);
    if (heading) {
      const level = heading[1].length;
      decorations.push(Decoration.line({ class: `cm-lp-h${level}` }).range(line.from));
      if (!active) {
        decorations.push(Decoration.replace({}).range(line.from, line.from + heading[0].length));
        inlineDecorations(decorations, doc, line, line.from + heading[0].length, line.to);
      }
      continue;
    }
    const quote = /^(\s*>\s?)+/.exec(raw);
    if (quote) {
      decorations.push(Decoration.line({ class: 'cm-lp-quote' }).range(line.from));
      if (!active) {
        decorations.push(Decoration.replace({}).range(line.from, line.from + quote[0].length));
        inlineDecorations(decorations, doc, line, line.from + quote[0].length, line.to);
      }
      continue;
    }
    const list = /^(\s*)([-*+]|\d+[.)])\s+(\[[ xX]\]\s+)?/.exec(raw);
    if (list) {
      const isTask = Boolean(list[3]);
      decorations.push(Decoration.line({ class: isTask ? 'cm-lp-task-line' : 'cm-lp-list-line' }).range(line.from));
      const markerStart = line.from + list[1].length;
      const markerEnd = line.from + list[0].length;
      if (!active && !isTask && !/\d/.test(list[2])) {
        decorations.push(Decoration.replace({ widget: new BulletWidget() }).range(markerStart, markerEnd));
      } else {
        decorations.push(Decoration.mark({ class: isTask ? 'cm-lp-task-marker' : 'cm-lp-list-marker' }).range(line.from, markerEnd));
      }
      if (!active) inlineDecorations(decorations, doc, line, line.from + list[0].length, line.to);
      continue;
    }
    if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(raw)) {
      decorations.push(Decoration.line({ class: 'cm-lp-hr' }).range(line.from));
      if (!active) decorations.push(Decoration.replace({}).range(line.from, line.to));
      continue;
    }
    if (!active) inlineDecorations(decorations, doc, line, line.from, line.to);
  }
  return Decoration.set(decorations, true);
}

function inlineDecorations(out, doc, line, from, to) {
  if (to <= from) return;
  const text = doc.sliceString(from, to);
  const pattern = /(`[^`\n]+`|\*\*[^*\n]+\*\*|~~[^~\n]+~~|\*[^*\n]+\*|_[^_\n]+_|\[\[[^\[\]\n]{1,240}\]\]|!\[[^\]\n]*\]\([^)\n]*\)|\[[^\]\n]+\]\([^)\n]+\))/g;
  let m;
  while ((m = pattern.exec(text)) !== null) {
    const raw = m[0];
    const abs = from + m.index;
    const end = abs + raw.length;
    if (raw.startsWith('![')) continue;
    if (raw.startsWith('`')) {
      out.push(Decoration.replace({}).range(abs, abs + 1), Decoration.replace({}).range(end - 1, end));
      if (end - 1 > abs + 1) out.push(Decoration.mark({ class: 'cm-lp-inline-code' }).range(abs + 1, end - 1));
      continue;
    }
    if (raw.startsWith('**')) {
      out.push(Decoration.replace({}).range(abs, abs + 2), Decoration.replace({}).range(end - 2, end));
      if (end - 2 > abs + 2) out.push(Decoration.mark({ class: 'cm-lp-strong' }).range(abs + 2, end - 2));
      continue;
    }
    if (raw.startsWith('~~')) {
      out.push(Decoration.replace({}).range(abs, abs + 2), Decoration.replace({}).range(end - 2, end));
      if (end - 2 > abs + 2) out.push(Decoration.mark({ class: 'cm-lp-strike' }).range(abs + 2, end - 2));
      continue;
    }
    if (raw.startsWith('[[')) {
      const inner = raw.slice(2, -2);
      const pipe = inner.indexOf('|');
      if (pipe >= 0) {
        const target = inner.slice(0, pipe).trim();
        const aliasStart = abs + 2 + pipe + 1;
        out.push(Decoration.replace({}).range(abs, aliasStart), Decoration.replace({}).range(end - 2, end));
        if (end - 2 > aliasStart) out.push(Decoration.mark({ class: 'cm-lp-wikilink', attributes: { 'data-wikilink': target, title: `打开 ${target} · ⌥ 单击编辑` } }).range(aliasStart, end - 2));
      } else {
        out.push(Decoration.replace({}).range(abs, abs + 2), Decoration.replace({}).range(end - 2, end));
        if (end - 2 > abs + 2) out.push(Decoration.mark({ class: 'cm-lp-wikilink', attributes: { 'data-wikilink': inner.trim(), title: `打开 ${inner.trim()} · ⌥ 单击编辑` } }).range(abs + 2, end - 2));
      }
      continue;
    }
    if (raw.startsWith('[')) {
      const close = raw.indexOf('](');
      if (close > 1) {
        const linkTextEnd = abs + close;
        out.push(Decoration.replace({}).range(abs, abs + 1), Decoration.replace({}).range(linkTextEnd, end));
        const href = raw.slice(close + 2, -1).trim();
        out.push(Decoration.mark({ class: 'cm-lp-link', attributes: { 'data-href': href, title: `打开链接 · ⌥ 单击编辑` } }).range(abs + 1, linkTextEnd));
      }
      continue;
    }
    // emphasis single delimiter
    const delim = raw[0];
    out.push(Decoration.replace({}).range(abs, abs + 1), Decoration.replace({}).range(end - 1, end));
    if (end - 1 > abs + 1) out.push(Decoration.mark({ class: 'cm-lp-em' }).range(abs + 1, end - 1));
  }
}

const livePreviewField = StateField.define({
  create(state) { return buildLivePreview(state); },
  update(value, tr) {
    if (tr.docChanged || tr.selection) return buildLivePreview(tr.state);
    return value;
  },
  provide: field => EditorView.decorations.from(field),
});

const selectionGuard = EditorState.transactionFilter.of(tr => {
  if (bypassGuard || activeMode !== 'edit') return tr;
  const text = tr.startState.doc.toString();
  const { ranges } = protectedRanges(text);
  if (!ranges.length) return tr;
  if (tr.docChanged) {
    let overlaps = false;
    tr.changes.iterChanges((fromA, toA) => {
      if (ranges.some(range => fromA < range.to && toA > range.from)) overlaps = true;
    });
    if (overlaps) return null;
  }
  const main = (tr.newSelection ?? tr.startState.selection).main;
  if (!main) return tr;
  let anchor = main.anchor;
  let head = main.head;
  let changed = false;
  const visibleStart = Math.max(...ranges.map(r => r.to), 0);
  if (main.from < visibleStart) {
    // Clamp cursor/selection at the first editable body position.
    const at = visibleStart;
    anchor = Math.max(anchor, at);
    head = Math.max(head, at);
    changed = anchor !== main.anchor || head !== main.head;
  }
  if (changed) {
    const selection = EditorSelection.range(anchor, head);
    return tr.docChanged ? retargetSelection(tr, selection) : { selection };
  }
  return tr;
});

function retargetSelection(tr, selection) {
  return tr.startState.update({
    changes: tr.changes,
    selection,
    effects: tr.effects,
    annotations: tr.annotations,
    scrollIntoView: tr.scrollIntoView,
  });
}

// Typing over a selection must always collapse to a caret after the inserted
// text, including the Cmd/Ctrl+A body-range case.
const typingCollapseFilter = EditorState.transactionFilter.of(tr => {
  if (!tr.docChanged || !tr.isUserEvent?.('input.type')) return tr;
  const main = (tr.newSelection ?? tr.startState.selection).main;
  if (!main || main.empty) return tr;
  return retargetSelection(tr, EditorSelection.cursor(Math.max(main.from, main.to)));
});

const modeCompartment = new Compartment();

function buildExtensions() {
  return [
    history(),
    drawSelection(),
    dropCursor(),
    highlightActiveLine(),
    highlightSelectionMatches(),
    EditorState.tabSize.of(2),
    EditorState.lineSeparator.of('\n'),
    EditorView.updateListener.of(update => {
      if (suppress) return;
      if (activeKey && (update.docChanged || update.selectionSet)) tabStates.set(activeKey, { state: update.state });
      if (update.docChanged) {
        callbacksRef.onDocChange?.(update.state.doc.toString(), update);
      }
      if (update.selectionSet) {
        const main = update.state.selection.main;
        callbacksRef.onSelectionChange?.(update.state.doc.toString(), { anchor: main.anchor, head: main.head, from: main.from, to: main.to });
      }
    }),
    typingCollapseFilter,
    markdown({ base: markdownLanguage }),
    syntaxHighlighting(highlightStyle),
    editorTheme,
    keymap.of([
      { key: 'Mod-s', run: () => { callbacksRef.onSaveRequest?.(); return true; } },
      { key: 'Mod-b', run: () => { format('bold'); return true; } },
      { key: 'Mod-i', run: () => { format('italic'); return true; } },
      { key: 'Mod-k', run: () => { format('wikilink'); return true; } },
      ...markdownKeymap,
      ...defaultKeymap,
      ...historyKeymap,
      indentWithTab,
    ]),
    EditorView.lineWrapping,
    EditorView.contentAttributes.of({
      'aria-label': 'Markdown 编辑器', spellcheck: 'false', autocapitalize: 'off', autocomplete: 'off',
    }),
    modeCompartment.of(modeExtension('edit')),
  ];
}

function modeExtension(mode) {
  return mode === 'source' ? [] : [livePreviewField, selectionGuard];
}

const callbacksRef = {};
let view = null;
let hostRef = null;
let activeKey = null;
const tabStates = new Map();
let suppress = false;

function makeState(doc, selection = null) {
  const length = doc.length;
  let anchor = selection ? Math.max(0, Math.min(length, selection.anchor ?? selection.from ?? 0)) : 0;
  let head = selection ? Math.max(0, Math.min(length, selection.head ?? selection.to ?? anchor)) : anchor;
  const { fm } = protectedRanges(doc);
  const h1 = headingLineAfter(doc, fm.bodyStart);
  const visibleStart = h1 ? h1.fullEnd : (fm.hasFrontmatter && fm.valid ? fm.bodyStart : 0);
  if (activeMode === 'edit' && visibleStart > 0) {
    anchor = Math.max(anchor, visibleStart);
    head = Math.max(head, visibleStart);
  }
  return EditorState.create({
    doc, selection: EditorSelection.range(anchor, head), extensions: buildExtensions(),
  });
}

function storeActiveState() {
  if (!view || !activeKey) return;
  tabStates.set(activeKey, { state: view.state });
}

export function createEditor(host, callbacks = {}) {
  hostRef = host;
  Object.assign(callbacksRef, callbacks);
  host.addEventListener('keydown', event => {
    const mod = event.metaKey || event.ctrlKey;
    if (mod && event.key.toLowerCase() === 'f') {
      event.preventDefault(); event.stopPropagation();
      callbacksRef.onFindRequest?.();
    }
  }, true);
  host.addEventListener('click', event => {
    const wikilink = event.target.closest?.('.cm-lp-wikilink');
    const link = event.target.closest?.('.cm-lp-link');
    if (!wikilink && !link) return;
    if (event.altKey) return; // Option-click reveals raw Markdown for editing.
    event.preventDefault(); event.stopPropagation();
    if (wikilink) callbacksRef.onWikilinkClick?.(wikilink.dataset.wikilink || '');
    if (link) callbacksRef.onLinkClick?.(link.dataset.href || '');
  }, true);
  return {
    get view() { return view; },
    get activeKey() { return activeKey; },
    openTab(key, { doc, mode = 'edit', selection = null }) {
      const text = String(doc ?? '');
      activeMode = mode === 'source' ? 'source' : 'edit';
      const existing = tabStates.get(key);
      if (!view) {
        view = new EditorView({ state: existing?.state ?? makeState(text, selection), parent: host });
      } else if (existing) {
        suppress = true;
        view.setState(existing.state);
        suppress = false;
        activeKey = key;
        if (view.state.doc.toString() !== text) this.setDocument(text, { selection, preserveHistory: false });
      } else {
        suppress = true;
        view.setState(makeState(text, selection));
        suppress = false;
      }
      activeKey = key;
      this.setMode(mode, { focus: false });
      return view;
    },
    hasTab(key) { return tabStates.has(key); },
    saveActive() { storeActiveState(); },
    closeTab(key) {
      if (activeKey === key) { storeActiveState(); activeKey = null; }
      tabStates.delete(key);
    },
    setMode(mode, { focus = false } = {}) {
      if (!view) return;
      const next = mode === 'source' ? 'source' : 'edit';
      activeMode = next;
      suppress = true;
      view.dispatch({ effects: modeCompartment.reconfigure(modeExtension(next)) });
      suppress = false;
      view.dom.dataset.editorMode = next;
      if (focus) view.focus();
    },
    setDocument(doc, { selection = null, preserveHistory = true } = {}) {
      if (!view) return;
      const next = String(doc ?? '');
      const current = view.state.doc.toString();
      if (next === current) return;
      suppress = true;
      bypassGuard = true;
      const changes = { from: 0, to: current.length, insert: next };
      const spec = { changes };
      if (selection) spec.selection = EditorSelection.range(
        Math.max(0, Math.min(next.length, selection.anchor)), Math.max(0, Math.min(next.length, selection.head)),
      );
      if (!preserveHistory) spec.annotations = [];
      view.dispatch(spec);
      suppress = false;
      bypassGuard = false;
      if (activeKey) tabStates.set(activeKey, { state: view.state });
    },
    getDocument() { return view ? view.state.doc.toString() : ''; },
    getSelection() {
      if (!view) return null;
      const main = view.state.selection.main;
      return { anchor: main.anchor, head: main.head, from: main.from, to: main.to };
    },
    setSelection(from, to = from, { scroll = true } = {}) {
      if (!view) return;
      const length = view.state.doc.length;
      const a = Math.max(0, Math.min(length, from));
      const b = Math.max(0, Math.min(length, to));
      suppress = true;
      view.dispatch({ selection: EditorSelection.range(a, b), effects: scroll ? EditorView.scrollIntoView(a, { y: 'center' }) : [] });
      suppress = false;
      if (scroll) this.reveal(a);
    },
    reveal(offset) {
      if (!view) return;
      try {
        const coords = view.coordsAtPos(Math.max(0, Math.min(view.state.doc.length, offset)));
        if (!coords) return;
        const scroller = view.dom.closest('.ms-content');
        if (scroller) {
          const rect = scroller.getBoundingClientRect();
          if (coords.top < rect.top + 70 || coords.bottom > rect.bottom - 70) {
            scroller.scrollTop += coords.top - rect.top - Math.min(180, rect.height * 0.3);
          }
        }
      } catch { /* position may be outside rendered viewport */ }
    },
    focusBody() {
      if (!view) return;
      const text = view.state.doc.toString();
      const { ranges } = protectedRanges(text);
      const at = Math.max(...ranges.map(r => r.to), 0);
      suppress = true;
      view.dispatch({ selection: EditorSelection.cursor(Math.min(at, view.state.doc.length)) });
      suppress = false;
      view.focus();
    },
    focus() { view?.focus(); },
    blur() { view?.contentDOM?.blur(); },
    getSelectionRect() {
      if (!view) return null;
      const main = view.state.selection.main;
      if (main.empty) return null;
      try {
        const a = view.coordsAtPos(main.from);
        const b = view.coordsAtPos(main.to);
        if (!a || !b) return null;
        return { left: Math.min(a.left, b.left), right: Math.max(a.right, b.right), top: Math.min(a.top, b.top), bottom: Math.max(a.bottom, b.bottom) };
      } catch { return null; }
    },
    format,
    undo() { if (view) { suppress = true; undo(view); suppress = false; if (activeKey) tabStates.set(activeKey, { state: view.state }); callbacksRef.onDocChange?.(view.state.doc.toString(), null); } },
    redo() { if (view) { suppress = true; redo(view); suppress = false; if (activeKey) tabStates.set(activeKey, { state: view.state }); callbacksRef.onDocChange?.(view.state.doc.toString(), null); } },
    dispose() {
      if (view) view.destroy();
      view = null; tabStates.clear(); activeKey = null;
    },
  };
}


function replaceSelection(text, selectFrom, selectTo) {
  if (!view) return false;
  const main = view.state.selection.main;
  const insert = String(text ?? '');
  const start = selectFrom == null ? main.from : main.from + selectFrom;
  const end = selectTo == null ? start : main.from + selectTo;
  suppress = true;
  view.dispatch({
    changes: { from: main.from, to: main.to, insert },
    selection: EditorSelection.range(start, end),
    userEvent: 'input',
    scrollIntoView: true,
  });
  suppress = false;
  view.focus();
  if (activeKey) tabStates.set(activeKey, { state: view.state });
  return true;
}

export function format(kind) {
  if (!view) return false;
  const main = view.state.selection.main;
  const selected = view.state.doc.sliceString(main.from, main.to);
  const wrap = (prefix, suffix = prefix, placeholder = '') => {
    if (selected) replaceSelection(`${prefix}${selected}${suffix}`, prefix.length, prefix.length + selected.length);
    else replaceSelection(`${prefix}${placeholder}${suffix}`, prefix.length, prefix.length + placeholder.length);
  };
  const prefixLine = marker => {
    const line = view.state.doc.lineAt(main.from);
    const lineText = view.state.doc.sliceString(line.from, line.to);
    if (lineText.startsWith(marker)) {
      suppress = true;
      view.dispatch({ changes: { from: line.from, to: line.from + marker.length, insert: '' }, selection: EditorSelection.cursor(Math.max(line.from, main.head - marker.length)) });
      suppress = false;
    } else {
      suppress = true;
      view.dispatch({ changes: { from: line.from, to: line.from, insert: marker }, selection: EditorSelection.cursor(main.head + marker.length) });
      suppress = false;
    }
    view.focus();
  };
  switch (kind) {
    case 'bold': wrap('**', '**', '加粗文本'); break;
    case 'italic': wrap('*', '*', '斜体文本'); break;
    case 'strike': wrap('~~', '~~', '删除文本'); break;
    case 'code': wrap('`', '`', 'code'); break;
    case 'heading': prefixLine('## '); break;
    case 'quote': prefixLine('> '); break;
    case 'bullet': prefixLine('- '); break;
    case 'ordered': prefixLine('1. '); break;
    case 'task': prefixLine('- [ ] '); break;
    case 'link': {
      if (selected) replaceSelection(`[${selected}](https://)`, selected.length + 3, selected.length + 11);
      else replaceSelection('[链接文字](https://)', 1, 5);
      break;
    }
    case 'wikilink': {
      if (selected) replaceSelection(`[[${selected}]]`, 2, selected.length + 2);
      else replaceSelection('[[笔记名]]', 2, 5);
      break;
    }
    case 'codeblock': {
      const body = selected || '代码';
      replaceSelection(`\n\`\`\`\n${body}\n\`\`\`\n`, 5, 5 + body.length);
      break;
    }
    default: return false;
  }
  if (activeKey) tabStates.set(activeKey, { state: view.state });
  return true;
}
