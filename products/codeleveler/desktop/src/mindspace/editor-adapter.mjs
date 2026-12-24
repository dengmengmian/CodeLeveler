// Owned Editor Adapter around CodeMirror 6. Workspace code talks only to this
// interface (mount/unmount/document/selection/editing/read-only/theme/dirty and
// view-only frontmatter folding); EditorView, EditorState, decorations and
// transactions stay inside this module.
import {
  EditorState, EditorSelection, Compartment, EditorView, keymap, drawSelection,
  dropCursor, highlightActiveLine, history, historyKeymap, defaultKeymap, indentWithTab,
  markdown, markdownLanguage, markdownKeymap, syntaxHighlighting, HighlightStyle, bracketMatching,
  tags, searchKeymap, highlightSelectionMatches, search, StateEffect, StateField,
  Decoration, WidgetType,
} from '../vendor/codemirror6.mjs';
import {
  FRONTMATTER_VIEW_BODY, FRONTMATTER_VIEW_SOURCE, parseFrontmatter, summarizeFrontmatter,
} from './frontmatter.mjs';

const highlightStyle = HighlightStyle.define([
  { tag: [tags.heading1, tags.heading2, tags.heading3, tags.heading4, tags.heading5, tags.heading6], color: 'var(--text-primary)', fontWeight: '650' },
  { tag: tags.strong, color: 'var(--text-primary)', fontWeight: '650' },
  { tag: tags.emphasis, fontStyle: 'italic' },
  { tag: tags.strikethrough, textDecoration: 'line-through', color: 'var(--text-tertiary)' },
  { tag: [tags.link, tags.url], color: 'var(--text-link)', textDecoration: 'underline' },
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
    height: '100%', color: 'var(--text-primary)', backgroundColor: 'transparent',
    fontSize: 'var(--ms-editor-font-size, 13.5px)',
  },
  '.cm-scroller': {
    fontFamily: 'var(--font-code)', lineHeight: '1.85', overflow: 'auto',
    padding: '0', overscrollBehavior: 'contain',
  },
  '.cm-content': { padding: '8px 0 32px', caretColor: 'var(--text-primary)', minHeight: '420px' },
  '.cm-line': { padding: '0' },
  '&.cm-focused': { outline: 'none' },
  '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text-primary)' },
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
    backgroundColor: 'color-mix(in srgb, var(--accent) 26%, transparent)',
  },
  '.cm-activeLine': { backgroundColor: 'transparent' },
  '.cm-selectionMatch': { backgroundColor: 'color-mix(in srgb, var(--accent) 16%, transparent)' },
  '.cm-matchingBracket': { backgroundColor: 'color-mix(in srgb, var(--accent) 18%, transparent)', outline: 'none' },
  '.cm-searchMatch': { backgroundColor: 'color-mix(in srgb, var(--warning) 26%, transparent)' },
  '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'color-mix(in srgb, var(--accent) 30%, transparent)' },
  '.cm-panels': {
    backgroundColor: 'var(--bg-module)', color: 'var(--text-primary)',
    borderColor: 'var(--border-l2)',
  },
  '.cm-panel.cm-search': { padding: '8px 10px', fontFamily: 'var(--font-text)', fontSize: '12px' },
  '.cm-panel.cm-search input, .cm-panel.cm-search button': {
    backgroundColor: 'var(--bg-base)', color: 'var(--text-primary)',
    border: '1px solid var(--border-l3)', borderRadius: '6px',
  },
  '.cm-tooltip': { backgroundColor: 'var(--bg-layer-2)', borderColor: 'var(--border-l3)', borderRadius: '8px' },
});

