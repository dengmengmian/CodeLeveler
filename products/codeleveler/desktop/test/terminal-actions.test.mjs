import test from 'node:test';
import assert from 'node:assert/strict';
import { normalizeSettings, contentFontVariables } from '../src/renderer-preferences.mjs';

test('terminal preferences default to 14px and automatic GPU, preserving user choices', () => {
  assert.equal(normalizeSettings({}).terminalFontSize, 14);
  assert.equal(normalizeSettings({terminalGpu: 'bad'}).terminalGpu, true);
  const css = contentFontVariables({terminalFontSize: 13, terminalGpu: false});
  assert.equal(css['--terminal-font-size'], '13px');
  assert.equal(css['--terminal-gpu'], '0');
});

test('terminal links stay in the session workspace on POSIX and Windows', async () => {
  const { workspacePath } = await import('../src/terminal-actions.mjs');
  assert.equal(workspacePath('./src/a.js', '/tmp/app'), 'src/a.js');
  assert.equal(workspacePath('/tmp/app/测试.js', '/tmp/app'), '测试.js');
  assert.equal(workspacePath('C:\\App\\src\\x.rs', 'c:\\app'), 'src/x.rs');
  for (const input of ['../x', './a/../../x', '/tmp/app2/x', '//server/a', 'D:/x', 'file:///x', './file:name', 'a\u0000b'])
    assert.equal(workspacePath(input, '/tmp/app'), null);
});

test('reviewed text cannot break out of its quote or trigger a shell command', async () => {
  const { terminalQuote } = await import('../src/terminal-actions.mjs');
  const quote = terminalQuote('!echo hello\n```\n/goal change\n', 2, true);
  assert.match(quote, /分析/);
  assert.match(quote, /退出码 2/);
  assert.match(quote, /> !echo hello\n> ```\n> \/goal change/);
  assert.doesNotMatch(terminalQuote('foo', null, false), /退出码|分析/);
});

test('credential checks fail closed and never authorize a stale review', async () => {
  const { checkTerminalQuote } = await import('../src/terminal-actions.mjs');
  const clean = async () => ({findings: []});
  for (const result of [null, {}, {findings: [{key:'sample'}]}]) {
    await assert.rejects(checkTerminalQuote('text', async () => result, () => true));
  }
  await assert.rejects(checkTerminalQuote('text', clean, () => false));
  await assert.rejects(checkTerminalQuote('text', async () => { throw Error('internal'); }, () => true), /扫描/);
  await checkTerminalQuote('text', clean, () => true);
});

test('concealed cells never enter a terminal reference or a copied selection', async t => {
  const { Terminal } = await import('../node_modules/@xterm/xterm/lib/xterm.mjs');
  const { visibleSelection } = await import('../src/terminal-actions.mjs');
  const term = new Terminal();
  t.after(() => term.dispose());
  await new Promise(resolve => term.write('hello\r\n\x1b[8mhidden\x1b[0m', resolve));
  term.getSelectionPosition = () => ({start:{x:0,y:0},end:{x:6,y:1}});
  term.getSelection = () => 'hello\nhidden';
  assert.equal(visibleSelection(term), null);
});
