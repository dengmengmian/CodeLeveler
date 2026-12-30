// Shared source reader for the Desktop renderer tests.
//
// The entry keeps dependency assembly and startup; feature sections live in
// the renderer-*.mjs modules it actually imports. Tests read both through
// import.meta.url paths so they work from any working directory and can tell
// which source owns a function instead of concatenating every module.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ENTRY = 'renderer.mjs';

export const srcRoot = path.resolve(fileURLToPath(new URL('../src', import.meta.url)));
export const desktopRoot = path.resolve(fileURLToPath(new URL('..', import.meta.url)));

export function readSrc(relativePath) {
  return readFileSync(path.join(srcRoot, relativePath), 'utf8');
}

const entrySource = readSrc(ENTRY);
const rendererSources = new Map([[ENTRY, entrySource]]);
const queue = [ENTRY];
while (queue.length) {
  const file = queue.shift();
  const source = rendererSources.get(file);
  const dir = path.posix.dirname(file);
  for (const [, spec] of source.matchAll(/from\s*['"]\.\/([^'"]+\.mjs)['"]/g)) {
    const name = path.posix.join(dir, spec);
    if (!/^renderer-[^/]+\.mjs$/.test(name) || rendererSources.has(name)) continue;
    rendererSources.set(name, readSrc(name));
    queue.push(name);
  }
}

export { entrySource, rendererSources };

// Entry plus every renderer feature module actually imported by the entry.
export const rendererSource = [...rendererSources.values()].join('\n');

export function moduleSource(name) {
  return rendererSources.get(name);
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function extractFunction(source, name) {
  const declaration = new RegExp(`(?:^|\\n)(?:async\\s+)?function\\s+${escapeRegExp(name)}\\s*\\(`).exec(source);
  if (!declaration) return null;
  const start = declaration.index + (declaration[0].startsWith('\n') ? 1 : 0);
  const rest = source.slice(start);
  const closeMatch = /\n\}/.exec(rest);
  const firstLineEnd = rest.indexOf('\n');
  const nextMatch = firstLineEnd >= 0
    ? /\n(?:async\s+)?function\s+[A-Za-z_$]/.exec(rest.slice(firstLineEnd))
    : null;
  const nextIndex = nextMatch ? firstLineEnd + nextMatch.index : Infinity;
  let end = closeMatch ? closeMatch.index + 2 : rest.length;
  if (nextIndex < end) end = nextIndex;
  return rest.slice(0, end);
}

export function functionSource(name) {
  for (const source of rendererSources.values()) {
    const fn = extractFunction(source, name);
    if (fn) return fn;
  }
  return null;
}

// The dependency list the entry injects into a module factory, e.g.
// createRightbarModule(moduleDeps([...])).
export function moduleDepsFor(factoryName) {
  const match = new RegExp(
    `${escapeRegExp(factoryName)}\\s*\\(\\s*moduleDeps\\(\\s*\\[([\\s\\S]*?)\\]\\s*\\)\\s*\\)`,
  ).exec(entrySource);
  if (!match) return null;
  return [...match[1].matchAll(/'([^']+)'/g)].map(item => item[1]);
}
