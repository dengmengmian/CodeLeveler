// Long-term design-system gate for the desktop renderer stylesheet.
// Pure Node, no dependencies: parses the real CSS files produced by the
// offline S1 migration (tokens.css + styles.css) and enforces the target
// design system (single-source tokens, paired themes, contrast, type scale,
// code header, remediation layout rules).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const srcDir = path.resolve(here, '../src');
const stylesPath = path.join(srcDir, 'styles.css');
const tokensPath = path.join(srcDir, 'tokens.css');

const styles = readFileSync(stylesPath, 'utf8');
const tokensCss = existsSync(tokensPath) ? readFileSync(tokensPath, 'utf8') : '';

/* ------------------------------------------------------------------ parser */

function stripComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, ' '));
}

function findBlockEnd(text, openIndex) {
  let depth = 1;
  let quote = null;
  for (let i = openIndex + 1; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      if (ch === quote && text[i - 1] !== '\\') quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") { quote = ch; continue; }
    if (ch === '{') depth++;
    else if (ch === '}') { depth--; if (depth === 0) return i; }
  }
  return text.length - 1;
}

function topBlocks(raw) {
  const text = stripComments(raw);
  const blocks = [];
  let i = 0;
  let start = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === ';') { i++; start = i; continue; }
    if (ch === '{') {
      const prelude = text.slice(start, i).trim();
      const end = findBlockEnd(text, i);
      blocks.push({ prelude, body: text.slice(i + 1, end) });
      i = end + 1;
      start = i;
      continue;
    }
    i++;
  }
  return blocks;
}

