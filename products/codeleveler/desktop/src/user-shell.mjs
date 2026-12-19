// User shell (`!command`) product rules shared by the composer, the renderer
// and its tests. The Runtime remains the execution authority; this module only
// decides how the Desktop presents a command and folds the Runtime's own
// events into the transcript projection.

/** The live tail the Desktop keeps in memory. The Runtime's capture is exact
 * and remains the authority for full output; this bound only protects paint. */
export const USER_SHELL_OUTPUT_CAP = 1024 * 1024;

/** A leading `!` is the user-shell mode marker. Whitespace after it is not a
 * command; the caller keeps the draft and explains. */
export function parseUserShellInput(value) {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  if (!trimmed.startsWith('!')) return null;
  const command = trimmed.slice(1).trim();
  return command || null;
}

const ALWAYS_INTERACTIVE = new Set([
  'sudo', 'su', 'doas', 'login', 'passwd', 'newgrp',
  'vim', 'vi', 'nvim', 'view', 'vimdiff', 'nano', 'pico', 'emacs',
  'less', 'more', 'most', 'top', 'htop', 'btop', 'atop', 'iotop',
  'ssh', 'mosh', 'telnet', 'ftp', 'sftp',
  'man', 'info', 'watch', 'fzf',
  'tmux', 'screen', 'ncdu',
  'read', 'select',
]);
const EDITORS = new Set(['vim', 'vi', 'nvim', 'view', 'vimdiff', 'nano', 'pico', 'emacs']);
const DATABASES = new Set(['psql', 'mysql', 'sqlite3', 'redis-cli', 'mongosh', 'mongo']);
const INTERPRETERS = new Set([
  'python', 'python2', 'python3', 'pypy', 'pypy3', 'ipython',
  'ruby', 'irb', 'node', 'nodejs', 'php', 'perl', 'lua', 'julia', 'R',
]);
const SHELLS = new Set(['bash', 'sh', 'zsh', 'fish', 'dash', 'ksh']);

/** Split a command line just far enough to name its program and arguments.
 * Quotes are honoured for grouping; this is a routing hint, never execution. */
function tokens(command) {
  const found = [];
  let current = '';
  let quote = null;
  let escaped = false;
  for (const char of command) {
    if (escaped) { current += char; escaped = false; continue; }
    if (char === '\\') { escaped = true; continue; }
    if (quote) {
      if (char === quote) quote = null;
      else current += char;
      continue;
    }
    if (char === '"' || char === "'") { quote = char; continue; }
    if (/\s/.test(char)) {
      if (current) { found.push(current); current = ''; }
      continue;
    }
    current += char;
  }
  if (current) found.push(current);
  return found;
}

const basename = value => String(value ?? '').split(/[\\/]/).pop();
const assignment = token => /^[A-Za-z_][A-Za-z0-9_]*=/.test(token);

/** `interactive` means the Runtime must own a PTY for this command. A wrong
 * `plain` answer is recoverable from the row's explicit "在终端中运行" action;
 * it is never guessed from command output. */
export function classifyUserShell(command) {
  const parts = tokens(String(command ?? ''));
  let index = 0;
  while (index < parts.length && (assignment(parts[index]) || parts[index] === 'env')) index += 1;
  if (index >= parts.length) return 'plain';
  const program = basename(parts[index]);
  const args = parts.slice(index + 1);
  const lower = parts.join(' ').toLowerCase();

  if (EDITORS.has(program) || ALWAYS_INTERACTIVE.has(program)) return 'interactive';
  if (DATABASES.has(program)) return args.some(arg => ['-c', '--command', '-e', '--execute'].includes(arg)) ? 'plain' : 'interactive';
  if (program === 'git') return gitInteractive(args) ? 'interactive' : 'plain';
  if (program === 'docker' || program === 'podman') {
    const run = args.indexOf('run');
    if (run >= 0 && args.slice(run + 1).some(arg => /^-([a-z]*i[a-z]*t?[a-z]*|it|ti)$/.test(arg) || ['--interactive', '--tty'].includes(arg))) return 'interactive';
    if (args.some(arg => ['exec', 'attach'].includes(arg) && args.includes('-it'))) return 'interactive';
    return 'plain';
  }
  if (INTERPRETERS.has(program)) return interpreterInteractive(program, args, lower) ? 'interactive' : 'plain';
  if (SHELLS.has(program)) return shellInteractive(args) ? 'interactive' : 'plain';
  return 'plain';
}

