// Owned Editor Adapter around CodeMirror 6. Workspace and note views talk only
// to this interface; EditorView, EditorState, decorations and transactions stay
// inside this module. Body mode hides the managed frontmatter and the leading
// H1 (both are represented by the Properties panel and inline title) and
// renders non-active lines as view-only Live Preview decorations.
import {
  EditorState, EditorSelection, Compartment, EditorView, keymap, drawSelection,
  dropCursor, highlightActiveLine, history, historyKeymap, defaultKeymap, indentWithTab,
  markdown, markdownLanguage, markdownKeymap, syntaxHighlighting, HighlightStyle, bracketMatching,
  tags, highlightSelectionMatches, search, searchKeymap, StateEffect, StateField, Decoration, WidgetType,
} from '../vendor/codemirror6.mjs';
import {
  FRONTMATTER_VIEW_BODY, FRONTMATTER_VIEW_SOURCE, headingLineAfter, isHiddenManagedField, parseFrontmatter, sameManagedMetadata, summarizeFrontmatter,
} from './frontmatter.mjs';

const highlightStyle = HighlightStyle.define([
  { tag: [tags.heading1, tags.heading2, tags.heading3, tags.heading4, tags.heading5, tags.heading6], color: 'var(--text-primary)', fontWeight: '680' },
  { tag: tags.strong, color: 'var(--text-primary)', fontWeight: '680' },
  { tag: tags.emphasis, fontStyle: 'italic' },
  { tag: tags.strikethrough, textDecoration: 'line-through', color: 'var(--text-tertiary)' },
  { tag: [tags.link, tags.url], color: 'var(--text-link)' },
  { tag: tags.monospace, color: 'var(--text-link)' },
  { tag: tags.quote, color: 'var(--text-secondary)' },
  { tag: [tags.list, tags.contentSeparator, tags.processingInstruction, tags.meta, tags.punctuation], color: 'var(--text-tertiary)' },
  { tag: tags.comment, color: 'var(--text-caption)' },
  { tag: tags.keyword, color: 'var(--text-link)' },
  { tag: tags.string, color: 'var(--text-secondary)' },
  { tag: [tags.number, tags.bool, tags.atom], color: 'var(--accent-text)' },
  { tag: tags.invalid, color: 'var(--error)' },
]);

const editorTheme = EditorView.theme({
  '&': {
    color: 'var(--text-primary)', backgroundColor: 'transparent',
    fontSize: 'var(--ms-editor-font-size, 15px)',
  },
  '.cm-scroller': {
    fontFamily: 'var(--font-text)', lineHeight: '1.78', overflow: 'visible',
    padding: '0', overscrollBehavior: 'contain',
  },
  '.cm-content': { padding: '4px 0 96px', caretColor: 'var(--text-primary)', minHeight: '42vh' },
  '.cm-line': { padding: '0' },
  '&.cm-focused': { outline: 'none' },
  '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text-primary)', borderLeftWidth: '1.7px' },
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
    backgroundColor: 'color-mix(in srgb, var(--accent) 24%, transparent)',
  },
  '.cm-activeLine': { backgroundColor: 'transparent' },
  '.cm-selectionMatch': { backgroundColor: 'color-mix(in srgb, var(--accent) 13%, transparent)' },
  '.cm-matchingBracket': { backgroundColor: 'color-mix(in srgb, var(--accent) 16%, transparent)', outline: 'none' },
  '.cm-panels': {
    backgroundColor: 'var(--bg-module)', color: 'var(--text-primary)',
    borderColor: 'var(--border-l2)',
  },
  '.cm-panel.cm-search': { padding: '8px 10px', fontFamily: 'var(--font-text)', fontSize: '12px' },
  '.cm-panel.cm-search input, .cm-panel.cm-search button': {
    backgroundColor: 'var(--bg-base)', color: 'var(--text-primary)',
    border: '1px solid var(--border-l3)', borderRadius: '6px',
  },
});

function clampOffset(doc, value) {
  const length = doc.length;
  const number = Number(value);
  if (!Number.isFinite(number)) return length;
  return Math.max(0, Math.min(length, Math.floor(number)));
}