function splitTopLevel(value, sep) {
  const parts = [];
  let depth = 0;
  let quote = null;
  let cur = '';
  for (const ch of value) {
    if (quote) {
      cur += ch;
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") { quote = ch; cur += ch; continue; }
    if (ch === '(' || ch === '[') depth++;
    else if (ch === ')' || ch === ']') depth--;
    if (ch === sep && depth === 0) { parts.push(cur); cur = ''; }
    else cur += ch;
  }
  parts.push(cur);
  return parts.map((p) => p.trim()).filter(Boolean);
}

function parseDecls(body) {
  const out = [];
  for (const raw of splitTopLevel(body, ';')) {
    const idx = raw.indexOf(':');
    if (idx < 0) continue;
    const prop = raw.slice(0, idx).trim();
    if (!prop) continue;
    let value = raw.slice(idx + 1).trim();
    const important = /!important\s*$/i.test(value);
    if (important) value = value.replace(/!important\s*$/i, '').trim();
    out.push({ prop, value, important });
  }
  return out;
}

function normSel(sel) {
  return sel.replace(/\s+/g, ' ').replace(/\s*([>+~])\s*/g, ' $1 ').trim();
}

function collectRules(raw) {
  const rules = [];
  function add(prelude, body, media) {
    const decls = parseDecls(body);
    const parts = splitTopLevel(prelude, ',').map(normSel);
    rules.push({ selector: normSel(prelude), parts, decls, media });
  }
  function walk(blocks, media) {
    for (const block of blocks) {
      const prelude = block.prelude;
      if (/^@(media|container|supports|layer)\b/.test(prelude)) {
        walk(topBlocks(block.body), prelude);
      } else if (/^@(keyframes|-webkit-keyframes)\b/.test(prelude)) {
        walk(topBlocks(block.body), prelude);
      } else if (/^@(font-face|import)\b/.test(prelude)) {
        // font-face/import carry no selectors
      } else {
        add(prelude, block.body, media);
      }
    }
  }
  walk(topBlocks(raw), '');
  return rules;
}

const stylesRules = collectRules(styles);
const tokenBlocks = topBlocks(tokensCss).filter((b) => !b.prelude.startsWith('@'));

function tokenDecls(selector) {
  const merged = {};
  for (const block of tokenBlocks) {
    if (normSel(block.prelude) !== selector) continue;
    for (const d of parseDecls(block.body)) {
      if (d.prop.startsWith('--')) merged[d.prop] = d.value;
    }
  }
  return merged;
}

const lightTokens = tokenDecls(':root');
const darkTokens = tokenDecls(':root[data-theme="dark"]');
const themeTokens = { light: lightTokens, dark: darkTokens };

function hasToken(name) {
  return Object.prototype.hasOwnProperty.call(lightTokens, name);
}

/* ----------------------------------------------------------- value helpers */

function normValue(v) {
  return v.toLowerCase().replace(/\s+/g, ' ').replace(/\s*,\s*/g, ',').replace(/\(\s+/g, '(').replace(/\s+\)/g, ')').trim();
}

function blockFor(selector) {
  const want = normSel(selector);
  for (const block of tokenBlocks) if (normSel(block.prelude) === want) return block;
  return null;
}

function resolveValue(theme, value) {
  let v = String(value).trim();
  let guard = 0;
  while (guard++ < 12) {
    const m = /^var\(\s*(--[\w-]+)\s*\)$/.exec(v);
    if (!m) break;
    const map = themeTokens[theme];
    if (!Object.prototype.hasOwnProperty.call(map, m[1])) return `__unresolved__${m[1]}`;
    v = map[m[1]];
  }
  return v;
}

function parseColor(input) {
  if (!input) return null;
  let s = String(input).trim().toLowerCase();
  if (s === 'white') return { r: 255, g: 255, b: 255, a: 1 };
  if (s === 'black') return { r: 0, g: 0, b: 0, a: 1 };
  if (s === 'transparent') return { r: 0, g: 0, b: 0, a: 0 };
  if (s.startsWith('#')) {
    const hex = s.slice(1);
    if (hex.length === 3) return { r: parseInt(hex[0] + hex[0], 16), g: parseInt(hex[1] + hex[1], 16), b: parseInt(hex[2] + hex[2], 16), a: 1 };
    if (hex.length === 6) return { r: parseInt(hex.slice(0, 2), 16), g: parseInt(hex.slice(2, 4), 16), b: parseInt(hex.slice(4, 6), 16), a: 1 };
    if (hex.length === 8) return { r: parseInt(hex.slice(0, 2), 16), g: parseInt(hex.slice(2, 4), 16), b: parseInt(hex.slice(4, 6), 16), a: parseInt(hex.slice(6, 8), 16) / 255 };
    return null;
  }
  const m = /^rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/.exec(s);
  if (!m) return null;
  let a = 1;
  if (m[4] !== undefined) a = m[4].endsWith('%') ? parseFloat(m[4]) / 100 : parseFloat(m[4]);
  return { r: parseFloat(m[1]), g: parseFloat(m[2]), b: parseFloat(m[3]), a };
}

function composite(fg, bg) {
  const a = fg.a;
  return {
    r: fg.r * a + bg.r * (1 - a),
    g: fg.g * a + bg.g * (1 - a),
    b: fg.b * a + bg.b * (1 - a),
    a: 1,
  };
}

function channelLum(c) {
  const v = c / 255;
  return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
}

function luminance(c) {
  return 0.2126 * channelLum(c.r) + 0.7152 * channelLum(c.g) + 0.0722 * channelLum(c.b);
}

function contrastRatio(fg, bg) {
  const l1 = luminance(fg);
  const l2 = luminance(bg);
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function resolvedColor(theme, name) {
  const raw = resolveValue(theme, `var(${name})`);
  return parseColor(raw);
}

function pxOfToken(name, theme = 'light') {
  if (!hasToken(name)) return null;
  const raw = resolveValue(theme, `var(${name})`);
  const m = /^(\d+(?:\.\d+)?)px$/.exec(raw);
  return m ? parseFloat(m[1]) : null;
}

/* ------------------------------------------------------------- rule helpers */

function effective(selector, prop) {
  const want = normSel(selector);
  let value;
  for (const r of stylesRules) {
    if (!r.parts.includes(want)) continue;
    for (const d of r.decls) if (d.prop === prop) value = d.value;
  }
  return value;
}

function effectiveAny(selectorSubstring, prop) {
  let value;
  for (const r of stylesRules) {
    if (!normSel(r.selector).includes(selectorSubstring)) continue;
    if (r.atRule) continue;
    for (const d of r.decls) if (d.prop === prop) value = d.value;
  }
  return value;
}

function rulesMatching(predicate) {
  return stylesRules.filter((r) => !r.atRule && predicate(r));
}

function selectorHas(r, needle) {
  return normSel(r.selector).includes(needle);
}

function sizePx(value) {
  if (value === undefined || value === null) return null;
  const v = value.trim();
  const m = /^(\d+(?:\.\d+)?)px$/.exec(v);
  if (m) return parseFloat(m[1]);
  const vm = /^var\(\s*(--[\w-]+)\s*\)$/.exec(v);
  if (vm) return pxOfToken(vm[1]);
  return null;
}

function effectiveSize(selector, kind) {
  const widthProp = kind === 'width' ? 'width' : 'height';
  const minProp = kind === 'width' ? 'min-width' : 'min-height';
  const width = sizePx(effective(selector, widthProp));
  const minWidth = sizePx(effective(selector, minProp));
  if (width !== null && minWidth !== null) return Math.max(width, minWidth);
  return width !== null ? width : minWidth;
}

const COLOR_RE = /#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?)\([^)]*\)/g;
// Literal colours/shadows may only live in tokens.css (budget is zero).
const HARDCODED_COLOR_BUDGET = 0;
const HARDCODED_SHADOW_BUDGET = 0;

function literalColorsInStyles() {
  const hits = [];
  for (const r of stylesRules) {
    for (const d of r.decls) {
      if (d.prop.startsWith('--')) continue;
      const found = d.value.match(COLOR_RE);
      if (found) hits.push(`${r.selector} | ${d.prop}: ${d.value}`);
    }
  }
  return hits;
}

/* -------------------------------------------------------------------- gates */

test('styles.css imports tokens.css first and only once', () => {
  const lead = styles.replace(/^(?:\s|\/\*[\s\S]*?\*\/)*/, '');
  assert.ok(/^@import\s+(?:url\()?["']\.\/tokens\.css["']\)?\s*;/.test(lead), 'styles.css must start with @import "./tokens.css";');
  const imports = [...stripComments(styles).matchAll(/@import\b[^;]*;/g)];
  assert.equal(imports.length, 1, 'styles.css must contain exactly one @import');
  assert.ok(!/@import\b/.test(stripComments(tokensCss)), 'tokens.css must not import other stylesheets');
});

test('tokens.css is the single source of truth', () => {
  assert.ok(tokensCss.length > 0, 'tokens.css must exist');
  assert.equal(tokenBlocks.length, 2, 'tokens.css must contain exactly two token blocks (:root and :root[data-theme="dark"])');
  assert.deepEqual(tokenBlocks.map((b) => normSel(b.prelude)).sort(), [':root', ':root[data-theme="dark"]'].sort());

  assert.equal(effectiveAny(':root[data-theme="light"]', 'color-scheme'), undefined, 'light theme is resolved by JS to data-theme; no data-theme=light token block');

  const lightNames = Object.keys(lightTokens).sort();
  const darkNames = Object.keys(darkTokens).sort();
  assert.ok(lightNames.length >= 120, `expected a full token set, found ${lightNames.length}`);
  assert.deepEqual(darkNames, lightNames, 'every token must have a light/dark pair');

  const self = stylesRules.filter((r) => r.parts.includes(':root') || r.parts.includes(':root[data-theme="dark"]'));
  assert.equal(self.length, 0, 'styles.css must not declare :root theme token blocks');

  const LOCAL_ALLOWED = new Set([
    '--session-title-inset',
    '--conversation-inline-padding',
    '--running-mark-width',
    '--ring-ink',
    '--category-ink',
    '--tone',
    '--ms-rail-width',
    '--ms-explorer-width',
    '--ms-inspector-width',
    '--ms-review-pad-x',
    '--ms-label-opacity',
    '--ms-link-width',
  ]);
  const rogue = new Set();
  for (const r of stylesRules) {
    for (const d of r.decls) {
      if (!d.prop.startsWith('--')) continue;
      if (!LOCAL_ALLOWED.has(d.prop)) rogue.add(`${d.prop} @ ${r.selector.slice(0, 60)}`);
    }
  }
  assert.equal(rogue.size, 0, `tokens may only be declared in tokens.css (layout/density locals whitelisted):\n${[...rogue].join('\n')}`);

  for (const file of [styles, tokensCss]) {
    assert.ok(!/@media[^{]*prefers-color-scheme/.test(stripComments(file)), 'color tokens must not be defined through prefers-color-scheme (system is resolved to data-theme)');
  }
  assert.ok(/@media\s*\(prefers-reduced-motion/.test(stripComments(styles)), 'prefers-reduced-motion handling must be preserved');
});

test('theme tokens exist, pair light/dark and sync color-scheme', () => {
  const lightBlock = blockFor(':root');
  const darkBlock = blockFor(':root[data-theme="dark"]');
  assert.ok(lightBlock && darkBlock, 'both token blocks must exist');
  const lightScheme = parseDecls(lightBlock.body).find((d) => d.prop === 'color-scheme');
  const darkScheme = parseDecls(darkBlock.body).find((d) => d.prop === 'color-scheme');
  assert.equal(lightScheme && lightScheme.value, 'light');
  assert.equal(darkScheme && darkScheme.value, 'dark');

  const semantic = [
    '--surface-base', '--surface-raised', '--surface-sunken', '--surface-hover', '--surface-active',
    '--ink-primary', '--ink-secondary', '--ink-tertiary', '--ink-caption', '--ink-link',
    '--border-subtle', '--border-soft', '--border-strong', '--border-focus',
    '--accent', '--accent-hover', '--accent-soft', '--on-accent',
    '--success', '--warning', '--error', '--info',
    '--success-bg', '--success-fg', '--warning-bg', '--warning-fg', '--error-bg', '--error-fg', '--info-bg', '--info-fg',
    '--code-bg', '--code-banner', '--inline-code', '--overlay-bg', '--backdrop',
    '--shadow-control', '--shadow-composer', '--shadow-popover', '--shadow-panel', '--shadow-modal', '--shadow-sheet',
    '--text-display', '--text-title', '--text-heading', '--text-body', '--text-body-strong', '--text-small', '--text-caption', '--text-micro', '--text-code',
    '--radius-xs', '--radius-sm', '--radius-md', '--radius-lg', '--radius-xl', '--radius-bubble', '--radius-pill',
    '--space-2', '--space-4', '--space-8', '--space-12', '--space-16', '--space-20', '--space-24', '--space-32', '--space-40', '--space-48',
    '--z-base', '--z-sticky', '--z-dropdown', '--z-popover', '--z-overlay', '--z-modal', '--z-toast', '--z-dev',
    '--duration-fast', '--duration-base', '--duration-slow', '--ease-standard',
    '--danger',
  ];
  const missing = semantic.filter((n) => !hasToken(n));
  assert.deepEqual(missing, [], `missing semantic tokens: ${missing.join(', ')}`);
  assert.equal(normValue(lightTokens['--danger']), 'var(--error)', '--danger must alias --error');
  assert.equal(normValue(darkTokens['--danger']), 'var(--error)', '--danger must alias --error in dark too');

  for (const name of ['--surface-base', '--surface-sunken', '--ink-primary', '--ink-secondary', '--sidebar-fill', '--bg-module', '--accent']) {
    assert.notEqual(normValue(resolveValue('light', `var(${name})`)), normValue(resolveValue('dark', `var(${name})`)), `${name} must differ between light and dark`);
  }
});

test('final light/dark semantics from the four legacy layers are preserved', () => {
  const expected = {
    light: {
      '--bg-base': '#ffffff', '--bg-layer-1': '#ffffff', '--bg-layer-2': '#ffffff', '--bg-layer-3': '#ffffff',
      '--bg-module': '#f4f4f3', '--sidebar-fill': '#f2f2f0', '--sidebar-nav-active': 'rgba(20,20,24,.065)',
      '--accent': '#232326', '--code-banner': '#f7f7f6', '--bubble': '#f3f3f2',
      '--send-idle-bg': '#161617', '--send-idle-fg': '#ffffff', '--send-active-bg': '#161617',
      '--sheet-radius': '12px', '--sheet-gap': '8px', '--flow-gutter': '14px', '--ms-ink': '#7356ba',
    },
    dark: {
      '--bg-base': '#141415', '--bg-layer-1': '#1c1c1e', '--bg-layer-2': '#232325', '--bg-layer-3': '#2a2a2d',
      '--bg-module': '#232325', '--sidebar-fill': '#0e0e0f', '--sidebar-nav-active': 'rgba(255,255,255,.075)',
      '--accent': '#ededee', '--code-banner': '#19191a', '--bubble': '#232325',
      '--send-idle-bg': '#f2f2f3', '--send-idle-fg': '#141415', '--send-active-bg': '#f2f2f3',
      '--sheet-radius': '12px', '--sheet-gap': '8px', '--flow-gutter': '14px', '--ms-ink': '#bbacf6',
    },
  };
  for (const theme of ['light', 'dark']) {
    for (const [name, want] of Object.entries(expected[theme])) {
      const map = themeTokens[theme];
      assert.ok(Object.prototype.hasOwnProperty.call(map, name), `${theme}: missing ${name}`);
      assert.equal(normValue(resolveValue(theme, `var(${name})`)), normValue(want), `${theme} ${name}`);
    }
    assert.equal(normValue(resolveValue(theme, 'var(--live-mark)')), normValue(resolveValue(theme, 'var(--ink-primary)')), `${theme}: live mark resolves to ink primary`);
    assert.equal(normValue(resolveValue(theme, 'var(--text-primary)')), normValue(resolveValue(theme, 'var(--ink-primary)')));
    assert.equal(normValue(resolveValue(theme, 'var(--text-tertiary)')), normValue(resolveValue(theme, 'var(--ink-tertiary)')));
    assert.equal(normValue(resolveValue(theme, 'var(--danger)')), normValue(resolveValue(theme, 'var(--error)')));
    assert.ok(theme === 'light' ? /6px 24px -12px/.test(resolveValue(theme, 'var(--shadow-sheet)')) : /8px 28px -12px/.test(resolveValue(theme, 'var(--shadow-sheet)')), `${theme}: sheet shadow preserved`);
  }
  assert.equal(normValue(resolveValue('dark', 'var(--shadow-sheet)')), normValue('0 0 0 .5px rgba(255, 255, 255, .08), 0 8px 28px -12px rgba(0, 0, 0, .6)'));
});

test('no undefined custom property references', () => {
  const defs = new Set([...Object.keys(lightTokens), ...Object.keys(darkTokens)]);
  for (const r of stylesRules) for (const d of r.decls) if (d.prop.startsWith('--')) defs.add(d.prop);
  const missing = new Map();
  for (const [label, css] of [['tokens.css', tokensCss], ['styles.css', styles]]) {
    for (const m of css.matchAll(/var\(\s*(--[\w-]+)/g)) {
      if (!defs.has(m[1])) missing.set(`${label}:${m[1]}`, (missing.get(`${label}:${m[1]}`) || 0) + 1);
    }
  }
  assert.equal(missing.size, 0, `undefined var() references:\n${[...missing].map(([k, v]) => `  ${k} x${v}`).join('\n')}`);
  assert.ok(!/var\(\s*--danger\s*\)/.test(styles), 'components must use --error, not --danger');
});

test('hardcoded color budget in styles.css is zero', () => {
  const hits = literalColorsInStyles();
  assert.ok(hits.length <= HARDCODED_COLOR_BUDGET, `literal colors must live in tokens.css only (${hits.length} > budget ${HARDCODED_COLOR_BUDGET}):\n${hits.slice(0, 40).join('\n')}`);
});

test('hardcoded shadow budget: box-shadow uses tokens or rings, no literal colors', () => {
  const literal = [];
  let tokenShadows = 0;
  for (const r of stylesRules) {
    for (const d of r.decls) {
      if (d.prop !== 'box-shadow') continue;
      if (/#[0-9a-f]|rgba?\(|hsla?\(/i.test(d.value)) literal.push(`${r.selector}: ${d.value}`);
      if (/var\(--shadow-/.test(d.value)) tokenShadows++;
    }
  }
  assert.ok(literal.length <= HARDCODED_SHADOW_BUDGET, `box-shadow must use tokens (no literal colors, ${literal.length} > budget ${HARDCODED_SHADOW_BUDGET}):\n${literal.slice(0, 20).join('\n')}`);
  assert.ok(tokenShadows >= 10, `expected shadow tokens to be used, found ${tokenShadows}`);
  const legacyAlias = { '--shadow-composer': '--composer-shadow', '--shadow-panel': '--panel-shadow', '--shadow-sheet': '--sheet-shadow' };
  for (const name of ['--shadow-control', '--shadow-composer', '--shadow-popover', '--shadow-panel', '--shadow-modal', '--shadow-sheet']) {
    assert.ok(hasToken(name), `missing shadow token ${name}`);
    const ref = legacyAlias[name] || name;
    assert.ok(styles.includes(`var(${ref})`) || styles.includes(`${ref})`), `shadow token ${name} should be referenced`);
  }
});

test('font-size uses type scale tokens with >=90% coverage and no size below 10px', () => {
  const decls = [];
  for (const r of stylesRules) for (const d of r.decls) if (d.prop === 'font-size') decls.push({ r, d });
  assert.ok(decls.length > 500, 'expected the stylesheet font-size declarations');
  const pxLiterals = decls.filter(({ d }) => /\d+(?:\.\d+)?px/.test(d.value));
  assert.equal(pxLiterals.length, 0, `font-size must be tokenized:\n${pxLiterals.slice(0, 25).map(({ r, d }) => `  ${r.selector.slice(0, 50)}: ${d.value}`).join('\n')}`);
  const tokenDeclsCount = decls.filter(({ d }) => /var\(--(?:text-[\w-]+|code-font-size|content-font-size|terminal-font-size)\b/.test(d.value)).length;
  const coverage = tokenDeclsCount / decls.length;
  assert.ok(coverage >= 0.9, `font-size token coverage ${(coverage * 100).toFixed(1)}% < 90%`);

  for (const name of ['--text-display', '--text-title', '--text-heading', '--text-body', '--text-body-strong', '--text-small', '--text-caption', '--text-micro', '--text-code']) {
    const px = pxOfToken(name);
    assert.ok(px !== null, `${name} must be a px token`);
    assert.ok(px >= 11, `${name} (${px}px) must not go below 11px`);
  }
  for (const name of ['--text-display-line', '--text-title-line', '--text-heading-line', '--text-body-line', '--text-small-line', '--text-caption-line', '--text-micro-line', '--text-code-line']) {
    assert.ok(pxOfToken(name) !== null, `${name} must exist`);
  }
  assert.equal(pxOfToken('--text-micro'), 11);
  assert.equal(pxOfToken('--text-caption'), 12);

  // Effective size check across every declaration.
  const tooSmall = [];
  for (const { r, d } of decls) {
    let px = null;
    const vm = /var\(\s*(--(?:text-[\w-]+|code-font-size|content-font-size|terminal-font-size))/g;
    const tokens = [...d.value.matchAll(vm)].map((m) => m[1]);
    for (const t of tokens) {
      const p = pxOfToken(t);
      if (p !== null) { px = p; break; }
    }
    if (px === null) {
      const m = /(\d+(?:\.\d+)?)px/.exec(d.value);
      if (m) px = parseFloat(m[1]);
    }
    if (px !== null && px < 10) tooSmall.push(`${r.selector.slice(0, 60)}: ${d.value}`);
  }
  assert.equal(tooSmall.length, 0, `font-size below 10px:\n${tooSmall.join('\n')}`);
  for (const name of Object.keys(lightTokens)) {
    if (!name.startsWith('--text-')) continue;
    const m = /^(\d+(?:\.\d+)?)px$/.exec(lightTokens[name]);
    if (m) assert.ok(parseFloat(m[1]) >= 10, `${name} = ${m[1]}px is below 10px`);
  }
});

test('border-radius uses radius tokens with >=90% coverage', () => {
  const decls = [];
  for (const r of stylesRules) for (const d of r.decls) if (/^border-(?:[a-z]+-)?radius$/.test(d.prop)) decls.push({ r, d });
  assert.ok(decls.length > 400, 'expected border-radius declarations');
  const pxLiterals = decls.filter(({ d }) => /\d+(?:\.\d+)?px/.test(d.value));
  assert.equal(pxLiterals.length, 0, `border-radius must be tokenized:\n${pxLiterals.slice(0, 25).map(({ r, d }) => `  ${r.selector.slice(0, 50)}: ${d.value}`).join('\n')}`);
  const tokenized = decls.filter(({ d }) => /var\(--(?:radius-[\w-]+|sheet-radius)\)/.test(d.value)).length;
  const coverage = tokenized / decls.length;
  assert.ok(coverage >= 0.9, `border-radius token coverage ${(coverage * 100).toFixed(1)}% < 90%`);
  const expected = { '--radius-xs': 4, '--radius-sm': 6, '--radius-md': 8, '--radius-lg': 12, '--radius-xl': 16, '--radius-bubble': 18, '--radius-pill': 999 };
  for (const [name, px] of Object.entries(expected)) assert.equal(pxOfToken(name), px, `${name} must equal ${px}px`);
});

test('spacing and z-index scales are tokenized', () => {
  const spaces = { '--space-2': 2, '--space-4': 4, '--space-8': 8, '--space-12': 12, '--space-16': 16, '--space-20': 20, '--space-24': 24, '--space-32': 32, '--space-40': 40, '--space-48': 48 };
  for (const [name, px] of Object.entries(spaces)) assert.equal(pxOfToken(name), px, `${name} must equal ${px}px`);
  const spaceUses = [...stripComments(styles).matchAll(/var\(--space-[\w-]+\)/g)].length;
  assert.ok(spaceUses >= 50, `expected spacing tokens to be used at least 50 times, found ${spaceUses}`);

  const zs = { '--z-base': 0, '--z-sticky': 10, '--z-dropdown': 40, '--z-popover': 50, '--z-overlay': 60, '--z-modal': 80, '--z-toast': 90, '--z-dev': 1000 };
  for (const [name, want] of Object.entries(zs)) {
    const raw = lightTokens[name];
    assert.equal(raw && raw.trim(), `${want}`, `${name} must equal ${want}`);
  }
  const zDecls = [];
  for (const r of stylesRules) for (const d of r.decls) if (d.prop === 'z-index') zDecls.push({ r, d });
  const zTokenUses = zDecls.filter(({ d }) => /var\(--z-/.test(d.value)).length;
  assert.ok(zTokenUses >= 10, `expected z-index tokens to be used, found ${zTokenUses}`);
  for (const { r, d } of zDecls) {
    assert.ok(!/^-\d/.test(d.value.trim()), `negative z-index in ${r.selector}`);
  }
});

test('multi-platform font stacks without unpacked Inter', () => {
  for (const theme of ['light', 'dark']) {
    const text = resolveValue(theme, 'var(--font-text)');
    const code = resolveValue(theme, 'var(--font-code)');
    for (const needle of ['-apple-system', 'BlinkMacSystemFont', '"Segoe UI"', '"PingFang SC"', '"Microsoft YaHei"', 'sans-serif']) {
      assert.ok(text.includes(needle), `${theme} --font-text must include ${needle}`);
    }
    assert.ok(/Noto Sans (SC|CJK)|Source Han Sans/.test(text), `${theme} --font-text must include a Linux CJK fallback`);
    assert.ok(!/"Inter"/i.test(text), `${theme} --font-text must not depend on unpacked Inter`);
    for (const needle of ['"SF Mono"', 'Menlo', 'Consolas', 'monospace']) {
      assert.ok(code.includes(needle), `${theme} --font-code must include ${needle}`);
    }
    assert.ok(/PingFang SC|Microsoft YaHei|Noto/.test(code), `${theme} --font-code must include a CJK fallback`);
  }
});

test('key text meets WCAG AA contrast on every surface including hover/active states', () => {
  const surfaceNames = ['--surface-base', '--surface-raised', '--surface-sunken'];
  const inkNames = ['--ink-primary', '--ink-secondary', '--ink-tertiary', '--ink-caption', '--ink-link'];
  const failures = [];
  for (const theme of ['light', 'dark']) {
    const baseColors = {};
    for (const s of surfaceNames) {
      baseColors[s] = resolvedColor(theme, s);
      if (!baseColors[s]) failures.push(`${theme}: cannot parse ${s}`);
    }
    const hover = resolvedColor(theme, '--surface-hover');
    const active = resolvedColor(theme, '--surface-active');
    if (!hover || !active) failures.push(`${theme}: cannot parse surface hover/active`);
    const surfaces = [];
    for (const s of surfaceNames) {
      surfaces.push({ label: s, color: baseColors[s] });
      if (hover && baseColors[s]) surfaces.push({ label: `${s} + hover`, color: composite(hover, baseColors[s]) });
      if (active && baseColors[s]) surfaces.push({ label: `${s} + active`, color: composite(active, baseColors[s]) });
    }
    for (const ink of inkNames) {
      const fg = resolvedColor(theme, ink);
      if (!fg) { failures.push(`${theme}: cannot parse ${ink}`); continue; }
      for (const surface of surfaces) {
        if (!surface.color) continue;
        const solidFg = fg.a < 1 ? composite(fg, surface.color) : fg;
        const ratio = contrastRatio(solidFg, surface.color);
        if (ratio < 4.5) failures.push(`${theme} ${ink} on ${surface.label}: ${ratio.toFixed(2)} < 4.5`);
      }
    }
    // State foreground/background pairs and state ink on surfaces.
    for (const state of ['success', 'warning', 'error', 'info']) {
      const fg = resolvedColor(theme, `--${state}-fg`);
      const bg = resolvedColor(theme, `--${state}-bg`);
      if (!fg || !bg) { failures.push(`${theme}: cannot parse --${state}-fg/-bg`); continue; }
      const ratio = contrastRatio(fg, bg);
      if (ratio < 4.5) failures.push(`${theme} --${state}-fg on --${state}-bg: ${ratio.toFixed(2)} < 4.5`);
      const ink = resolvedColor(theme, `--${state}`);
      if (!ink) { failures.push(`${theme}: cannot parse --${state}`); continue; }
      for (const surface of surfaces) {
        if (!surface.color) continue;
        const ratio2 = contrastRatio(ink, surface.color);
        if (ratio2 < 4.5) failures.push(`${theme} --${state} on ${surface.label}: ${ratio2.toFixed(2)} < 4.5`);
      }
    }
    const onError = resolvedColor(theme, '--on-error');
    const error = resolvedColor(theme, '--error');
    if (!onError || !error) failures.push(`${theme}: cannot parse --on-error/--error`);
    else if (contrastRatio(onError, error) < 4.5) failures.push(`${theme} --on-error on --error: ${contrastRatio(onError, error).toFixed(2)} < 4.5`);
    const onAccent = resolvedColor(theme, '--on-accent');
    const accent = resolvedColor(theme, '--accent');
    if (!onAccent || !accent) failures.push(`${theme}: cannot parse --on-accent/--accent`);
    else if (contrastRatio(onAccent, accent) < 4.5) failures.push(`${theme} --on-accent on --accent: ${contrastRatio(onAccent, accent).toFixed(2)} < 4.5`);
  }
  assert.equal(failures.length, 0, `contrast failures:\n${failures.join('\n')}`);
});

test('code blocks share one header: language + wrap toggle + copy, no legacy code-banner conflict', () => {
  const declsBroken = stylesRules.filter((r) => (selectorHas(r, ':has(pre .code-banner)') || /(^|[^-\w])\.code-banner\b/.test(r.selector)));
  assert.equal(declsBroken.length, 0, `legacy .code-banner rules must be removed:\n${declsBroken.map((r) => r.selector.slice(0, 90)).join('\n')}`);

  const heads = rulesMatching((r) => selectorHas(r, '.md-code-head'));
  assert.ok(heads.length > 0, '.md-code-head must be styled');
  const hidden = heads.filter((r) => r.decls.some((d) => d.prop === 'display' && d.value === 'none'));
  assert.equal(hidden.length, 0, `.md-code-head must never be hidden:\n${hidden.map((r) => r.selector.slice(0, 90)).join('\n')}`);

  const header = effective('.md-code-block > .md-code-head', 'display');
  assert.equal(header, 'flex', '.md-code-block > .md-code-head must be a flex header row');
  const headRule = rulesMatching((r) => selectorHas(r, '.md-code-block > .md-code-head') && r.decls.some((d) => d.prop === 'display' && d.value === 'flex'));
  assert.ok(headRule.length > 0, 'expected a .md-code-block > .md-code-head rule with display:flex');

  const langRules = rulesMatching((r) => selectorHas(r, '.md-code-lang'));
  assert.ok(langRules.length > 0, '.md-code-lang must be styled so the language is visible');
  assert.ok(langRules.every((r) => !r.decls.some((d) => d.prop === 'display' && d.value === 'none')), '.md-code-lang must not be hidden');

  const wrapBtnSize = effectiveSize('.md-code-head .md-wrap-btn', 'height');
  assert.ok(wrapBtnSize !== null && wrapBtnSize >= 24, `.md-wrap-btn must be at least 24px tall (found ${wrapBtnSize})`);
  const wrapMinWidth = effectiveSize('.md-code-head .md-wrap-btn', 'width');
  assert.ok(wrapMinWidth !== null && wrapMinWidth >= 24, `.md-wrap-btn must be at least 24px wide (found ${wrapMinWidth})`);
  const pressed = rulesMatching((r) => selectorHas(r, '.md-wrap-btn[aria-pressed="true"]'));
  assert.ok(pressed.length > 0, '.md-wrap-btn[aria-pressed="true"] must have an explicit active style');
  assert.ok(pressed.some((r) => r.decls.some((d) => d.prop === 'background') && r.decls.some((d) => d.prop === 'color')), 'pressed wrap button must set background and color');

  const copyBtnSize = effectiveSize('.md-code-head .md-copy-btn', 'height');
  assert.ok(copyBtnSize !== null && copyBtnSize >= 24, `.md-copy-btn must be at least 24px tall (found ${copyBtnSize})`);
  const copyMinWidth = effectiveSize('.md-code-head .md-copy-btn', 'width');
  assert.ok(copyMinWidth !== null && copyMinWidth >= 24, `.md-copy-btn must be at least 24px wide (found ${copyMinWidth})`);
  const copyInHead = rulesMatching((r) => selectorHas(r, '.md-code-head') && selectorHas(r, '.md-copy-btn'));
  assert.ok(copyInHead.length > 0, '.md-code-head .md-copy-btn must be styled');
  const wrapInHead = rulesMatching((r) => selectorHas(r, '.md-code-head') && selectorHas(r, '.md-wrap-btn'));
  assert.ok(wrapInHead.length > 0, '.md-code-head .md-wrap-btn must be styled');

  const wrapPre = rulesMatching((r) => selectorHas(r, 'pre.md-pre.wrap'));
  assert.ok(wrapPre.length > 0, 'pre.md-pre.wrap must have wrapping rules');
  assert.ok(wrapPre.some((r) => r.decls.some((d) => d.prop === 'white-space' && d.value === 'pre-wrap')), 'pre.md-pre.wrap must set white-space: pre-wrap');
  assert.ok(wrapPre.some((r) => r.decls.some((d) => (d.prop === 'overflow-wrap' || d.prop === 'word-break') && /anywhere|break-word/.test(d.value))), 'pre.md-pre.wrap must allow long tokens to break');
  assert.ok(rulesMatching((r) => selectorHas(r, 'pre.md-pre')).length > 0, 'pre.md-pre base rule must exist');

  // MindSpace shares the same component styles.
  const msHead = rulesMatching((r) => selectorHas(r, '.ms-doc-body') && selectorHas(r, '.md-code-head'));
  assert.ok(msHead.length > 0, '.ms-doc-body .md-code-head must be covered');
  const msLang = rulesMatching((r) => selectorHas(r, '.ms-doc-body') && selectorHas(r, '.md-code-lang'));
  assert.ok(msLang.length > 0, '.ms-doc-body .md-code-lang must be covered');
  const msWrap = rulesMatching((r) => selectorHas(r, '.ms-doc-body') && selectorHas(r, '.md-wrap-btn'));
  assert.ok(msWrap.length > 0, '.ms-doc-body .md-wrap-btn must be covered');
  const msCopy = rulesMatching((r) => selectorHas(r, '.ms-doc-body') && selectorHas(r, '.md-copy-btn'));
  assert.ok(msCopy.length > 0, '.ms-doc-body .md-copy-btn must be covered');
  const chatHead = rulesMatching((r) => selectorHas(r, '.message .markdown') && selectorHas(r, '.md-code-head'));
  assert.ok(chatHead.length > 0, 'chat .message .markdown .md-code-head must be covered');
});

test('disabled send button stays visible and meets contrast', () => {
  const bg = effective('.send-button:disabled', 'background');
  const fg = effective('.send-button:disabled', 'color');
  const opacity = effective('.send-button:disabled', 'opacity');
  assert.ok(bg && /var\(--/.test(bg), `.send-button:disabled must set a token background (found ${bg})`);
  assert.ok(fg && /var\(--/.test(fg), `.send-button:disabled must set a token color (found ${fg})`);
  assert.ok(opacity === undefined || parseFloat(opacity) >= 0.5, `.send-button:disabled must not rely on low opacity (found ${opacity})`);
  const bgName = /var\((--[\w-]+)\)/.exec(bg)[1];
  const fgName = /var\((--[\w-]+)\)/.exec(fg)[1];
  for (const theme of ['light', 'dark']) {
    const bgColor = resolvedColor(theme, bgName);
    const fgColor = resolvedColor(theme, fgName);
    assert.ok(bgColor && fgColor, `send disabled tokens must resolve to colors (${theme})`);
    const ratio = contrastRatio(fgColor, bgColor);
    assert.ok(ratio >= 4.5, `${theme}: disabled send contrast ${ratio.toFixed(2)} < 4.5`);
  }
  const sendWidth = effectiveSize('.send-button', 'width');
  const sendHeight = effectiveSize('.send-button', 'height');
  assert.ok(sendWidth >= 24 && sendHeight >= 24, `send button target ${sendWidth}x${sendHeight} < 24px`);
});

test('interactive click targets are at least 24px', () => {
  const targets = [
    '.send-button', '.md-code-head .md-copy-btn', '.md-code-head .md-wrap-btn', '.icon-button', '.composer-round',
    '.pane-tab .tab-close', '.ms-section-action', '.add-tab-menu', '.execution-toggle',
    '.md-anchor-btn', '.bot-quick-row .icon-button',
  ];
  const failures = [];
  for (const sel of targets) {
    const w = effectiveSize(sel, 'width');
    const h = effectiveSize(sel, 'height');
    if (w === null || h === null) { failures.push(`${sel}: missing explicit size (w=${w}, h=${h})`); continue; }
    if (w < 24 || h < 24) failures.push(`${sel}: ${w}x${h} < 24x24`);
  }
  assert.equal(failures.length, 0, failures.join('\n'));
});

test('right panel tab labels cannot overflow', () => {
  const tab = {
    overflow: effective('.pane-tab', 'overflow'),
    textOverflow: effective('.pane-tab', 'text-overflow'),
    whiteSpace: effective('.pane-tab', 'white-space'),
    minWidth: effective('.pane-tab', 'min-width'),
  };
  assert.equal(tab.overflow, 'hidden', `.pane-tab must clip overflow (found ${tab.overflow})`);
  assert.equal(tab.textOverflow, 'ellipsis', `.pane-tab must ellipsize (found ${tab.textOverflow})`);
  assert.equal(tab.whiteSpace, 'nowrap', `.pane-tab must not wrap labels (found ${tab.whiteSpace})`);
  assert.equal(tab.minWidth, '0', `.pane-tab must allow shrinking (found ${tab.minWidth})`);
  const title = {
    overflow: effective('.pane-tab .tab-title', 'overflow'),
    textOverflow: effective('.pane-tab .tab-title', 'text-overflow'),
    minWidth: effective('.pane-tab .tab-title', 'min-width'),
  };
  assert.equal(title.overflow, 'hidden', '.pane-tab .tab-title must clip');
  assert.equal(title.textOverflow, 'ellipsis', '.pane-tab .tab-title must ellipsize');
  assert.equal(title.minWidth, '0', '.pane-tab .tab-title must allow shrinking');
});

test('user bubble no longer overflows by 4px', () => {
  const bad = [];
  for (const r of stylesRules) {
    if (!selectorHas(r, '.message.user')) continue;
    for (const d of r.decls) {
      if (!/^margin(-right|-left|-inline|-inline-start|-inline-end)?$/.test(d.prop)) continue;
      if (/-\s*\d+(?:\.\d+)?px/.test(d.value)) bad.push(`${r.selector.slice(0, 70)} | ${d.prop}: ${d.value}`);
    }
  }
  assert.equal(bad.length, 0, `negative horizontal margin on user messages:\n${bad.join('\n')}`);
  const mr = effective('.message.user .message-actions', 'margin-right');
  assert.ok(mr === undefined || !/-\s*\d/.test(mr), `.message.user .message-actions margin-right must not be negative (found ${mr})`);
  const maxWidth = effective('.message.user .bubble', 'max-width');
  assert.ok(maxWidth && /%|calc/.test(maxWidth), `.message.user .bubble must cap its width (found ${maxWidth})`);
});

test('memory dialog scrolls in chunks inside the modal', () => {
  const card = {
    maxHeight: effective('.memory-dialog .modal-card', 'max-height'),
    display: effective('.memory-dialog .modal-card', 'display'),
    direction: effective('.memory-dialog .modal-card', 'flex-direction'),
    overflow: effective('.memory-dialog .modal-card', 'overflow'),
  };
  assert.ok(card.maxHeight, '.memory-dialog .modal-card needs a max-height');
  assert.equal(card.display, 'flex');
  assert.equal(card.direction, 'column');
  assert.equal(card.overflow, 'hidden', 'modal card must clip so panes scroll internally');
  const body = { minHeight: effective('.memory-body', 'min-height'), flex: effective('.memory-body', 'flex'), overflow: effective('.memory-body', 'overflow') };
  assert.equal(body.minHeight, '0');
  assert.ok(body.flex && body.flex.startsWith('1'), `.memory-body must grow (found flex: ${body.flex})`);
  assert.ok(body.overflow === 'hidden' || body.overflow === 'auto', '.memory-body must constrain scrolling');
  const panes = { minHeight: effective('.memory-panes', 'min-height'), flex: effective('.memory-panes', 'flex'), overflow: effective('.memory-panes', 'overflow') };
  assert.equal(panes.minHeight, '0');
  assert.ok(panes.flex && panes.flex.startsWith('1'), `.memory-panes must grow (found flex: ${panes.flex})`);
  const list = { overflow: effective('.memory-list', 'overflow'), maxHeight: effective('.memory-list', 'max-height'), minHeight: effective('.memory-list', 'min-height') };
  assert.ok(['auto', 'overlay'].includes(list.overflow), `.memory-list must scroll (found ${list.overflow})`);
  assert.ok(list.maxHeight === undefined || list.maxHeight === 'none', `.memory-list must not cap at 52vh (found ${list.maxHeight})`);
  const preview = { minHeight: effective('.memory-preview', 'min-height'), overflow: effective('.memory-preview', 'overflow'), flex: effective('.memory-preview', 'flex') };
  assert.equal(preview.minHeight, '0');
  assert.ok(preview.overflow === 'hidden' || preview.overflow === 'auto', '.memory-preview must constrain its content');
  const content = { overflow: effective('.memory-content', 'overflow'), maxHeight: effective('.memory-content', 'max-height'), minHeight: effective('.memory-content', 'min-height') };
  assert.ok(['auto', 'overlay'].includes(content.overflow), `.memory-content must scroll (found ${content.overflow})`);
  assert.ok(content.maxHeight === undefined || content.maxHeight === 'none', `.memory-content must not cap at 52vh (found ${content.maxHeight})`);
  assert.equal(content.minHeight, '0');
});

test('legacy data-theme local overrides keep working', () => {
  assert.ok(rulesMatching((r) => selectorHas(r, ':root[data-theme="dark"]')).length > 0, 'local dark component overrides must be preserved');
  assert.ok(effective('.message.user .bubble', 'background') !== undefined, 'user bubble local rule preserved');
  const darkBubble = rulesMatching((r) => selectorHas(r, ':root[data-theme="dark"]') && selectorHas(r, '.message.user .bubble'));
  assert.ok(darkBubble.length > 0, 'dark user bubble override preserved');
  assert.ok(rulesMatching((r) => selectorHas(r, '.ms-doc-body')).length > 0, 'MindSpace local styles preserved');
  assert.ok(rulesMatching((r) => selectorHas(r, '.ms-shell')).length > 0, 'MindSpace shell local styles preserved');
});
