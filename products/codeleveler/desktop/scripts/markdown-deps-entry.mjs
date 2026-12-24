// Build-time entry for the vendored Markdown dependencies. The renderer imports
// only src/vendor/markdown-deps.mjs; exact versions are pinned in package.json.
export { parse as parseYaml } from 'yaml';
export { default as hljs } from 'highlight.js/lib/common';
