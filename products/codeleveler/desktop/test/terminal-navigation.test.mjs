import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Terminal } from '../node_modules/@xterm/xterm/lib/xterm.mjs';
import { terminalLinks } from '../src/terminal-navigation.mjs';

async function render(t, source, cols = 80) {
  const term = new Terminal({ cols, rows: 12 });
  t.after(() => term.dispose());
  await new Promise(done => term.write(source, done));
  const calls = [];
  const links = row => terminalLinks(term, row, (...args) => calls.push(['file', ...args]), url => calls.push(['url', url]));
  return { links, calls };
}

test('terminal links follow wrapped rows, CJK cells, combining marks and wide glyph padding', async t => {
  const { links, calls } = await render(t, '报错 e\u0301 src/源码.ts:12:3', 12);
  const [link] = links(2);
  assert.equal(link.text, 'src/源码.ts:12:3');
  assert.deepEqual(link.range, { start: { x: 8, y: 1 }, end: { x: 12, y: 2 } });
  assert.deepEqual(links(1)[0].range, link.range);
  assert.deepEqual(links(3), []);
  link.activate({ button: 0 });
  link.activate({ button: 2, metaKey: true });
  assert.equal(calls.length, 0);
  link.activate({ button: 0, metaKey: true });
  assert.deepEqual(calls, [['file', 'src/源码.ts', 12, 3]]);
});

test('terminal links preserve file locations and URL fragments, dropping surrounding punctuation', async t => {
  const { links, calls } = await render(t, 'at (./src/foo.js:21:7) "资料/文 档.md#L4" C:\\work\\code.rs:3\r\nhttps://example.com/src/file.rs?q=42#L5. README.md');
  for (const link of [...links(1), ...links(2)]) link.activate({ button: 0, ctrlKey: true });
  assert.deepEqual(calls, [
    ['file', './src/foo.js', 21, 7], ['file', '资料/文 档.md', 4, undefined],
    ['file', 'C:\\work\\code.rs', 3, undefined], ['url', 'https://example.com/src/file.rs?q=42#L5'],
    ['file', 'README.md', undefined, undefined],
  ]);
});

test('terminal links ignore non-web schemes, malformed coordinates and unrelated lines', async t => {
  const { links } = await render(t, 'file:///foo.ts ftp://site/path.md 42.42 debug.log:0 fake.rs:12:0\r\nplain');
  assert.deepEqual(links(1), []);
  assert.deepEqual(links(2), []);
  assert.deepEqual(links(40), []);
});

test('concealed link text is not actionable', async t => {
  const { links } = await render(t, 'https://example.com/\x1b[8mhidden\x1b[0m');
  assert.deepEqual(links(1), []);
});
