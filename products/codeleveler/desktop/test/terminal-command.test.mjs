import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { Terminal } from '../node_modules/@xterm/xterm/lib/xterm.mjs';
import { installCommandTracker, shellIntegration } from '../src/terminal-command.mjs';

function fixture(t) {
  const term = new Terminal({ cols: 12, rows: 4, scrollback: 8, allowProposedApi: true });
  const events = [];
  const tracker = installCommandTracker(term, () => events.push(tracker.status()));
  t.after(() => { tracker.dispose(); term.dispose(); });
  return { term, tracker, events, write: data => new Promise(resolve => term.write(data, resolve)) };
}
const osc = (data, id = 133) => `\x1b]${id};${data}\x07`;

test('xterm tracks split OSC and reads only the rendered command output on demand', async t => {
  const { tracker, events, term, write } = fixture(t);
  await write('> secret\r\n\x1b]133;');
  await write('C\x07\x1b[31m错误: file name\x1b[0m\r\nno newline');
  assert.equal(tracker.latest(), null);
  assert.equal(tracker.status().running, true);
  await write(osc('D;7') + '$ ');
  assert.equal(events.length, 2);
  assert.equal(events[1].exitCode, 7);
  assert.deepEqual(tracker.latest(), { output: '错误: file name\nno newline', exitCode: 7 });
  await write('\r\n' + osc('E;not a trusted command', 633) + osc('C', 633) + 'ok\r\n' + osc('D', 633) + '> ');
  assert.deepEqual(tracker.latest(), { output: 'ok', exitCode: null });
  assert.equal(term.markers.length, 2);
  tracker.dispose();
  await write(osc('C') + 'other' + osc('D;0'));
  assert.equal(term.markers.length, 0);
  assert.equal(tracker.status(), null);
});

test('never infer a command from a prompt, stale marker, different protocol or missing end', async t => {
  const { tracker, write, term } = fixture(t);
  await write('➜ git:(main) ls\r\nx\r\n' + osc('D;1'));
  assert.equal(tracker.status(), null);
  await write(osc('C') + 'first' + osc('D;0', 633));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + 'discard' + osc('A') + 'prompt' + osc('D;0'));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + 'drop\r\n'.repeat(20) + osc('D;1'));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + 'normal\r\n' + osc('D;0'));
  assert.equal(tracker.latest().exitCode, 0);
  await write('background\r\n'.repeat(20));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + 'clear' + osc('D;0'));
  tracker.reset();
  assert.equal(tracker.latest(), null);
  assert.equal(term.markers.length, 0);
});

test('do not offer full-screen, interactive or concealed text as command output', async t => {
  const { tracker, term, write } = fixture(t);
  await write(osc('C') + 'input: ');
  term.input('user response');
  await write('user response\r\n' + osc('D;2'));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + '\x1b[?1049hfull-screen\x1b[?1049l' + osc('D;0'));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + '\x1b[8mhidden\x1b[0m\r\n' + osc('D;0'));
  assert.equal(tracker.latest(), null);
  await write(osc('C') + 'partial' + osc('D;0'));
  term.resize(6, 4);
  assert.equal(tracker.latest(), null);
});

test('integration supports only known shell names, and never supplies an Enter key', () => {
  assert.equal(shellIntegration('fish'), null);
  assert.equal(shellIntegration('zsh; printf bad'), null);
  for (const shell of ['zsh', 'bash']) {
    assert.doesNotMatch(shellIntegration(shell), /[\r\n\x00-\x1f]/);
    assert.equal(shellIntegration('/bin/' + shell), shellIntegration(shell));
  }
});

for (const shell of ['zsh', 'bash']) {
  test(`${shell} hooks emit boundaries, preserve prompt hooks and report the real exit status`,
    { skip: !existsSync('/bin/' + shell) }, () => {
      const isZsh = shell === 'zsh';
      const setup = isZsh
        ? 'unsetopt prompt_sp; old_hook() { printf "old:%d" "$?"; }; precmd_functions=(old_hook)'
        : `PROMPT_COMMAND='printf "old:%d" "$?"'`;
      const result = spawnSync('/bin/' + shell, isZsh ? ['-if'] : ['--norc', '--noprofile', '--noediting', '-i'], {
        input: ['exec 2>&1', setup, shellIntegration(shell), 'false', 'echo "$?"', 'exit 0', ''].join('\n'),
        env: { TERM: 'dumb', HOME: '/var/empty', HISTFILE: '/dev/null', BASH_SILENCE_DEPRECATION_WARNING: '1' },
        encoding: 'utf8', timeout: 5000,
      });
      assert.equal(result.status, 0, result.stderr);
      assert.ok(result.stdout.includes(osc('D;1')), JSON.stringify(result.stdout));
      assert.ok(result.stdout.includes('old:1'), JSON.stringify(result.stdout));
      assert.ok(result.stdout.includes(osc('C') + '1\n'), JSON.stringify(result.stdout));
    });
}

test('zsh closes partial output before its end-of-line marker, including after repeated setup',
  { skip: !existsSync('/bin/zsh') }, () => {
    const result = spawnSync('/bin/zsh', ['-if'], {
      input: ['exec 2>&1', 'PROMPT_EOL_MARK=custom', shellIntegration('zsh'), shellIntegration('zsh'), 'printf partial', 'exit 0', ''].join('\n'),
      env: { TERM: 'xterm-256color', HOME: '/var/empty', HISTFILE: '/dev/null', COLUMNS: '80' },
      encoding: 'utf8', timeout: 5000,
    });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(result.stdout.includes(osc('C') + 'partial' + osc('D;0') + 'custom'), JSON.stringify(result.stdout));
  });

test('bash setup works with nounset and preserves a pre-existing DEBUG handler',
  { skip: !existsSync('/bin/bash') }, () => {
    const run = setup => spawnSync('/bin/bash', ['--norc', '--noprofile', '--noediting', '-i'], {
      input: ['exec 2>&1', setup, shellIntegration('bash'), 'trap -p DEBUG', 'echo ok', 'exit 0', ''].join('\n'),
      env: { TERM: 'dumb', HOME: '/var/empty', HISTFILE: '/dev/null', BASH_SILENCE_DEPRECATION_WARNING: '1' },
      encoding: 'utf8', timeout: 5000,
    });
    assert.match(run("trap ':' DEBUG").stdout, /trap -- ':' DEBUG/);
    const result = run('set -u');
    assert.ok(!(result.stdout + result.stderr).includes('unbound variable'));
    assert.ok(result.stdout.includes(osc('C') + 'ok\n'));
  });
