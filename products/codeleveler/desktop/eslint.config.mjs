const readonly = names => Object.fromEntries(names.split(' ').map(name => [name, 'readonly']));
export default [
  { ignores: ['node_modules/**', 'acceptance-output/**', 'src/vendor/**'] },
  {
    files: ['src/**/*.{mjs,cjs}', 'scripts/**/*.mjs', 'test/**/*.{mjs,cjs}'],
    languageOptions: {
      ecmaVersion: 'latest',
      globals: readonly('process Buffer console URL Response setTimeout clearTimeout setInterval clearInterval setImmediate structuredClone crypto fetch AbortController Blob TextDecoder WebSocket'),
    },
    rules: {
      'no-undef': 'error', 'no-unreachable': 'error', 'no-dupe-args': 'error',
      'no-dupe-keys': 'error', 'no-constant-condition': ['error', { checkLoops: false }],
      'no-unsafe-finally': 'error', 'valid-typeof': 'error',
    },
  },
  { files: ['**/*.cjs'], languageOptions: { sourceType: 'commonjs', globals: readonly('require module exports __dirname __filename') } },
  { files: ['src/terminal.mjs', 'src/terminal-*.mjs', 'src/renderer.mjs', 'src/renderer-preferences.mjs', 'src/renderer-app-state.mjs', 'src/renderer-sidebar.mjs', 'src/renderer-header.mjs', 'src/renderer-open-in-app.mjs', 'src/renderer-composer-docks.mjs', 'src/renderer-goals.mjs', 'src/renderer-conversation.mjs', 'src/renderer-memory.mjs', 'src/renderer-trajectory.mjs', 'src/renderer-interactions.mjs', 'src/renderer-secret-custody.mjs', 'src/renderer-user-shell.mjs', 'src/renderer-composer.mjs', 'src/renderer-lifecycle.mjs', 'src/renderer-attachments.mjs', 'src/renderer-message-links.mjs', 'src/renderer-find.mjs', 'src/renderer-review.mjs', 'src/renderer-rightbar.mjs', 'src/renderer-tool-output.mjs', 'src/renderer-layout.mjs', 'src/renderer-settings.mjs', 'src/renderer-provider-settings.mjs', 'src/renderer-skills.mjs', 'src/renderer-entry-pages.mjs', 'src/renderer-automation.mjs', 'src/renderer-mcp.mjs', 'src/renderer-events.mjs', 'src/presentation.mjs', 'src/icons.mjs', 'src/ui.mjs', 'src/knowledge.mjs', 'src/mindspace-window.mjs', 'src/mindspace/*.mjs', 'scripts/*.mjs'], languageOptions: { globals: readonly('window document localStorage matchMedia requestAnimationFrame cancelAnimationFrame ResizeObserver HTMLElement HTMLTextAreaElement HTMLInputElement HTMLButtonElement KeyboardEvent Event getComputedStyle navigator location performance innerWidth innerHeight Node NodeFilter Highlight CSS queueMicrotask MutationObserver TextEncoder TextDecoder FileReader atob btoa Uint8Array SVGElement devicePixelRatio') } },
];
