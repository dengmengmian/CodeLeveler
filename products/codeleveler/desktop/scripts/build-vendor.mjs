// Bundle the exact CodeMirror 6 packages declared in package.json into one
// local ES module, preserving their MIT headers inline. PDF.js is served
// unmodified from node_modules by main.cjs instead of being bundled.
import { build } from 'esbuild';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const outfile = path.join(root, 'src/vendor/codemirror6.mjs');
await build({
  absWorkingDir: root,
  entryPoints: [path.join(root, 'scripts/codemirror6-entry.mjs')],
  bundle: true,
  format: 'esm',
  platform: 'browser',
  target: ['chrome124'],
  outfile,
  sourcemap: false,
  legalComments: 'inline',
  banner: {
    js: '/*! MindSpace Markdown editor bundle. CodeMirror 6 and Lezer packages are Copyright (C) 2018-2021 by Marijn Haverbeke <marijn@haverbeke.berlin> and others, licensed under the MIT License. Full notices and license text: THIRD_PARTY_NOTICES.md. */',
  },
  logLevel: 'info',
});
console.log(`Built ${path.relative(root, outfile)}`);