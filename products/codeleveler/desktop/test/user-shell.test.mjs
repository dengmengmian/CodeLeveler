import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  applyUserShellEvent,
  classifyUserShell,
  parseUserShellInput,
  USER_SHELL_OUTPUT_CAP,
} from '../src/user-shell.mjs';

test('only a leading exclamation mark starts a user shell command', () => {
  assert.equal(parseUserShellInput('!pwd'), 'pwd');
  assert.equal(parseUserShellInput('  !git status  '), 'git status');
  assert.equal(parseUserShellInput('pwd'), null);
  assert.equal(parseUserShellInput('hello !world'), null);
  assert.equal(parseUserShellInput('!'), null);
  assert.equal(parseUserShellInput('!   '), null);
  assert.equal(parseUserShellInput(undefined), null);
});

test('ordinary commands stay on the pipe path', () => {
  for (const command of [
    'pwd',
    'git status',
    'cargo test',
    'echo "héllo 世界"',
    'ls -la | wc -l',
    'python3 -c "print(1)"',
    'python3 script.py',
    'bash script.sh',
    'bash -c "cargo test"',
    'node build.mjs',
    'git commit -m "message"',
    'git log --oneline',
  ]) {
    assert.equal(classifyUserShell(command), 'plain', command);
  }
});

test('commands that need a terminal are admitted with a PTY', () => {
  for (const command of [
    'sudo -v',
    'sudo id -u',
    'less README.md',
    'vim src/lib.rs',
    'nvim Cargo.toml',
    'top',
    'htop',
    'ssh host',
    'man cargo',
    'watch -n 1 date',
    'python3 -c \'name=input("Name: "); print(name)\'',
    "python3 -c 'import getpass; print(getpass.getpass())'",
    'python3',
    'node',
    'bash',
    'git commit',
    'git rebase -i HEAD~2',
    'git add -p',
  ]) {
    assert.equal(classifyUserShell(command), 'interactive', command);
  }
});

test('environment assignments and sudo prefixes keep the routed program', () => {
  assert.equal(classifyUserShell('FOO=1 less README.md'), 'interactive');
  assert.equal(classifyUserShell('sudo -u root vim /etc/hosts'), 'interactive');
  assert.equal(classifyUserShell('FOO=1 cargo test'), 'plain');
});

test('user shell events build one durable row and bound the live tail', () => {
  let state = { session: { id: 's1', user_shells: [] } };
  state = applyUserShellEvent(state, {
    type: 'user_shell_started',
    execution_id: 'ush-1',
    origin_command_id: 'cmd-1',
    command: 'git status',
    cwd: '/repo',
  });
  assert.deepEqual(state.session.user_shells, [{
    id: 'ush-1',
    origin_command_id: 'cmd-1',
    command: 'git status',
    cwd: '/repo',
    status: 'running',
    elapsed_secs: 0,
    exit_code: null,
    output_tail: '',
    output_truncated: false,
    full_output: null,
  }]);

  state = applyUserShellEvent(state, { type: 'user_shell_output', execution_id: 'ush-1', stream: 'stdout', chunk: 'hello\n' });
  state = applyUserShellEvent(state, { type: 'user_shell_output', execution_id: 'ush-1', stream: 'stderr', chunk: 'warn\n' });
  assert.equal(state.session.user_shells[0].output_tail, 'hello\nwarn\n');

  state = applyUserShellEvent(state, {
    type: 'user_shell_output_replaced',
    execution_id: 'ush-1',
    output_tail: 'tail only\n',
    output_truncated: true,
  });
  assert.equal(state.session.user_shells[0].output_tail, 'tail only\n');
  assert.equal(state.session.user_shells[0].output_truncated, true);

  state = applyUserShellEvent(state, {
    type: 'user_shell_exited',
    execution_id: 'ush-1',
    exit_code: 2,
    duration_ms: 1500,
    status: 'failed',
  });
  const [shell] = state.session.user_shells;
  assert.equal(shell.status, 'failed');
  assert.equal(shell.exit_code, 2);
  assert.equal(shell.elapsed_secs, 1.5);
});

test('a late duplicate start never rewrites the settled row', () => {
  let state = { session: { id: 's1' } };
  state = applyUserShellEvent(state, { type: 'user_shell_started', execution_id: 'ush-1', command: 'pwd', cwd: '/repo' });
  state = applyUserShellEvent(state, { type: 'user_shell_exited', execution_id: 'ush-1', exit_code: 0, duration_ms: 10, status: 'success' });
  state = applyUserShellEvent(state, { type: 'user_shell_started', execution_id: 'ush-1', command: 'pwd', cwd: '/repo' });
  assert.equal(state.session.user_shells[0].status, 'success');
  assert.equal(state.session.user_shells[0].exit_code, 0);
});

test('the live output tail is capped and marked truncated', () => {
  let state = { session: { id: 's1' } };
  state = applyUserShellEvent(state, { type: 'user_shell_started', execution_id: 'ush-1', command: 'yes', cwd: '/repo' });
  state = applyUserShellEvent(state, {
    type: 'user_shell_output',
    execution_id: 'ush-1',
    stream: 'stdout',
    chunk: 'x'.repeat(USER_SHELL_OUTPUT_CAP + 10),
  });
  const [shell] = state.session.user_shells;
  assert.equal(shell.output_tail.length, USER_SHELL_OUTPUT_CAP);
  assert.equal(shell.output_truncated, true);
});

test('snapshot shell rows are preserved and events merge by execution id', () => {
  const historical = {
    id: 'ush-0', command: 'pwd', cwd: '/repo', status: 'success', elapsed_secs: 1, exit_code: 0,
    output_tail: '/repo\n', output_truncated: false, full_output: null,
  };
  let state = { session: { id: 's1', user_shells: [historical] } };
  state = applyUserShellEvent(state, { type: 'user_shell_started', execution_id: 'ush-1', command: 'ls', cwd: '/repo' });
  assert.deepEqual(state.session.user_shells.map(shell => shell.id), ['ush-0', 'ush-1']);
  assert.equal(state.session.user_shells[0].output_tail, '/repo\n');
});
