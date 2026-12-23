// Owned Editor Adapter around CodeMirror 6. Workspace code talks only to this
// interface (mount/unmount/document/selection/editing/read-only/theme/dirty);
// EditorView, EditorState and Transaction stay inside this module.
import {
  EditorState, EditorSelection, Compartment, EditorView, keymap, drawSelection,
  dropCursor, highlightActiveLine, history, historyKeymap, defaultKeymap, indentWithTab,
  markdown, markdownLanguage, markdownKeymap, syntaxHighlighting, HighlightStyle, bracketMatching,
  tags, searchKeymap, highlightSelectionMatches, search,
} from '../vendor/codemirror6.mjs';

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

/**
 * @param {{onDocChange?:(text:string)=>void, onSelectionChange?:(selection:{anchor:number,head:number,from:number,to:number})=>void}} [options]
 */
export function createMarkdownEditorAdapter({ onDocChange, onSelectionChange } = {}) {
  /** @type {EditorView|null} */
  let view = null;
  let initialDocument = '';
  let readOnly = true;
  let theme = 'light';
  const readOnlyCompartment = new Compartment();
  const themeCompartment = new Compartment();

  const updateListener = EditorView.updateListener.of(update => {
    if (update.docChanged) onDocChange?.(update.state.doc.toString());
    if (update.selectionSet && update.selection) {
      const range = update.state.selection.main;
      onSelectionChange?.({ anchor: range.anchor, head: range.head, from: range.from, to: range.to });
    }
  });

  function extensions(document) {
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
      updateListener,
    ];
  }

  return {
    /** @param {HTMLElement} host */
    mount(host, { doc = '', selection = null, readOnly: ro = true, theme: nextTheme = 'light' } = {}) {
      this.unmount();
      readOnly = ro;
      theme = nextTheme;
      initialDocument = String(doc ?? '');
      const anchor = selection ? clampOffset(initialDocument, selection.anchor) : 0;
      const head = selection ? clampOffset(initialDocument, selection.head) : 0;
      const state = EditorState.create({
        doc: initialDocument,
        selection: EditorSelection.range(anchor, head),
        extensions: extensions(initialDocument),
      });
      view = new EditorView({ state, parent: host });
      if (readOnly) view.contentDOM.setAttribute('aria-readonly', 'true');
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
      const changes = { from: 0, to: view.state.doc.length, insert: text };
      const range = selection
        ? EditorSelection.range(clampOffset(text, selection.anchor), clampOffset(text, selection.head))
        : EditorSelection.cursor(Math.min(view.state.selection.main.head, text.length));
      view.dispatch({ changes, selection: range });
      initialDocument = text;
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
    /** Move the given document offset into view when the document supports it. */
    revealOffset(offset) {
      if (!view) return;
      const position = clampOffset(view.state.doc.length, offset);
      view.dispatch({ effects: EditorView.scrollIntoView(position, { y: 'center' }) });
    },
  };
}