function gitInteractive(args) {
  const sub = args.find(arg => !arg.startsWith('-'));
  if (!sub) return false;
  if (sub === 'commit') {
    return !args.some(arg => ['-m', '--message', '-F', '--file', '--no-edit', '--fixup'].some(flag => arg === flag || arg.startsWith(`${flag}=`)));
  }
  if (sub === 'rebase') return args.some(arg => ['-i', '--interactive'].includes(arg));
  if (sub === 'add') return args.some(arg => ['-p', '--patch', '-i', '--interactive'].includes(arg));
  if (sub === 'config' || sub === 'tag') return args.some(arg => ['-e', '--edit'].includes(arg)) || (sub === 'tag' && args.some(arg => ['-a', '-s', '--annotate', '--sign'].includes(arg)) && !args.some(arg => ['-m', '--message'].includes(arg)));
  if (['mergetool', 'difftool'].includes(sub)) return true;
  return false;
}

function interpreterInteractive(program, args, lower) {
  if (['ipython', 'irb'].includes(program)) return true;
  if (args.some(arg => ['-i', '--interactive'].includes(arg))) return true;
  if (/(^|[^\w])input\s*\(|getpass|raw_input\s*\(|readline(?:\.createInterface)?\s*\(|process\.stdin/.test(lower)) return true;
  // A REPL: no script, expression or module argument to consume.
  const consumed = args.some(arg => !arg.startsWith('-') || ['-c', '-e', '-m', '-'].some(flag => arg === flag));
  if (args.length === 0) return true;
  if (args.length === 1 && ['-'].includes(args[0])) return true;
  return !consumed;
}

function shellInteractive(args) {
  if (args.some(arg => ['-i', '--interactive'].includes(arg))) return true;
  if (args.length === 0) return true;
  // `bash -l`, `zsh -l` start an interactive login shell; `-c` or a script
  // path is the non-interactive form.
  if (args.every(arg => ['-l', '--login'].includes(arg))) return true;
  return false;
}

const has = (value, key) => Object.hasOwn(value, key);

function mergeShell(shell, patch) {
  return { ...shell, ...patch };
}

/** Fold one Runtime user-shell event into the transcript projection. The
 * snapshot's own row list is preserved; events add or update by execution id. */
export function applyUserShellEvent(state, event) {
  const type = event?.type;
  if (!['user_shell_started', 'user_shell_backgrounded', 'user_shell_output', 'user_shell_output_replaced', 'user_shell_capture_ready', 'user_shell_exited'].includes(type)) {
    return state;
  }
  const id = String(event.execution_id ?? '');
  if (!id) return state;
  const shells = [...(state.session?.user_shells ?? [])];
  const index = shells.findIndex(shell => shell.id === id);
  const existing = index >= 0 ? shells[index] : null;

  if (type === 'user_shell_started') {
    if (existing && existing.status !== 'running') return state;
    const next = existing ?? {
      id,
      origin_command_id: undefined,
      command: '',
      cwd: '',
      status: 'running',
      elapsed_secs: 0,
      exit_code: null,
      output_tail: '',
      output_truncated: false,
      full_output: null,
    };
    const merged = mergeShell(next, {
      command: event.command ?? next.command,
      cwd: event.cwd ?? next.cwd,
      status: 'running',
      ...(event.origin_command_id ? { origin_command_id: event.origin_command_id } : {}),
    });
    if (index >= 0) shells[index] = merged; else shells.push(merged);
  } else if (!existing) {
    // Output, captures and terminals for an execution whose start this client
    // never saw are not a transcript row: the reconnect snapshot is the
    // authority for the execution's identity and bounded tail.
    return state;
  } else if (type === 'user_shell_backgrounded') {
    shells[index] = mergeShell(existing, { status: 'background', task_id: event.task_id });
  } else if (type === 'user_shell_output') {
    if (existing.status !== 'running') return state;
    const chunk = String(event.chunk ?? '');
    if (!chunk) return state;
    let tail = `${existing.output_tail ?? ''}${chunk}`;
    let truncated = existing.output_truncated === true;
    if (tail.length > USER_SHELL_OUTPUT_CAP) {
      tail = tail.slice(-USER_SHELL_OUTPUT_CAP);
      truncated = true;
    }
    shells[index] = mergeShell(existing, { output_tail: tail, output_truncated: truncated });
  } else if (type === 'user_shell_output_replaced') {
    shells[index] = mergeShell(existing, {
      output_tail: String(event.output_tail ?? ''),
      output_truncated: event.output_truncated === true,
    });
  } else if (type === 'user_shell_capture_ready') {
    shells[index] = mergeShell(existing, { full_output: event.directory ?? existing.full_output ?? null });
  } else if (type === 'user_shell_exited') {
    shells[index] = mergeShell(existing, {
      status: event.status ?? 'unknown',
      exit_code: event.exit_code ?? null,
      elapsed_secs: Number.isFinite(event.duration_ms) ? event.duration_ms / 1000 : existing.elapsed_secs,
    });
  } else {
    return state;
  }
  return { ...state, session: { ...state.session, user_shells: shells } };
}
