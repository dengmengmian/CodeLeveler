// The desktop renderer is served through a protocol allowlist. A local module
// missing from that list makes the whole UI blank, so the list is checked
// against the renderer's real import graph instead of being maintained by hand.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { entrySource, readSrc } from './renderer-source.mjs';

test('every local module imported by the renderer is served by the desktop protocol', () => {
  const main = readSrc('main.cjs');
  const allowlist = /const assets=new Set\(\[([^\]]*)\]\)/.exec(main);
  assert.ok(allowlist, 'desktop asset allowlist not found');
  const assets = new Set([...allowlist[1].matchAll(/'([^']+)'/g)].map(match => match[1]));
  assert.ok(assets.has('renderer.mjs'), 'renderer.mjs must be in the desktop asset allowlist');
  const dependencies = new Set();
  const queue = [['renderer.mjs', entrySource]];
  while (queue.length) {
    const [name, source] = queue.shift();
    for (const [, child] of source.matchAll(/from '\.\/([^']+\.mjs)'/g)) {
      const dependency = path.posix.join(path.posix.dirname(name), child);
      if (dependencies.has(dependency)) continue;
      dependencies.add(dependency);
      assert.ok(assets.has(dependency), `${dependency} must be in the desktop asset allowlist`);
      // Real resources must exist; every local import is traversed recursively.
      queue.push([dependency, readSrc(dependency)]);
    }
  }
  // schedules.mjs moved behind the renderer feature modules; it is still part
  // of the served graph and must stay allowlisted.
  assert.ok(dependencies.has('schedules.mjs'), 'renderer import graph must reach schedules.mjs');
});