function summaryKey(summary) {
  return JSON.stringify([
    summary.valid, summary.text, summary.managedCount, summary.customCount,
    summary.hiddenCustomCount ?? 0, summary.chips ?? [],
  ]);
}

class HiddenRangeWidget extends WidgetType {
  eq() { return true; }
  toDOM() {
    const span = document.createElement('span');
    span.className = 'cm-hidden-range';
    return span;
  }
  ignoreEvent() { return true; }
}

class BulletWidget extends WidgetType {
  eq() { return true; }
  toDOM() {
    const span = document.createElement('span');
    span.className = 'cm-lp-bullet';
    span.textContent = '•';
    return span;
  }
  ignoreEvent() { return true; }
}

class FrontmatterWarningWidget extends WidgetType {
  constructor({ error, errorMessage }) {
    super();
    this.error = error;
    this.errorMessage = errorMessage;
  }
  eq(other) {
    return other instanceof FrontmatterWarningWidget && other.error === this.error && other.errorMessage === this.errorMessage;
  }
  toDOM(view) {
    const document = view.dom.ownerDocument;
    const root = document.createElement('div');
    root.className = 'ms-frontmatter-widget ms-frontmatter-invalid';
    root.dataset.frontmatterWarning = 'true';
    root.setAttribute('role', 'alert');
    const head = document.createElement('div');
    head.className = 'ms-frontmatter-head';
    const title = document.createElement('span');
    title.className = 'ms-frontmatter-title';
    title.textContent = 'Frontmatter 无法解析';
    const note = document.createElement('span');
    note.className = 'ms-frontmatter-counts';
    note.textContent = '已保留完整源码，未修改原始内容';
    head.append(title, note);
    const message = document.createElement('p');
    message.className = 'ms-frontmatter-warning-text';
    message.textContent = this.errorMessage || 'Frontmatter 格式无效。';
    const hint = document.createElement('p');
    hint.className = 'ms-frontmatter-warning-hint';
    hint.textContent = '当前显示完整 Markdown 源码；修复 Frontmatter 后方可切换回正文编辑。';
    root.append(head, message, hint);
    return root;
  }
}

