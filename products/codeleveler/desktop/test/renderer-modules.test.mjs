// Long-lived Node gate for the Desktop renderer split.
// Runs with plain `node --test` from any working directory (for example from
// the desktop package): paths are resolved from renderer-source.mjs and the
// checks use only Node built-ins.
import test from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { desktopRoot, srcRoot } from './renderer-source.mjs';

const entryPath = path.join(srcRoot, 'renderer.mjs');

function parseModule(file) {
  const source = readFileSync(file, 'utf8');
  return { source };
}

function moduleFiles() {
  return readdirSync(srcRoot).filter(name => /^renderer-.+\.mjs$/.test(name)).sort();
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function importedSources(source) {
  return [...source.matchAll(/from\s*'([^']+)'/g)].map(match => match[1]);
}

function importBindings(source, spec) {
  const pattern = new RegExp(`import\\s*\\{([^}]*)\\}\\s*from\\s*'${escapeRegExp(spec)}'`);
  const match = pattern.exec(source);
  if (!match) return [];
  return match[1].split(',').map(part => part.trim()).filter(Boolean).map(part => {
    const [imported, local] = part.split(/\s+as\s+/);
    return { imported: imported.trim(), local: (local ?? imported).trim() };
  });
}

function localBindingNames(source, spec) {
  return importBindings(source, spec).map(binding => binding.local);
}

function stringList(text) {
  return [...text.matchAll(/'([^']+)'/g)].map(match => match[1]);
}

function factoryExport(file, source) {
  const factories = [...source.matchAll(/^export\s+function\s+(create\w+Module)\s*\(\s*deps\s*\)\s*\{/gm)];
  assert.equal(factories.length, 1, `${file} must export one module factory taking deps`);
  const factoryStart = factories[0].index + factories[0][0].length;
  // The factory's exports object is the module's final `return { ... }; }`.
  // Match that return only, so a helper's earlier return object (for example
  // contentFontVariables in renderer-preferences.mjs) is never mistaken for
  // the factory exports.
  let returnMatch = null;
  for (const match of source.matchAll(/^[ \t]*return \{\s*$/gm)) {
    if (match.index > factoryStart) returnMatch = match;
  }
  assert.ok(returnMatch, `${file} factory must return its exports object`);
  const exportsMatch = /^[ \t]*return \{\s*\n([\s\S]*?)\n[ \t]*\};\s*\n\}\s*$/.exec(source.slice(returnMatch.index));
  assert.ok(exportsMatch, `${file} factory exports object must close at the factory end`);
  const body = exportsMatch[1];
  const exported = new Set();
  for (const rawLine of body.split('\n')) {
    const line = rawLine.trim();
    if (!line || line.startsWith('//')) continue;
    const accessor = /^(?:get|set)\s+([A-Za-z_$][\w$]*)\s*\(/.exec(line);
    if (accessor) { exported.add(accessor[1]); continue; }
    const shorthand = /^([A-Za-z_$][\w$]*)\s*,?$/.exec(line);
    if (shorthand) { exported.add(shorthand[1]); continue; }
    const property = /^([A-Za-z_$][\w$]*)\s*:/.exec(line);
    if (property) { exported.add(property[1]); continue; }
    assert.fail(`${file} has an unsupported export entry: ${line}`);
  }
  return { name: factories[0][1], exported };
}

function depsProperties(source, file) {
  const names = new Set();
  for (const match of source.matchAll(/\bdeps\.([A-Za-z_$][\w$]*)/g)) names.add(match[1]);
  assert.doesNotMatch(source, /\bdeps\s*\[/, `${file} must use static deps.name access`);
  assert.doesNotMatch(source, /\bdeps\s*\?\./, `${file} must not use optional deps access`);
  return names;
}

function moduleAssemblies(entrySource, factories) {
  const assemblies = new Map();
  const pattern = /const\s+([A-Za-z_$][\w$]*)\s*=\s*(create\w+Module)\s*\(\s*moduleDeps\(\s*\[([^\]]*)\]\s*\)\s*\);/g;
  for (const match of entrySource.matchAll(pattern)) {
    const [, moduleVar, localFactory, rawDeps] = match;
    const factory = factories.get(localFactory);
    if (!factory) continue;
    assert.ok(!assemblies.has(factory.file), `${factory.file} is assembled more than once`);
    const leftovers = rawDeps.replace(/'[^']*'/g, '').replace(/[\s,]/g, '');
    assert.equal(leftovers, '', `${factory.file} moduleDeps must contain only string literals`);
    assemblies.set(factory.file, {
      file: factory.file,
      imported: factory.imported,
      factory: localFactory,
      deps: stringList(rawDeps),
      moduleVar,
    });
  }
  return assemblies;
}

function moduleRegistrations(entrySource) {
  const core = new Set();
  const byModuleVar = new Map();
  const pattern = /for\s*\(const\s+name\s+of\s+\[([^\]]*)\]\)\s*moduleOwners\[name\]\s*=\s*([A-Za-z_$][\w$]*);/g;
  for (const match of entrySource.matchAll(pattern)) {
    const names = stringList(match[1]);
    if (match[2] === 'coreApi') {
      for (const name of names) core.add(name);
    } else {
      const registered = byModuleVar.get(match[2]) ?? new Set();
      for (const name of names) registered.add(name);
      byModuleVar.set(match[2], registered);
    }
  }
  return { core, byModuleVar };
}

function coreApiKeys(entrySource) {
  const start = entrySource.indexOf('const coreApi = {');
  assert.ok(start >= 0, 'coreApi declaration not found in the entry');
  const end = entrySource.indexOf('\n};', start);
  assert.ok(end > start, 'coreApi object is not closed');
  const body = entrySource.slice(start, end);
  const keys = new Set();
  for (const match of body.matchAll(/^\s*(?:get|set)\s+([A-Za-z_$][\w$]*)\s*\(/gm)) keys.add(match[1]);
  for (const match of body.matchAll(/^\s*([A-Za-z_$][\w$]*)\s*:/gm)) keys.add(match[1]);
  return keys;
}

test('renderer entry stays a small assembly and boot module', () => {
  const { source } = parseModule(entryPath);
  const lines = source.split('\n').length;
  assert.ok(lines < 2000, `renderer.mjs has ${lines} lines, expected < 2000`);
  assert.ok(source.includes('sideMode'), 'entry still owns startup');
});

test('renderer split produces real feature modules that entry uses', () => {
  const files = moduleFiles();
  assert.ok(files.length >= 2, `expected at least 2 renderer modules, found ${files.length}`);
  const { source: entrySource } = parseModule(entryPath);
  for (const file of files) {
    const spec = `./${file}`;
    const imported = importedSources(entrySource).filter(value => value === spec).length;
    assert.ok(imported >= 1, `entry does not import ${spec}`);
    const bindings = localBindingNames(entrySource, spec);
    assert.ok(bindings.length >= 1, `${spec} import has no bindings`);
    const used = bindings.some(name => new RegExp(`\\b${escapeRegExp(name)}\\s*\\(`).test(entrySource));
    assert.ok(used, `entry imports ${bindings.join(', ')} from ${spec} but never calls it`);
    const { source } = parseModule(path.join(srcRoot, file));
    const exports = source.match(/^export\s+(?:function|const|let|var|class)\s+/gm) ?? [];
    assert.ok(exports.length >= 1, `${file} exports no named declarations`);
    assert.ok(!/\beval\s*\(/.test(source), `${file} must not use eval`);
    assert.ok(!/\bnew\s+Function\b/.test(source), `${file} must not use new Function`);
    assert.ok(!/\bnew\s+Proxy\b/.test(source), `${file} must not use Proxy`);
    assert.ok(!/\bwindow\.[A-Za-z_$][\w$]*\s*=/.test(source), `${file} must not pollute globals`);
    assert.ok(entrySource.includes(file), 'entry must reference each module asset');
  }
});

test('renderer module import graph is acyclic', () => {
  const nodes = new Map();
  for (const file of ['renderer.mjs', ...moduleFiles()]) {
    const { source } = parseModule(path.join(srcRoot, file));
    const edges = [...source.matchAll(/from\s*'\.\/(renderer(?:-[^']+)?\.mjs)'/g)].map(match => match[1]);
    nodes.set(file, edges);
  }
  const visiting = new Set();
  const visited = new Set();
  const visit = (file, trail) => {
    if (visiting.has(file)) assert.fail(`import cycle: ${[...trail, file].join(' -> ')}`);
    if (visited.has(file)) return;
    visiting.add(file);
    for (const next of nodes.get(file) ?? []) {
      assert.ok(nodes.has(next), `${file} imports missing module ${next}`);
      visit(next, [...trail, file]);
    }
    visiting.delete(file);
    visited.add(file);
  };
  for (const file of nodes.keys()) visit(file, []);
});

test('every renderer module asset and eslint scope is covered', () => {
  const files = moduleFiles();
  assert.ok(files.length >= 2, 'expected generated modules');
  const main = readFileSync(path.join(srcRoot, 'main.cjs'), 'utf8');
  const assetsMatch = /const assets=new Set\(\[([^\]]*)\]\)/.exec(main);
  assert.ok(assetsMatch, 'main.cjs asset whitelist not found');
  const assets = new Set([...assetsMatch[1].matchAll(/'([^']+)'/g)].map(match => match[1]));
  assert.ok(assets.has('renderer.mjs'), 'asset whitelist lost renderer.mjs');
  for (const file of files) {
    assert.ok(assets.has(file), `main.cjs asset whitelist misses ${file}`);
  }
  const eslint = readFileSync(path.join(desktopRoot, 'eslint.config.mjs'), 'utf8');
  const browserScope = /files:\s*\[([^\]]*'src\/renderer\.mjs'[^\]]*)\]/.exec(eslint);
  assert.ok(browserScope, 'eslint browser globals scope for src/renderer.mjs not found');
  const scoped = new Set([...browserScope[1].matchAll(/'([^']+)'/g)].map(match => match[1]));
  assert.ok(scoped.has('src/renderer.mjs'), 'eslint scope lost src/renderer.mjs');
  for (const file of files) {
    assert.ok(scoped.has(`src/${file}`), `eslint browser globals scope misses src/${file}`);
  }
  assert.ok(existsSync(entryPath), 'renderer entry must exist');
});

test('entry assembles every module with its declared dependencies and registers its exports', () => {
  const files = moduleFiles();
  const { source: entrySource } = parseModule(entryPath);
  const factories = new Map();
  for (const file of files) {
    const bindings = importBindings(entrySource, `./${file}`);
    assert.equal(bindings.length, 1, `entry must import one factory from ./${file}`);
    factories.set(bindings[0].local, { file, imported: bindings[0].imported });
  }
  const assemblies = moduleAssemblies(entrySource, factories);
  const { core, byModuleVar } = moduleRegistrations(entrySource);
  const coreKeys = coreApiKeys(entrySource);
  for (const name of core) {
    assert.ok(coreKeys.has(name), `coreApi registration lists unknown core export ${name}`);
  }
  const providers = new Set(core);
  const moduleDetails = new Map();
  for (const file of files) {
    const { source } = parseModule(path.join(srcRoot, file));
    const factory = factoryExport(file, source);
    moduleDetails.set(file, { source, factory });
    for (const key of factory.exported) providers.add(key);
  }
  for (const file of files) {
    const assembly = assemblies.get(file);
    assert.ok(assembly, `${file} factory is never assembled by the entry`);
    assert.equal(assembly.imported, moduleDetails.get(file).factory.name,
      `${file} factory import binding must name the exported factory`);
    const registered = byModuleVar.get(assembly.moduleVar);
    assert.ok(registered, `${file} exports are never registered in moduleOwners`);
    const { source, factory } = moduleDetails.get(file);
    for (const key of factory.exported) {
      assert.ok(registered.has(key), `${file} exported ${key} is not registered in moduleOwners`);
    }
    for (const key of registered) {
      assert.ok(factory.exported.has(key), `${file} registers ${key} but does not export it`);
    }
    const injected = new Set(assembly.deps);
    const used = depsProperties(source, file);
    for (const name of used) {
      assert.ok(injected.has(name), `${file} reads deps.${name} but the entry never injects it`);
    }
    for (const name of injected) {
      assert.ok(providers.has(name), `${file} dependency ${name} has no registered provider`);
    }
  }
  for (const file of files) {
    assert.ok(assemblies.has(file), `${file} is not assembled by the entry`);
  }
  for (const factory of factories.values()) {
    assert.ok(files.includes(factory.file), `entry imports missing renderer module ${factory.file}`);
  }
});
