# Third-party notices — MindSpace v0.3 prototype

The prototype is offline and vendors the following unmodified libraries or
bundled copies into `prototype/vendor/`. License files are included under
`prototype/vendor/licenses/`.

| Component | Version | License | Usage in prototype |
| --- | --- | --- | --- |
| marked | 18.0.14 | MIT | CommonMark / GFM lexer (`marked.lexer`); parsing only, no raw HTML sink |
| CodeMirror 6 (`@codemirror/state`, `view`, `commands`, `language`, `lang-markdown`, `search`, `@lezer/highlight`) | bundled from product `package-lock.json` | MIT | Writing surface, history, Markdown syntax, highlighting tags |
| highlight.js (common build) | 11.11.1 | BSD-3-Clause | Reading-mode code syntax highlighting, bundled for offline use |
| yaml (`eemeli/yaml`) | 2.8.2 | ISC | Read-only YAML frontmatter validation / projection |

Assets under `prototype/assets/` and `fixtures/sample-assets/` are synthetic
fixtures authored for this prototype (diagram PNG/SVG, sample TXT, and the
existing repository PDF fixture `docs/dev/mindspace-r4/fixtures/manual-zh.pdf`
used only as a local sample asset).

No CDN, remote font, analytics or network request is used by the prototype.
The production implementation plan separately evaluates license and
supply-chain impact before adding any dependency to `products/codeleveler/desktop`.
