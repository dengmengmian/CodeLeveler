// Build-time entry for the vendored CodeMirror 6 bundle. The renderer imports
// only src/vendor/codemirror6.mjs through the Editor Adapter; it never reaches
// into bare package specifiers at runtime.
export {
  EditorState, EditorSelection, Transaction, Compartment, StateEffect, StateField,
} from '@codemirror/state';
export {
  EditorView, keymap, drawSelection, dropCursor, highlightActiveLine, placeholder,
  Decoration, WidgetType,
} from '@codemirror/view';
export {
  defaultKeymap, history, historyKeymap, indentWithTab,
} from '@codemirror/commands';
export { markdown, markdownLanguage, markdownKeymap } from '@codemirror/lang-markdown';
export { syntaxHighlighting, HighlightStyle, bracketMatching, indentOnInput } from '@codemirror/language';
export { tags } from '@lezer/highlight';
export { searchKeymap, highlightSelectionMatches, search } from '@codemirror/search';