export function createMarkdownEditorAdapter({
  onDocChange, onSelectionChange, onFrontmatterStateChange, onSaveRequest,
} = {}) {
  /** @type {EditorView|null} */
  let view = null;
  let initialDocument = '';
  let readOnly = true;
  let theme = 'light';
  let frontmatterView = FRONTMATTER_VIEW_BODY;
  let lastFrontmatterSignature = '';
  let bypassGuard = false;
  const readOnlyCompartment = new Compartment();
  const themeCompartment = new Compartment();
  const refreshFrontmatterEffect = StateEffect.define();

  function protectedRanges(text) {
    const fm = parseFrontmatter(text);
    const ranges = [];
    if (fm.hasFrontmatter && fm.valid) ranges.push({ from: 0, to: fm.bodyStart, kind: 'frontmatter' });
    const h1 = headingLineAfter(text, fm.bodyStart);
    if (h1 && h1.fullEnd > h1.start) ranges.push({ from: h1.start, to: h1.fullEnd, kind: 'title' });
    return { ranges, fm, h1 };
  }

  function lineEndWithBreak(text, from) {
    const end = Math.max(0, Math.min(text.length, Number(from) || 0));
    const newline = text.indexOf('\n', end);
    return newline < 0 ? text.length : newline + 1;
  }

  // System metadata and its delimiters are immutable through every editor
  // mode. Source mode may edit custom YAML and Markdown body only; the same
  // ranges are hidden from source decoration and protected programmatically.
  function protectedSystemRanges(text) {
    const fm = parseFrontmatter(text);
    if (!fm.hasFrontmatter) return { ranges: [], fm };
    const ranges = [];
    if (fm.openLineEnd > 0) ranges.push({ from: 0, to: Math.min(text.length, fm.openLineEnd), kind: 'delimiter' });
    if (fm.located?.kind === 'present') {
      ranges.push({ from: fm.located.closeLineStart, to: Math.min(text.length, fm.bodyStart), kind: 'delimiter' });
    }
    for (const field of fm.fields ?? []) {
      if (!field.managed) continue;
      const from = Math.max(0, Math.min(text.length, field.lineStart));
      const to = Math.min(text.length, lineEndWithBreak(text, Math.max(field.lineStart, field.fieldEnd)));
      if (to > from) ranges.push({ from, to, kind: 'managed' });
    }
    return { ranges, fm };
  }

  function buildDecorations(state) {
    const doc = state.doc;
    const text = doc.toString();
    const { ranges: hidden, fm, h1 } = protectedRanges(text);
    if (frontmatterView !== FRONTMATTER_VIEW_BODY) {
      if (!fm.hasFrontmatter || fm.bodyStart <= 0) return Decoration.none;
      const decorations = [];
      const hiddenRanges = (fm.fields ?? [])
        .filter(field => isHiddenManagedField(field))
        .map(field => ({
          from: field.lineStart,
          to: Math.min(text.length, lineEndWithBreak(text, Math.max(field.lineStart, field.fieldEnd))),
        }));
      for (let number = 1; number <= doc.lines; number += 1) {
        const line = doc.line(number);
        if (line.from >= fm.bodyStart) break;
        if (hiddenRanges.some(range => line.from < range.to && line.to > range.from)) {
          decorations.push(Decoration.line({ class: 'cm-src-hidden-managed' }).range(line.from));
          continue;
        }
        const trimmed = line.text.trim();
        const delimiter = trimmed === '---' || trimmed === '...';
        decorations.push(Decoration.line({
          class: delimiter ? 'cm-src-frontmatter cm-src-frontmatter-delimiter' : 'cm-src-frontmatter',
        }).range(line.from));
      }
      return Decoration.set(decorations, true);
    }
    if (fm.hasFrontmatter && !fm.valid) return Decoration.none;
    const decorations = [];
    if (fm.hasFrontmatter && fm.bodyStart > 0) {
      decorations.push(Decoration.replace({ widget: new HiddenRangeWidget(), block: true }).range(0, fm.bodyStart));
    }
    if (h1 && h1.fullEnd > h1.start) {
      const rawTitle = text.slice(h1.start, h1.end);
      const hideTo = rawTitle.endsWith('\r') ? h1.end - 1 : h1.end;
      if (hideTo > h1.start) {
        decorations.push(Decoration.replace({ widget: new HiddenRangeWidget(), block: true }).range(h1.start, hideTo));
      }
    }
    const visibleStart = Math.max(...hidden.map(range => range.to), 0);
    const main = state.selection.main;
    const activeFromLine = doc.lineAt(main.from).number;
    const activeToLine = doc.lineAt(main.to).number;
    const isActiveLine = line => line.number >= activeFromLine && line.number <= activeToLine;
    const lines = [];
    for (let number = 1; number <= doc.lines; number += 1) {
      const line = doc.line(number);
      if (line.to <= visibleStart && visibleStart > 0) continue;
      if (hidden.some(range => line.from < range.to && line.to > range.from)) continue;
      if (line.from < visibleStart) continue;
      lines.push(line);
    }
    let inCode = false;
    for (const line of lines) {
      const raw = line.text;
      if (/^\s*(```|~~~)/.test(raw)) {
        inCode = !inCode;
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
    let match;
    while ((match = pattern.exec(text)) !== null) {
      const raw = match[0];
      const abs = from + match.index;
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
      const delim = raw[0];
      out.push(Decoration.replace({}).range(abs, abs + 1), Decoration.replace({}).range(end - 1, end));
      if (end - 1 > abs + 1) out.push(Decoration.mark({ class: 'cm-lp-em' }).range(abs + 1, end - 1));
    }
  }

  const livePreviewField = StateField.define({
    create(state) { return buildDecorations(state); },
    update(value, tr) {
      const refresh = tr.effects.some(effect => effect.is(refreshFrontmatterEffect));
      if (tr.docChanged || tr.selection || refresh) return buildDecorations(tr.state);
      return value;
    },
    provide: field => EditorView.decorations.from(field),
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

  const selectionGuard = EditorState.transactionFilter.of(tr => {
    if (bypassGuard || frontmatterView !== FRONTMATTER_VIEW_BODY) return tr;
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
    const visibleStart = Math.max(...ranges.map(range => range.to), 0);
    if (main.from >= visibleStart) return tr;
    const anchor = Math.max(main.anchor, visibleStart);
    const head = Math.max(main.head, visibleStart);
    const selection = EditorSelection.range(anchor, head);
    return tr.docChanged ? retargetSelection(tr, selection) : { selection };
  });

  const metadataGuard = EditorState.transactionFilter.of(tr => {
    if (bypassGuard || !tr.docChanged) return tr;
    const text = tr.startState.doc.toString();
    const { ranges } = protectedSystemRanges(text);
    if (!ranges.length) return tr;
    let blocked = false;
    tr.changes.iterChanges((fromA, toA) => {
      for (const range of ranges) {
        if (fromA === toA) {
          if (fromA >= range.from && fromA < range.to) blocked = true;
        } else if (fromA < range.to && toA > range.from) blocked = true;
      }
    });
    return blocked ? null : tr;
  });

  // Typing over a selection must collapse to a caret after the inserted text,
  // including replacing a body selection that ends at a protected boundary.
  const typingCollapseFilter = EditorState.transactionFilter.of(tr => {
    if (!tr.docChanged || !tr.isUserEvent?.('input.type')) return tr;
    const main = (tr.newSelection ?? tr.startState.selection).main;
    if (!main || main.empty) return tr;
    return retargetSelection(tr, EditorSelection.cursor(Math.max(main.from, main.to)));
  });

  const frontmatterField = StateField.define({
    create(state) { return buildFrontmatterMeta(state.doc.toString()); },
    update(value, tr) {
      if (tr.docChanged || tr.effects.some(effect => effect.is(refreshFrontmatterEffect))) {
        return buildFrontmatterMeta(tr.state.doc.toString());
      }
      return value;
    },
    provide: field => EditorView.decorations.from(field, value => value.deco),
  });

  function buildFrontmatterMeta(doc) {
    const info = parseFrontmatter(doc);
    const summary = summarizeFrontmatter(info);
    let deco = Decoration.none;
    if (info.hasFrontmatter && !info.valid) {
      const widget = new FrontmatterWarningWidget({ error: info.error, errorMessage: info.errorMessage });
      deco = Decoration.set([Decoration.widget({ widget, block: true, side: -1 }).range(0)]);
    }
    return { deco, info, summary };
  }

  function frontmatterSnapshot(state) {
    const value = state.field(frontmatterField, false);
    if (!value) return null;
    const { info, summary } = value;
    const viewMode = !info.hasFrontmatter || info.valid ? frontmatterView : FRONTMATTER_VIEW_SOURCE;
    return {
      hasFrontmatter: info.hasFrontmatter,
      valid: info.valid,
      error: info.error,
      errorMessage: info.errorMessage,
      viewMode,
      requestedView: frontmatterView,
      canFold: !info.hasFrontmatter || info.valid,
      bodyStart: info.bodyStart,
      end: info.end,
      fields: info.fields,
      yamlFields: info.yamlFields,
      summary: {
        valid: summary.valid,
        text: summary.text,
        managedCount: summary.managedCount,
        customCount: summary.customCount,
        hiddenCustomCount: summary.hiddenCustomCount ?? 0,
        chips: summary.chips,
      },
      signature: JSON.stringify([
        info.hasFrontmatter, info.valid, info.error, frontmatterView,
        info.bodyStart, info.end, summaryKey(summary),
      ]),
    };
  }

  function notifyFrontmatter(force = false) {
    if (!view) return null;
    const snapshot = frontmatterSnapshot(view.state);
    if (!snapshot) return null;
    if (force || snapshot.signature !== lastFrontmatterSignature) {
      lastFrontmatterSignature = snapshot.signature;
      onFrontmatterStateChange?.(snapshot);
    }
    return snapshot;
  }

  function clampSelectionForFold(selection = null) {
    if (!view || frontmatterView !== FRONTMATTER_VIEW_BODY) return null;
    const { info } = view.state.field(frontmatterField, false) ?? {};
    if (!info?.hasFrontmatter || !info.valid) return null;
    const ranges = protectedRanges(view.state.doc.toString()).ranges;
    const start = Math.max(...ranges.map(range => range.to), 0);
    if (!start) return null;
    const main = selection ?? view.state.selection.main;
    if (main.head >= start && main.anchor >= start) return null;
    return EditorSelection.range(Math.max(main.anchor, start), Math.max(main.head, start));
  }

  const updateListener = EditorView.updateListener.of(update => {
    if (update.docChanged) onDocChange?.(update.state.doc.toString());
    if (update.selectionSet) {
      const range = update.state.selection.main;
      onSelectionChange?.({ anchor: range.anchor, head: range.head, from: range.from, to: range.to });
    }
    const frontmatterEffect = update.transactions.some(transaction => transaction.effects.some(effect => effect.is(refreshFrontmatterEffect)));
    if (update.docChanged || frontmatterEffect) {
      const value = update.state.field(frontmatterField, false);
      if (value?.info?.hasFrontmatter && !value.info.valid) frontmatterView = FRONTMATTER_VIEW_SOURCE;
      notifyFrontmatter();
    }
  });

  function extensions() {
    return [
      history(),
      drawSelection(),
      dropCursor(),
      bracketMatching(),
      highlightActiveLine(),
      highlightSelectionMatches(),
      search(),
      keymap.of(searchKeymap),
      EditorState.tabSize.of(2),
      EditorState.lineSeparator.of('\n'),
      markdown({ base: markdownLanguage }),
      syntaxHighlighting(highlightStyle),
      editorTheme,
      keymap.of([
        { key: 'Mod-s', run: () => { onSaveRequest?.(); return true; } },
        { key: 'Mod-b', run: view => { formatSelection('bold'); return true; } },
        { key: 'Mod-i', run: view => { formatSelection('italic'); return true; } },
        { key: 'Mod-k', run: view => { formatSelection('wikilink'); return true; } },
        ...markdownKeymap,
        ...defaultKeymap,
        ...historyKeymap,
        indentWithTab,
      ]),
      EditorView.lineWrapping,
      EditorView.contentAttributes.of({
        'aria-label': 'Markdown 编辑器',
        spellcheck: 'false',
        autocapitalize: 'off',
        autocomplete: 'off',
      }),
      readOnlyCompartment.of([EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]),
      themeCompartment.of(EditorView.contentAttributes.of({ 'data-editor-theme': theme })),
      livePreviewField,
      frontmatterField,
      metadataGuard,
      selectionGuard,
      typingCollapseFilter,
      updateListener,
    ];
  }

  function replaceSelectionWith(text, selectFrom = 0, selectTo = selectFrom) {
    if (!view || readOnly) return false;
    const main = view.state.selection.main;
    const insert = String(text ?? '');
    view.dispatch({
      changes: { from: main.from, to: main.to, insert },
      selection: EditorSelection.range(main.from + selectFrom, main.from + selectTo),
      userEvent: 'input',
      scrollIntoView: true,
    });
    view.focus();
    return true;
  }

  function formatSelection(kind) {
    if (!view || readOnly) return false;
    const main = view.state.selection.main;
    const selected = view.state.doc.sliceString(main.from, main.to);
    const wrap = (prefix, suffix = prefix, placeholder = '') => {
      if (selected) replaceSelectionWith(`${prefix}${selected}${suffix}`, prefix.length, prefix.length + selected.length);
      else {
        const text = `${prefix}${placeholder}${suffix}`;
        replaceSelectionWith(text, prefix.length, prefix.length + placeholder.length);
      }
    };
    const prefixLine = marker => {
      const range = view.state.selection.main;
      const line = view.state.doc.lineAt(range.from);
      const lineText = view.state.doc.sliceString(line.from, line.to);
      const already = lineText.startsWith(marker);
      const change = already ? { from: line.from, to: line.from + marker.length, insert: '' } : { from: line.from, to: line.from, insert: marker };
      const delta = already ? -marker.length : marker.length;
      view.dispatch({ changes: change, selection: EditorSelection.cursor(Math.max(line.from, range.head + delta)), userEvent: 'input' });
      view.focus();
      return true;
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
        if (selected) replaceSelectionWith(`[${selected}](https://)`, selected.length + 3, selected.length + 11);
        else replaceSelectionWith('[链接文字](https://)', 1, 5);
        break;
      }
      case 'wikilink': {
        if (selected) replaceSelectionWith(`[[${selected}]]`, 2, selected.length + 2);
        else replaceSelectionWith('[[笔记名]]', 2, 5);
        break;
      }
      case 'codeblock': {
        const body = selected || '代码';
        replaceSelectionWith(`\n\`\`\`\n${body}\n\`\`\`\n`, 5, 5 + body.length);
        break;
      }
      default: return false;
    }
    return true;
  }

  function dispatchDocument(next, { selection = null, preserveHistory = false, validateManaged = false } = {}) {
    if (!view) return;
    const current = view.state.doc.toString();
    if (next === current) return;
    if (validateManaged) {
      const beforeFm = parseFrontmatter(current);
      const afterFm = parseFrontmatter(next);
      const beforeTitle = headingLineAfter(current, beforeFm.bodyStart)?.text ?? null;
      const afterTitle = headingLineAfter(next, afterFm.bodyStart)?.text ?? null;
      const titleChanged = beforeTitle !== afterTitle;
      if (!sameManagedMetadata(current, next, { ignoreValueKeys: titleChanged ? ['mkp_title'] : [] })) {
        throw new Error('系统元数据受到保护，不能通过普通编辑修改');
      }
    }
    let prefix = 0;
    let suffix = 0;
    const maxCommon = Math.min(current.length, next.length);
    while (prefix < maxCommon && current.charCodeAt(prefix) === next.charCodeAt(prefix)) prefix += 1;
    while (suffix < maxCommon - prefix
      && current.charCodeAt(current.length - 1 - suffix) === next.charCodeAt(next.length - 1 - suffix)) suffix += 1;
    const from = prefix;
    const to = current.length - suffix;
    const insert = next.slice(prefix, next.length - suffix);
    const lengthDelta = insert.length - (to - from);
    let mapped = selection;
    if (!mapped) {
      const main = view.state.selection.main;
      const mapPoint = point => {
        if (point <= from) return point;
        if (point >= to) return Math.min(next.length, point + lengthDelta);
        return Math.min(next.length, from + insert.length);
      };
      mapped = { anchor: mapPoint(main.anchor), head: mapPoint(main.head) };
    }
    const spec = {
      changes: { from, to, insert },
      selection: EditorSelection.range(
        Math.max(0, Math.min(next.length, mapped.anchor)),
        Math.max(0, Math.min(next.length, mapped.head)),
      ),
      userEvent: 'input',
    };
    if (!preserveHistory) spec.annotations = [];
    bypassGuard = true;
    try { view.dispatch(spec); } finally { bypassGuard = false; }
  }

  return {
    mount(host, {
      doc = '', selection = null, readOnly: ro = false, theme: nextTheme = 'light',
      frontmatterView: initialView = FRONTMATTER_VIEW_BODY,
    } = {}) {
      this.unmount();
      readOnly = ro;
      theme = nextTheme;
      initialDocument = String(doc ?? '');
      const initialInfo = parseFrontmatter(initialDocument);
      frontmatterView = initialView === FRONTMATTER_VIEW_SOURCE ? FRONTMATTER_VIEW_SOURCE : FRONTMATTER_VIEW_BODY;
      if (initialInfo.hasFrontmatter && !initialInfo.valid) frontmatterView = FRONTMATTER_VIEW_SOURCE;
      lastFrontmatterSignature = '';
      let anchor = selection ? clampOffset(initialDocument, selection.anchor) : 0;
      let head = selection ? clampOffset(initialDocument, selection.head) : 0;
      if (frontmatterView === FRONTMATTER_VIEW_BODY) {
        const ranges = protectedRanges(initialDocument).ranges;
        const start = Math.max(...ranges.map(range => range.to), 0);
        if (anchor < start) anchor = start;
        if (head < start) head = start;
      }
      const state = EditorState.create({
        doc: initialDocument,
        selection: EditorSelection.range(anchor, head),
        extensions: extensions(),
      });
      view = new EditorView({ state, parent: host });
      if (readOnly) view.contentDOM.setAttribute('aria-readonly', 'true');
      notifyFrontmatter(true);
      return view;
    },
    unmount() {
      if (!view) return null;
      const documentText = view.state.doc.toString();
      const range = view.state.selection.main;
      const selection = { anchor: range.anchor, head: range.head };
      view.destroy();
      view = null;
      return { doc: documentText, selection };
    },
    destroy() { this.unmount(); },
    get mounted() { return Boolean(view); },
    setDocument(doc, { selection = null, preserveHistory = true } = {}) {
      if (!view) return;
      const text = String(doc ?? '');
      initialDocument = text;
      const info = parseFrontmatter(text);
      if (info.hasFrontmatter && !info.valid) frontmatterView = FRONTMATTER_VIEW_SOURCE;
      let target = selection;
      if (!target && frontmatterView === FRONTMATTER_VIEW_BODY) {
        const ranges = protectedRanges(text).ranges;
        const start = Math.max(...ranges.map(range => range.to), 0);
        const main = view.state.selection.main;
        target = { anchor: Math.max(Math.min(main.anchor, text.length), start), head: Math.max(Math.min(main.head, text.length), start) };
      }
      dispatchDocument(text, { selection: target, preserveHistory });
      notifyFrontmatter(true);
    },
    /** Apply a programmatic edit (title/properties) without tripping the fold guard. */
    applyDocument(next, options = {}) {
      dispatchDocument(String(next ?? ''), {
        selection: options.selection ?? null,
        preserveHistory: options.preserveHistory === true,
        validateManaged: true,
      });
    },
    getDocument() { return view ? view.state.doc.toString() : ''; },
    focus() {
      if (!view) return;
      this.ensureVisibleSelection();
      view.focus();
    },
    ensureVisibleSelection() {
      if (!view || frontmatterView !== FRONTMATTER_VIEW_BODY) return;
      const text = view.state.doc.toString();
      const ranges = protectedRanges(text).ranges;
      const visibleStart = Math.max(...ranges.map(range => range.to), 0);
      const main = view.state.selection.main;
      if (main.from < visibleStart || main.to < visibleStart) {
        view.dispatch({ selection: EditorSelection.cursor(Math.min(visibleStart, view.state.doc.length)) });
      }
    },
    focusBody() {
      if (!view) return;
      const ranges = protectedRanges(view.state.doc.toString()).ranges;
      const start = Math.max(...ranges.map(range => range.to), 0);
      view.dispatch({ selection: EditorSelection.cursor(Math.min(start, view.state.doc.length)) });
      view.focus();
    },
    focusEnd() {
      if (!view) return;
      view.dispatch({ selection: EditorSelection.cursor(view.state.doc.length), scrollIntoView: true });
      view.focus();
    },
    setSelection(selection) {
      if (!view || !selection) return;
      const length = view.state.doc.length;
      let anchor = clampOffset(view.state.doc.toString(), selection.anchor);
      let head = clampOffset(view.state.doc.toString(), selection.head);
      if (frontmatterView === FRONTMATTER_VIEW_BODY) {
        const ranges = protectedRanges(view.state.doc.toString()).ranges;
        const start = Math.max(...ranges.map(range => range.to), 0);
        anchor = Math.max(anchor, start);
        head = Math.max(head, start);
      }
      view.dispatch({ selection: EditorSelection.range(anchor, head) });
    },
    getSelection() {
      if (!view) return null;
      const range = view.state.selection.main;
      return { anchor: range.anchor, head: range.head, from: range.from, to: range.to };
    },
    getCursorCoords() {
      if (!view) return null;
      try {
        const pos = view.state.selection.main.head;
        const c = view.coordsAtPos(pos);
        return c ? { left: c.left, right: c.right, top: c.top, bottom: c.bottom } : null;
      } catch { return null; }
    },
    openSearch() {
      if (!view) return false;
      try { const entry = searchKeymap.find(k => k.key === 'Mod-f'); if (entry?.run) { view.focus(); return Boolean(entry.run(view)); } return false; } catch { return false; }
    },
    getSelectionRect() {
      if (!view) return null;
      const main = view.state.selection.main;
      if (main.empty) return null;
      try {
        const from = view.coordsAtPos(main.from);
        const to = view.coordsAtPos(main.to);
        if (!from || !to) return null;
        return { left: Math.min(from.left, to.left), right: Math.max(from.right, to.right), top: Math.min(from.top, to.top), bottom: Math.max(from.bottom, to.bottom) };
      } catch { return null; }
    },
    insertText(text) {
      if (!view || readOnly) return false;
      const insert = String(text ?? '');
      const range = view.state.selection.main;
      view.dispatch(view.state.replaceSelection(insert), { scrollIntoView: true, userEvent: 'input' });
      view.dispatch({ selection: EditorSelection.cursor(range.from + insert.length) });
      view.focus();
      return true;
    },
    replaceRange(from, to, text) {
      if (!view || readOnly) return false;
      const length = view.state.doc.length;
      const start = clampOffset(view.state.doc.toString(), from);
      const end = clampOffset(view.state.doc.toString(), to);
      if (start > end) return false;
      const insert = String(text ?? '');
      view.dispatch({
        changes: { from: start, to: end, insert },
        selection: EditorSelection.cursor(start + insert.length),
        scrollIntoView: true,
        userEvent: 'input',
      });
      view.focus();
      return true;
    },
    wrapSelection(prefix, suffix = prefix) {
      if (!view || readOnly) return false;
      const range = view.state.selection.main;
      const selected = view.state.sliceDoc(range.from, range.to);
      const insert = `${prefix}${selected}${suffix}`;
      view.dispatch({
        changes: { from: range.from, to: range.to, insert },
        selection: EditorSelection.range(range.from + prefix.length, range.from + prefix.length + selected.length),
        scrollIntoView: true,
        userEvent: 'input',
      });
      view.focus();
      return true;
    },
    prefixLine(prefix) {
      if (!view || readOnly) return false;
      const range = view.state.selection.main;
      const line = view.state.doc.lineAt(range.from);
      const existing = view.state.doc.sliceString(line.from, line.to);
      const already = existing.startsWith(prefix);
      const change = already ? { from: line.from, to: line.from + prefix.length, insert: '' } : { from: line.from, to: line.from, insert: prefix };
      const delta = already ? -prefix.length : prefix.length;
      view.dispatch({ changes: change, selection: EditorSelection.cursor(Math.max(line.from, range.head + delta)), userEvent: 'input' });
      view.focus();
      return true;
    },
    format(kind) { return formatSelection(kind); },
    setReadOnly(flag) {
      readOnly = Boolean(flag);
      if (!view) return;
      view.dispatch({ effects: readOnlyCompartment.reconfigure([EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]) });
      if (readOnly) view.contentDOM.setAttribute('aria-readonly', 'true');
      else view.contentDOM.removeAttribute('aria-readonly');
    },
    setTheme(nextTheme) {
      theme = nextTheme === 'dark' ? 'dark' : 'light';
      if (!view) return;
      view.dispatch({ effects: themeCompartment.reconfigure(EditorView.contentAttributes.of({ 'data-editor-theme': theme })) });
    },
    getDirtyState() {
      return { dirty: Boolean(view) && view.state.doc.toString() !== initialDocument };
    },
    setFrontmatterView(mode) {
      const next = mode === FRONTMATTER_VIEW_SOURCE ? FRONTMATTER_VIEW_SOURCE : FRONTMATTER_VIEW_BODY;
      if (!view) { frontmatterView = next; return null; }
      const value = view.state.field(frontmatterField, false);
      if (next === FRONTMATTER_VIEW_BODY && value?.info?.hasFrontmatter && !value.info.valid) {
        frontmatterView = FRONTMATTER_VIEW_SOURCE;
        return frontmatterSnapshot(view.state);
      }
      frontmatterView = next;
      const selection = next === FRONTMATTER_VIEW_BODY ? clampSelectionForFold() : null;
      const spec = { effects: refreshFrontmatterEffect.of(null) };
      if (selection) spec.selection = selection;
      view.dispatch(spec);
      return notifyFrontmatter(true);
    },
    getFrontmatterState() { return view ? frontmatterSnapshot(view.state) : null; },
    revealOffset(offset) {
      if (!view) return;
      const position = clampOffset(view.state.doc.toString(), offset);
      view.dispatch({ effects: EditorView.scrollIntoView(position, { y: 'center' }) });
    },
    selectOffset(offset, end = offset) {
      if (!view) return;
      const length = view.state.doc.length;
      const from = Math.max(0, Math.min(length, offset));
      const to = Math.max(from, Math.min(length, end));
      view.dispatch({ selection: EditorSelection.range(from, to), effects: EditorView.scrollIntoView(from, { y: 'center' }) });
      view.focus();
    },
  };
}
