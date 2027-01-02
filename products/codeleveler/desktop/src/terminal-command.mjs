// OSC is untrusted display metadata. Never parse the command text (633 E),
// replay it, or keep a second transcript outside xterm's own scrollback.
export function installCommandTracker(term, onChange = () => {}) {
  let current = null;
  function clear() {
    const previous = current;
    current = null;
    previous?.start.dispose();
    previous?.end?.dispose();
  }
  function reset() {
    if (!current) return;
    clear();
    onChange();
  }
  function invalidate() {
    if (!current || current.invalid) return;
    current.invalid = true;
    onChange();
  }
  function status() {
    return current && {
      running: !current.end, exitCode: current.exitCode,
      available: Boolean(current.end && !current.invalid && !current.start.isDisposed && !current.end.isDisposed),
    };
  }
  function handle(protocol, data) {
    if (term.buffer.active.type !== 'normal') return false;
    const kind = data.split(';', 1)[0];
    if (kind === 'C') {
      clear();
      const start = term.registerMarker();
      if (start) {
        current = { protocol, start, startX: term.buffer.active.cursorX, exitCode: null };
        start.onDispose(invalidate);
      }
      onChange();
    } else if (current && !current.end) {
      if (kind === 'A' || kind === 'B' || (kind === 'D' && current.protocol !== protocol)) {
        reset();
      } else if (kind === 'D') {
        const end = term.registerMarker();
        if (!end) { reset(); return false; }
        current.end = end;
        current.endX = term.buffer.active.cursorX;
        const code = data.split(';', 2)[1];
        if (/^-?\d{1,10}$/.test(code)) current.exitCode = Number(code);
        end.onDispose(invalidate);
        onChange();
      }
    }
    return false;
  }

  const subscriptions = [
    ...[133, 633].map(id => term.parser.registerOscHandler(id, data => handle(id, data))),
    term.buffer.onBufferChange(reset),
    // Presence only. Echoed replies cannot be distinguished from program output.
    term.onData(() => { if (current && !current.end) invalidate(); }),
    // A marker follows reflow, but its saved horizontal offset does not.
    term.onResize(() => { if (current?.startX || current?.endX) invalidate(); }),
  ];
  function latest() {
    if (!status()?.available || term.buffer.active.type !== 'normal') return null;
    const { start, end, startX, endX, exitCode } = current;
    if (start.line < 0 || end.line < start.line) return null;
    const buffer = term.buffer.active;
    const cell = buffer.getNullCell();
    let output = '';
    for (let row = start.line; row <= end.line; row++) {
      const line = buffer.getLine(row);
      if (!line) return null;
      const from = row === start.line ? startX : 0;
      const to = row === end.line ? endX : term.cols;
      if (to < from) return null;
      if (row !== start.line && !line.isWrapped && (row !== end.line || endX > 0)) output += '\n';
      for (let x = from; x < to; x++) {
        if (line.getCell(x, cell)?.isInvisible()) return null;
      }
      output += line.translateToString(true, from, to);
    }
    return { output, exitCode };
  }
  return {
    latest, status, reset,
    dispose() {
      for (const subscription of subscriptions) subscription.dispose();
      clear();
    },
  };
}

// Local and opt-in. A leading space respects HIST_IGNORE_SPACE / ignorespace.
// No newline, startup file edits, or arguments derived from the terminal.
// With PROMPT_SP enabled, zsh draws its partial-line marker before precmd.
// Keep the user's marker, and end the output region before that decoration.
const zsh = [
  ' if [[ -n $ZSH_VERSION && ! ${__leveler_osc+x} ]]; then autoload -Uz add-zsh-hook;',
  String.raw`__leveler_start() { builtin printf '\033]133;C\007'; }; add-zsh-hook preexec __leveler_start;`,
  'if [[ -o promptsp && -o promptcr && -o promptpercent ]]; then',
  `PROMPT_EOL_MARK=$'%{\\033]133;D;%?\\007%}'"\${PROMPT_EOL_MARK-%B%S%#%s%b}";`,
  String.raw`else __leveler_end() { builtin printf '\033]133;D;%d\007' "$?"; }; add-zsh-hook precmd __leveler_end; fi;`,
  '__leveler_osc=1; fi',
].join(' ');

// Bash before 4.4 has no PS0. Only install the legacy hook if DEBUG is free.
// Return the command's own status to the existing PROMPT_COMMAND.
const bash = [
  ' if [[ -n $BASH_VERSION && ! ${__leveler_ready+x} ]]; then',
  String.raw`__leveler_end() { local e=$?; __leveler_ready=0; builtin printf '\033]133;D;%d\007' "$e"; return "$e"; };`,
  'if (( BASH_VERSINFO[0]*100+BASH_VERSINFO[1] >= 404 )); then',
  `PS0=$'\\033]133;C\\007'"\${PS0-}"; PROMPT_COMMAND="__leveler_end; \${PROMPT_COMMAND-}";`,
  'elif [[ ! $(trap -p DEBUG) ]]; then __leveler_ready=0;',
  `PROMPT_COMMAND="__leveler_end; \${PROMPT_COMMAND-}"$'\\n__leveler_ready=1';`,
  String.raw`trap 'if [[ $__leveler_ready == 1 && $BASH_COMMAND != __leveler_end ]]; then __leveler_ready=0; builtin printf "\033]133;C\007"; fi' DEBUG;`,
  'else echo "CodeLeveler: DEBUG trap already in use" >&2; fi; fi',
].join(' ');

export function shellIntegration(shell) {
  const name = String(shell).split(/[\\/]/).at(-1);
  if (name === 'zsh') return zsh;
  if (name === 'bash') return bash;
  return null;
}
