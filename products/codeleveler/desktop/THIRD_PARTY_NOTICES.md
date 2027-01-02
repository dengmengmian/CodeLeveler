# CodeLeveler Desktop — Third-Party Notices (MindSpace UI V1)

MindSpace UI V1 adds two browser-side third-party components. Neither requires
network access or an external CDN: CodeMirror is bundled into
`src/vendor/codemirror6.mjs` at build time, and PDF.js is served unmodified from
the locally installed `node_modules/pdfjs-dist` package by the Desktop protocol
handler. Full license texts remain in each package under `node_modules/`.

## CodeMirror 6 and Lezer (MIT)

Bundled by `scripts/build-vendor.mjs` from the exact versions pinned in
`package.json` / `package-lock.json`:

| Package | Version | License |
| --- | --- | --- |
| @codemirror/autocomplete | 6.20.4 | MIT |
| @codemirror/commands | 6.11.2 | MIT |
| @codemirror/lang-css | 6.3.1 | MIT |
| @codemirror/lang-html | 6.4.12 | MIT |
| @codemirror/lang-javascript | 6.2.5 | MIT |
| @codemirror/lang-markdown | 6.5.3 | MIT |
| @codemirror/language | 6.13.1 | MIT |
| @codemirror/search | 6.7.3 | MIT |
| @codemirror/state | 6.7.6 | MIT |
| @codemirror/view | 6.44.4 | MIT |
| @lezer/common | 1.5.7 | MIT |
| @lezer/css | 1.3.9 | MIT |
| @lezer/highlight | 1.2.5 | MIT |
| @lezer/html | 1.3.14 | MIT |
| @lezer/javascript | 1.5.8 | MIT |
| @lezer/lr | 1.4.14 | MIT |
| @lezer/markdown | 1.8.3 | MIT |
| @marijn/find-cluster-break | 1.0.4 | MIT |
| crelt | 1.0.7 | MIT |
| style-mod | 4.1.5 | MIT |
| w3c-keyname | 2.2.8 | MIT |

Copyright (C) 2018-2021 by Marijn Haverbeke <marijn@haverbeke.berlin> and
others; individual packages retain their own copyright years in
`node_modules/<package>/LICENSE`.

MIT License text:

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

## PDF.js (`pdfjs-dist`, Apache-2.0)

| Package | Version | License |
| --- | --- | --- |
| pdfjs-dist | 6.5.438 | Apache-2.0 |

Served locally from `node_modules/pdfjs-dist` (build modules, cMaps, standard
fonts, WASM and ICC profiles); no remote fetch or telemetry endpoint is
configured. The complete Apache License 2.0 text and notices are in
`node_modules/pdfjs-dist/LICENSE` and in the repository's `LICENSE-APACHE`.
`pdfjs-dist` declares an optional `@napi-rs/canvas` dependency intended for
Node.js raster use; it is not imported by the MindSpace browser reader.

## Desktop terminal add-ons

`@xterm/addon-search` 0.16.0, `@xterm/addon-unicode11` 0.9.0 and
`@xterm/addon-webgl` 0.19.0 are distributed under the MIT license.
Each package includes its copyright and license in `node_modules/@xterm/<package>/LICENSE`.

## Pre-existing Desktop dependencies

`marked` (MIT), `@xterm/xterm` and `@xterm/addon-fit` (MIT) remain as declared
in the repository and are not modified by MindSpace UI V1.


## MindSpace UI V1.2 Markdown dependencies

Bundled by `scripts/build-vendor.mjs` into `src/vendor/markdown-deps.mjs` from
the exact versions pinned in `package.json` / `package-lock.json`. No CDN or
network access is required.

| Package | Version | License | Copyright |
| --- | --- | --- | --- |
| yaml | 2.8.2 | ISC | Eemeli Aro and contributors |
| highlight.js | 11.11.1 | BSD-3-Clause | Josh Goebel and contributors |

The complete license texts are present in `node_modules/yaml/LICENSE` and
`node_modules/highlight.js/LICENSE` at install time. The yaml package exposes a
browser ESM build (see its `browser` field); highlight.js is imported through
`highlight.js/lib/common` to keep the bundled language subset bounded.