function clampOffset(doc, value) {
  const length = typeof doc === 'string' ? doc.length : doc.length;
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

class FrontmatterSummaryWidget extends WidgetType {
  constructor({ summary, collapsed, onToggle }) {
    super();
    this.summary = summary;
    this.collapsed = collapsed;
    this.onToggle = onToggle;
    this.key = summaryKey(summary);
  }

  eq(other) {
    return other instanceof FrontmatterSummaryWidget && other.key === this.key && other.collapsed === this.collapsed;
  }

  toDOM(view) {
    const document = view.dom.ownerDocument;
    const root = document.createElement('div');
    root.className = 'ms-frontmatter-widget';
    root.dataset.frontmatterSummary = 'true';
    root.setAttribute('role', 'group');
    root.setAttribute('aria-label', '属性摘要');
    const head = document.createElement('div');
    head.className = 'ms-frontmatter-head';
    const title = document.createElement('span');
    title.className = 'ms-frontmatter-title';
    title.textContent = '属性摘要';
    const counts = document.createElement('span');
    counts.className = 'ms-frontmatter-counts';
    counts.textContent = `Frontmatter · ${this.summary.text}`;
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'ms-frontmatter-toggle';
    button.textContent = this.collapsed ? '展开属性' : '收起属性';
    button.setAttribute('aria-expanded', String(!this.collapsed));
    button.title = this.collapsed
      ? '在编辑器中显示原始 YAML Frontmatter'
      : '折叠 Frontmatter，保留正文编辑';
    button.addEventListener('click', event => {
      event.preventDefault();
      event.stopPropagation();
      this.onToggle?.();
    });
    head.append(title, counts, button);
    root.append(head);
    if (this.summary.chips?.length) {
      const chips = document.createElement('div');
      chips.className = 'ms-frontmatter-chips';
      for (const chip of this.summary.chips) {
        const item = document.createElement('span');
        item.className = `ms-frontmatter-chip${chip.managed ? ' ms-frontmatter-chip-managed' : ' ms-frontmatter-chip-custom'}`;
        item.dataset.fieldKey = chip.key;
        item.dataset.fieldManaged = String(Boolean(chip.managed));
        const label = document.createElement('span');
        label.className = 'ms-frontmatter-chip-label';
        label.textContent = `${chip.label}:`;
        const value = document.createElement('span');
        value.className = 'ms-frontmatter-chip-value';
        value.textContent = ` ${chip.value || '空'}`;
        item.title = `${chip.key}: ${chip.value || '空'}`;
        item.append(label, value);
        chips.append(item);
      }
      if (this.summary.hiddenCustomCount > 0) {
        const more = document.createElement('span');
        more.className = 'ms-frontmatter-chip ms-frontmatter-chip-more';
        more.textContent = `+${this.summary.hiddenCustomCount} 自定义字段`;
        chips.append(more);
      }
      root.append(chips);
    }
    return root;
  }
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

/**
 * @param {{
 *   onDocChange?:(text:string)=>void,
 *   onSelectionChange?:(selection:{anchor:number,head:number,from:number,to:number})=>void,
 *   onFrontmatterStateChange?:(state:object)=>void,
 * }} [options]
 */
export function createMarkdownEditorAdapter({
  onDocChange, onSelectionChange, onFrontmatterStateChange,
} = {}) {
  /** @type {EditorView|null} */
  let view = null;
  let initialDocument = '';
  let readOnly = true;
  let theme = 'light';
  let frontmatterView = FRONTMATTER_VIEW_BODY;
  let frontmatterExpanded = false;
  let lastFrontmatterSignature = '';
  const readOnlyCompartment = new Compartment();
  const themeCompartment = new Compartment();
  const refreshFrontmatterEffect = StateEffect.define();

  function buildFrontmatterState(doc) {
    const info = parseFrontmatter(doc);
    const summary = summarizeFrontmatter(info);
    let deco = Decoration.none;
    if (info.hasFrontmatter) {
      if (!info.valid) {
        const widget = new FrontmatterWarningWidget({ error: info.error, errorMessage: info.errorMessage });
        deco = Decoration.set([Decoration.widget({ widget, block: true, side: -1 }).range(0)]);
      } else if (frontmatterView === FRONTMATTER_VIEW_BODY) {
        const widget = new FrontmatterSummaryWidget({
          summary,
          collapsed: !frontmatterExpanded,
          onToggle: () => setFrontmatterExpanded(!frontmatterExpanded),
        });
        if (!frontmatterExpanded) {
          deco = Decoration.set([Decoration.replace({ widget, block: true }).range(0, info.bodyStart)]);
        } else {
          deco = Decoration.set([Decoration.widget({ widget, block: true, side: -1 }).range(0)]);
        }
      }
    }
    return { deco, info, summary };
  }

  const frontmatterField = StateField.define({
    create(state) {
      return buildFrontmatterState(state.doc.toString());
    },
    update(value, tr) {
      let next = value;
      for (const effect of tr.effects) {
        if (effect.is(refreshFrontmatterEffect)) {
          next = buildFrontmatterState(tr.state.doc.toString());
        }
      }
      if (tr.docChanged) next = buildFrontmatterState(tr.state.doc.toString());
      return next;
    },
    provide: field => EditorView.decorations.from(field, value => value.deco),
  });

  const selectionGuard = EditorState.transactionFilter.of(tr => {
    if (!tr.selection || tr.docChanged) return tr;
    if (frontmatterView !== FRONTMATTER_VIEW_BODY || frontmatterExpanded) return tr;
    const value = tr.startState.field(frontmatterField, false);
    const info = value?.info;
    if (!info?.hasFrontmatter || !info.valid) return tr;
    const start = Math.min(info.bodyStart, tr.startState.doc.length);
    const range = tr.selection.main;
    if (range.from >= start) return tr;
    return {
      selection: EditorSelection.range(Math.max(range.anchor, start), Math.max(range.head, start)),
    };
  });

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
      expanded: frontmatterExpanded,
      canFold: !info.hasFrontmatter || info.valid,
      bodyStart: info.bodyStart,
      end: info.end,
      summary: {
        valid: summary.valid,
        text: summary.text,
        managedCount: summary.managedCount,
        customCount: summary.customCount,
        hiddenCustomCount: summary.hiddenCustomCount ?? 0,
        chips: summary.chips,
      },
      signature: JSON.stringify([
        info.hasFrontmatter, info.valid, info.error, frontmatterView, frontmatterExpanded,
        summaryKey(summary),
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

  function clampSelectionForFold(selection) {
    if (!view || frontmatterView !== FRONTMATTER_VIEW_BODY || frontmatterExpanded) return null;
    const { info, deco } = view.state.field(frontmatterField, false) ?? {};
    if (!info?.hasFrontmatter || !info.valid || !deco) return null;
    const start = Math.min(info.bodyStart, view.state.doc.length);
    const head = view.state.selection.main.head;
    if (head >= start) return null;
    return EditorSelection.cursor(start);
  }

  function setFrontmatterExpanded(flag) {
    frontmatterExpanded = Boolean(flag);
    if (!view) return null;
    const selection = !frontmatterExpanded ? clampSelectionForFold() : null;
    const spec = { effects: refreshFrontmatterEffect.of(null) };
    if (selection) spec.selection = selection;
    view.dispatch(spec);
    return notifyFrontmatter(true);
  }

  const updateListener = EditorView.updateListener.of(update => {
    if (update.docChanged) onDocChange?.(update.state.doc.toString());
    if (update.selectionSet && update.selection) {
      const range = update.state.selection.main;
      onSelectionChange?.({ anchor: range.anchor, head: range.head, from: range.from, to: range.to });
    }
    const frontmatterEffect = update.transactions.some(transaction => transaction.effects.some(effect => effect.is(refreshFrontmatterEffect)));
    if (update.docChanged || frontmatterEffect) {
      const value = update.state.field(frontmatterField, false);
      // Invalid YAML must stay visible as full source; never fold it away.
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
      EditorState.tabSize.of(2),
      EditorState.lineSeparator.of('\n'),
      markdown({ base: markdownLanguage }),
      search({ top: true }),
      syntaxHighlighting(highlightStyle),
      editorTheme,
      keymap.of([
        ...markdownKeymap,
        ...defaultKeymap,
        ...historyKeymap,
        ...searchKeymap,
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
      frontmatterField,
      selectionGuard,
      updateListener,
    ];
  }

  return {
    /** @param {HTMLElement} host */
    mount(host, {
      doc = '', selection = null, readOnly: ro = true, theme: nextTheme = 'light',
      frontmatterView: initialView = FRONTMATTER_VIEW_BODY,
    } = {}) {
      this.unmount();
      readOnly = ro;
      theme = nextTheme;
      initialDocument = String(doc ?? '');
      const initialInfo = parseFrontmatter(initialDocument);
      frontmatterView = initialView === FRONTMATTER_VIEW_SOURCE ? FRONTMATTER_VIEW_SOURCE : FRONTMATTER_VIEW_BODY;
      if (initialInfo.hasFrontmatter && !initialInfo.valid) frontmatterView = FRONTMATTER_VIEW_SOURCE;
      frontmatterExpanded = false;
      lastFrontmatterSignature = '';
      let anchor = selection ? clampOffset(initialDocument, selection.anchor) : 0;
      let head = selection ? clampOffset(initialDocument, selection.head) : 0;
      if (initialInfo.hasFrontmatter && initialInfo.valid && frontmatterView === FRONTMATTER_VIEW_BODY) {
        const start = Math.min(initialInfo.bodyStart, initialDocument.length);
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
    setDocument(doc, { selection = null } = {}) {
      if (!view) return;
      const text = String(doc ?? '');
      initialDocument = text;
      const info = parseFrontmatter(text);
      if (info.hasFrontmatter && !info.valid) frontmatterView = FRONTMATTER_VIEW_SOURCE;
      const start = info.hasFrontmatter && info.valid && frontmatterView === FRONTMATTER_VIEW_BODY && !frontmatterExpanded
        ? Math.min(info.bodyStart, text.length) : 0;
      let anchor = selection ? clampOffset(text, selection.anchor) : Math.min(view.state.selection.main.head, text.length);
      let head = selection ? clampOffset(text, selection.head) : anchor;
      anchor = Math.max(anchor, start);
      head = Math.max(head, start);
      const changes = { from: 0, to: view.state.doc.length, insert: text };
      view.dispatch({ changes, selection: EditorSelection.range(anchor, head) });
      initialDocument = text;
      notifyFrontmatter(true);
    },
    getDocument() { return view ? view.state.doc.toString() : ''; },
    focus() { view?.focus(); },
    setSelection(selection) {
      if (!view || !selection) return;
      const length = view.state.doc.length;
      view.dispatch({
        selection: EditorSelection.range(clampOffset(length, selection.anchor), clampOffset(length, selection.head)),
      });
    },
    getSelection() {
      if (!view) return null;
      const range = view.state.selection.main;
      return { anchor: range.anchor, head: range.head, from: range.from, to: range.to };
    },
    insertText(text) {
      if (!view || readOnly) return false;
      const range = view.state.selection.main;
      view.dispatch(view.state.replaceSelection(String(text ?? '')), { scrollIntoView: true, userEvent: 'input' });
      view.dispatch({ selection: { anchor: range.from + String(text ?? '').length } });
      view.focus();
      return true;
    },
    replaceRange(from, to, text) {
      if (!view || readOnly) return false;
      const length = view.state.doc.length;
      const start = clampOffset(length, from);
      const end = clampOffset(length, to);
      if (start > end) return false;
      view.dispatch({
        changes: { from: start, to: end, insert: String(text ?? '') },
        selection: EditorSelection.cursor(start + String(text ?? '').length),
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
      const change = already
        ? { from: line.from, to: line.from + prefix.length, insert: '' }
        : { from: line.from, to: line.from, insert: prefix };
      const delta = already ? -prefix.length : prefix.length;
      view.dispatch({
        changes: change,
        selection: EditorSelection.cursor(Math.max(line.from, range.head + delta)),
        userEvent: 'input',
      });
      view.focus();
      return true;
    },
    setReadOnly(flag) {
      readOnly = Boolean(flag);
      if (!view) return;
      view.dispatch({
        effects: readOnlyCompartment.reconfigure([EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]),
      });
      if (readOnly) view.contentDOM.setAttribute('aria-readonly', 'true');
      else view.contentDOM.removeAttribute('aria-readonly');
    },
    setTheme(nextTheme) {
      theme = nextTheme === 'dark' ? 'dark' : 'light';
      if (!view) return;
      view.dispatch({
        effects: themeCompartment.reconfigure(EditorView.contentAttributes.of({ 'data-editor-theme': theme })),
      });
    },
    getDirtyState() {
      return { dirty: Boolean(view) && view.state.doc.toString() !== initialDocument };
    },
    /** View-only switch between body-first editing and full Markdown source. */
    setFrontmatterView(mode) {
      const next = mode === FRONTMATTER_VIEW_SOURCE ? FRONTMATTER_VIEW_SOURCE : FRONTMATTER_VIEW_BODY;
      if (!view) {
        frontmatterView = next;
        return null;
      }
      const value = view.state.field(frontmatterField, false);
      if (next === FRONTMATTER_VIEW_BODY && value?.info?.hasFrontmatter && !value.info.valid) {
        frontmatterView = FRONTMATTER_VIEW_SOURCE;
        return frontmatterSnapshot(view.state);
      }
      if (next === FRONTMATTER_VIEW_BODY && frontmatterView !== FRONTMATTER_VIEW_BODY) {
        frontmatterExpanded = false;
      }
      frontmatterView = next;
      const selection = next === FRONTMATTER_VIEW_BODY && !frontmatterExpanded ? clampSelectionForFold() : null;
      const spec = { effects: refreshFrontmatterEffect.of(null) };
      if (selection) spec.selection = selection;
      view.dispatch(spec);
      return notifyFrontmatter(true);
    },
    setFrontmatterExpanded,
    getFrontmatterState() {
      return view ? frontmatterSnapshot(view.state) : null;
    },
    /** Move the given document offset into view when the document supports it. */
    revealOffset(offset) {
      if (!view) return;
      const position = clampOffset(view.state.doc.length, offset);
      view.dispatch({ effects: EditorView.scrollIntoView(position, { y: 'center' }) });
    },
  };
}
