//! Bash-script danger classification on a real grammar (tree-sitter-bash).
//!
//! [`classify_bash_script`] is the AST counterpart of the string-based
//! fallback in `approval`: it walks the parse tree, resolves every command's
//! program name and first literal argument, feeds the pair to
//! [`classify_program`] — still the single source of danger verdicts — and
//! takes the strictest verdict across the whole script.
//!
//! Conservative failure modes, by design:
//!
//! - Unparseable input (ERROR or missing nodes) returns `None` so the caller
//!   falls back to the string classifier; we never fail closed to
//!   [`CommandClass::Safe`] on input we cannot understand, and never panic.
//! - A program name that is not a plain literal — quoting concatenations
//!   (`"r"m`), expansions (`$CMD`, `${CMD}`), backslash escapes (`\rm`) — is
//!   unvettable and classifies the whole script [`CommandClass::Dangerous`].
//! - Command substitution (`$(...)` / backticks) is walked so inner commands
//!   are classified; it is no longer a blanket-Dangerous node by itself.

use tree_sitter::{Node, Parser};

use crate::approval::{
    CommandClass, basename, classify_program, is_shell_c_flag, is_shell_wrapper_program,
    shell_c_script,
};

/// Classify a bash script by walking its tree-sitter parse tree.
///
/// Returns `None` when the script does not parse cleanly, so the caller can
/// fall back to the string-based classifier.
pub(crate) fn classify_bash_script(script: &str) -> Option<CommandClass> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(script, None)?;
    let root = tree.root_node();
    // ERROR or missing nodes anywhere: not a script we understand — fall back.
    if root.has_error() {
        return None;
    }

    let src = script.as_bytes();
    // Iterative walk with an explicit stack: tree depth is input-controlled
    // (deeply nested subshells) and must not overflow the call stack.
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            // `$(...)` / backticks: walk children and classify resolved programs
            // inside (sandbox-first; no blanket Dangerous).
            "command" => match classify_command_node(&node, src)? {
                CommandClass::Dangerous => return Some(CommandClass::Dangerous),
                CommandClass::Safe => {}
            },
            "file_redirect" => {
                if redirect_target_is_dangerous(&node, src) {
                    return Some(CommandClass::Dangerous);
                }
            }
            "redirected_statement" => {
                if heredoc_feeds_shell(&node, src) {
                    return Some(CommandClass::Dangerous);
                }
            }
            _ => {}
        }
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                stack.push(child);
            }
        }
    }
    Some(CommandClass::Safe)
}

/// Classify one `command` node. Returns `None` only when a nested `-c` body
/// shape must be deferred to the string fallback for verdict parity.
fn classify_command_node(cmd: &Node, src: &[u8]) -> Option<CommandClass> {
    // No `name` field: bare variable assignments (`A=1`) — nothing executes.
    let name = cmd.child_by_field_name("name")?;
    let Some(program) = resolve_command_name(&name, src) else {
        // Program word is not a plain literal (quoting concatenation like
        // `"r"m`, `$CMD`, `\rm`): unvettable, so the whole script is dangerous.
        return Some(CommandClass::Dangerous);
    };

    let args = literal_arguments(cmd, src);

    // `GIT_SSH_COMMAND=… git fetch` and `GIT_CONFIG_GLOBAL=… bash -c 'git …'`
    // change which program runs or which repository the credential grant was
    // resolved against. The assignment is not visible in the Git argv.
    if command_changes_git_authority(cmd, src)
        && (basename(&program) == "git" || is_shell_wrapper_program(&program))
    {
        return Some(CommandClass::Dangerous);
    }

    // Nested `sh -c '…'` (also bash/zsh/dash/…): classify the script body
    // recursively. Mirrors `shell_c_script` semantics on resolved literals.
    if is_shell_wrapper_program(&program)
        && let Some(pos) = args
            .iter()
            .position(|a| a.as_deref().is_some_and(is_shell_c_flag))
    {
        match args.get(pos + 1) {
            // `-c` with no script arg: not a wrapper invocation (parity with
            // `shell_c_script` returning None); classify normally below.
            None => {}
            // `-c` body we cannot read (`bash -c "$SCRIPT"`): unvettable.
            Some(None) => return Some(CommandClass::Dangerous),
            Some(Some(body)) => {
                // Words after the body are positional parameters in real
                // shells, but the string fallback joins them into the script
                // (`bash -c rm -rf x` → "rm -rf x"). Defer to the fallback so
                // this odd shape keeps its pre-AST verdict exactly.
                if args.len() > pos + 2 {
                    return None;
                }
                // A body that does not parse falls back for the whole script.
                return classify_bash_script(body);
            }
        }
    }

    // Git is classified from its argv. An unreadable word stays a Git
    // operation (`git clean $FLAGS`, `git checkout "$branch"`) unless that
    // word can name a program Git executes or a remote whose credential
    // cannot be bound (`git fetch $REMOTE`, `git -c $KEY`).
    let readable: Vec<String> = args.iter().flatten().cloned().collect();
    let opaque = args.iter().any(Option::is_none);
    // An unreadable `rm` word can be the target (`rm -rf "$dir"`). Dropping it
    // and judging the remaining literal paths would hide that deletion.
    if opaque && matches!(basename(&program), "rm" | "rmdir") {
        return Some(CommandClass::Dangerous);
    }
    let verdict = classify_program(basename(&program), &readable);
    if opaque
        && verdict == CommandClass::Safe
        && basename(&program) == "git"
        && opaque_git_security_ask(&args)
    {
        return Some(CommandClass::Dangerous);
    }
    Some(verdict)
}

/// True when an unreadable Git word can execute a local program or hide the
/// remote a stored credential would be sent to.
///
/// Shared with the string fallback: a `cmd.exe` word carrying `%NAME%` is
/// unreadable for the same reason a `$NAME` word is, and must reach the same
/// verdict.
pub(crate) fn opaque_git_security_ask(args: &[Option<String>]) -> bool {
    if opaque_git_stays_read(args) {
        return false;
    }
    let mut index = 0;
    // A relocation whose value is unreadable renames the repository the
    // remote-side subcommands below would talk to; for them it counts the
    // same as an unreadable remote word.
    let mut opaque_relocation = false;
    while index < args.len() {
        let Some(arg) = args[index].as_deref() else {
            return true;
        };
        if arg == "--" {
            index += 1;
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            break;
        }
        if let Some(separate_value) = relocation_option(arg) {
            if separate_value && args.get(index + 1).is_some_and(Option::is_none) {
                opaque_relocation = true;
            }
            index += if separate_value { 2 } else { 1 };
            continue;
        }
        if arg == "-c" || arg == "--config-env" {
            index += 1;
            match args.get(index).and_then(|word| word.as_deref()) {
                Some(spec) if !crate::git_isolation::config_spec_executes_program(spec) => {
                    index += 1;
                    continue;
                }
                _ => return true,
            }
        }
        if let Some(spec) = arg.strip_prefix("--config-env=") {
            if crate::git_isolation::config_spec_executes_program(spec) {
                return true;
            }
            index += 1;
            continue;
        }
        if arg.starts_with("-c") && !arg.starts_with("--") && arg.len() > 2 {
            if crate::git_isolation::config_spec_executes_program(&arg[2..]) {
                return true;
            }
            index += 1;
            continue;
        }
        if exec_override_arg(arg) || !harmless_git_global(arg) {
            return true;
        }
        index += 1;
    }
    let Some(subcommand) = args.get(index).and_then(|word| word.as_deref()) else {
        return true;
    };
    if matches!(
        subcommand,
        "fetch" | "pull" | "push" | "ls-remote" | "clone" | "archive" | "remote"
    ) {
        return opaque_relocation || args[index + 1..].iter().any(Option::is_none);
    }
    if subcommand == "config" {
        return args[index + 1..].iter().any(Option::is_none)
            || crate::git_effects::git_argv_executes_local_program(&literal_git_argv(args));
    }
    args.iter().flatten().any(|arg| exec_override_arg(arg))
}

fn literal_git_argv(args: &[Option<String>]) -> Vec<String> {
    let mut argv = vec!["git".to_string()];
    argv.extend(args.iter().flatten().cloned());
    argv
}

fn exec_override_arg(arg: &str) -> bool {
    const FLAGS: [&str; 4] = ["--upload-pack", "--receive-pack", "--exec", "--exec-path"];
    FLAGS
        .iter()
        .any(|flag| arg == *flag || arg.starts_with(&format!("{flag}=")))
}

fn command_changes_git_authority(cmd: &Node, src: &[u8]) -> bool {
    let mut cursor = cmd.walk();
    cmd.children(&mut cursor).any(|child| {
        if child.kind() != "variable_assignment" {
            return false;
        }
        let Some(name) = child.child_by_field_name("name") else {
            return true;
        };
        name.utf8_text(src)
            .map_or(true, crate::git_isolation::git_env_changes_authority)
    })
}

/// True when every unreadable Git word is an operand of a subcommand whose
/// effect is a read no matter what those words are.
fn opaque_git_stays_read(args: &[Option<String>]) -> bool {
    let mut index = 0;
    while index < args.len() {
        let Some(arg) = args[index].as_deref() else {
            // An unreadable word before the subcommand can be `-c`,
            // `--upload-pack`, or the subcommand itself.
            return false;
        };
        if arg == "--" {
            index += 1;
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            break;
        }
        if let Some(separate_value) = relocation_option(arg) {
            if separate_value {
                index += 2;
                if index > args.len() {
                    return false;
                }
            } else {
                index += 1;
            }
            continue;
        }
        // Unknown or effect-changing globals (`-c`, `--upload-pack`) stay closed.
        if !harmless_git_global(arg) {
            return false;
        }
        index += 1;
    }
    args.get(index)
        .and_then(|word| word.as_deref())
        .is_some_and(crate::git_effects::git_read_ignores_arguments)
}

/// `Some(true)` when the relocation value is the next word. `Some(false)`
/// when the value is attached (`--git-dir=PATH`, `-Cpath`).
fn relocation_option(arg: &str) -> Option<bool> {
    const NAMES: [&str; 4] = ["-C", "--git-dir", "--work-tree", "--namespace"];
    for name in NAMES {
        if arg == name {
            return Some(true);
        }
        if name.starts_with("--") && arg.starts_with(&format!("{name}=")) {
            return Some(false);
        }
    }
    if arg.starts_with("-C") && !arg.starts_with("--") && arg.len() > 2 {
        return Some(false);
    }
    None
}

fn harmless_git_global(arg: &str) -> bool {
    matches!(
        arg,
        "--no-pager"
            | "--no-optional-locks"
            | "--no-replace-objects"
            | "--literal-pathspecs"
            | "--glob-pathspecs"
            | "--noglob-pathspecs"
            | "--icase-pathspecs"
            | "--no-lazy-fetch"
            | "--version"
    )
}

/// Every command a program will run, with each argument resolved from the
/// source.
///
/// [`proven_executed_commands`] answers a narrower question — which commands a
/// zero exit code proves ran — so it refuses `a; b` and pipelines. This
/// enumerator answers "what will execute at all", which is what an EFFECT
/// decision needs. `complete` is `false` whenever a command, an argument, or
/// the script itself could not be read: an incomplete list may still gate, but
/// it must never be the basis for granting a capability.
#[derive(Default)]
pub struct ExecutedCommands {
    pub commands: Vec<Vec<String>>,
    pub complete: bool,
    /// Shell redirections can write independently of the enumerated programs.
    /// Their authority must not inherit a Git program's metadata capability.
    pub shell_writes: bool,
    /// An assignment on Git or a shell wrapper changes the repository or the
    /// program (`GIT_DIR`, `GIT_SSH_COMMAND`). A credential grant resolved
    /// from the plain argv must not cover that call.
    pub env_prefixed: bool,
}

impl ExecutedCommands {
    pub fn git_effects(&self) -> crate::git_effects::CallGitEffects {
        let mut effects = crate::git_effects::call_git_effects(&self.commands, self.complete);
        effects.fully_git &= !self.shell_writes;
        effects
    }
}

pub fn executed_commands(program: &str, args: &[String]) -> ExecutedCommands {
    if is_shell_wrapper_program(program) {
        return match shell_c_script(args) {
            Some(script) => executed_commands_in_script(script),
            // A wrapper whose body is not a literal (`bash script.sh`): what it
            // runs is not knowable here.
            None => ExecutedCommands::default(),
        };
    }
    let mut command = Vec::with_capacity(args.len() + 1);
    command.push(program.to_string());
    command.extend(args.iter().cloned());
    ExecutedCommands {
        commands: vec![command],
        complete: true,
        shell_writes: false,
        env_prefixed: false,
    }
}

fn executed_commands_in_script(script: &str) -> ExecutedCommands {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .is_err()
    {
        return ExecutedCommands::default();
    }
    let Some(tree) = parser.parse(script, None) else {
        return ExecutedCommands::default();
    };
    let root = tree.root_node();
    if root.has_error() {
        return ExecutedCommands::default();
    }
    let mut out = ExecutedCommands {
        commands: Vec::new(),
        complete: true,
        shell_writes: false,
        env_prefixed: false,
    };
    // Redirections may live outside a command node (including redirected
    // groups), and command enumeration deliberately stops at resolved argv.
    // Inspect the whole AST independently so neither shape loses its writes.
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        if node.kind() == "file_redirect" && redirect_writes_file(&node, script.as_bytes()) {
            out.shell_writes = true;
        }
        for index in 0..node.named_child_count() {
            if let Some(child) = node.named_child(index) {
                nodes.push(child);
            }
        }
    }
    collect_executed(&root, script.as_bytes(), &mut out);
    out
}

/// Push every `command` node's argv. A node that cannot be read leaves
/// `complete` false: the list may still be useful for gating, never for
/// granting.
fn collect_executed(node: &Node, src: &[u8], out: &mut ExecutedCommands) {
    if node.kind() == "command" {
        // An environment prefix changes the program's environment
        // (`GIT_DIR=… git push`). The command STILL RUNS, so its effects still
        // count — dropping it here would let an env prefix walk a remote write
        // past the gate — but it is not the plain invocation an effect-derived
        // capability may be granted on.
        let mut cursor = node.walk();
        let env_prefixed = node
            .children(&mut cursor)
            .any(|child| child.kind() == "variable_assignment");
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let Some(program) = resolve_command_name(&name, src) else {
            out.complete = false;
            return;
        };
        let args = literal_arguments(node, src);
        if command_changes_git_authority(node, src)
            && (basename(&program) == "git" || is_shell_wrapper_program(&program))
        {
            out.env_prefixed = true;
        }
        if args.iter().any(Option::is_none) {
            // A fixed read stays that read when the missing words are only
            // paths or revisions (`git show "$f"`). Dropping them must not
            // make the rest of the script look unresolved. Any other
            // unreadable Git word stays out of the granted argv.
            if basename(&program) == "git" && opaque_git_stays_read(&args) {
                let mut command = vec![program];
                command.extend(args.into_iter().flatten());
                out.commands.push(command);
                out.complete &= !env_prefixed;
                return;
            }
            out.complete = false;
            return;
        }
        let words: Vec<String> = args.into_iter().flatten().collect();
        // A nested `sh -c '…'`: its body is what runs, not the shell.
        if is_shell_wrapper_program(&program)
            && let Some(pos) = words.iter().position(|w| is_shell_c_flag(w))
        {
            let Some(body) = words.get(pos + 1) else {
                return;
            };
            let nested = executed_commands_in_script(body);
            out.complete &= nested.complete && !env_prefixed;
            out.shell_writes |= nested.shell_writes;
            out.env_prefixed |= nested.env_prefixed;
            out.commands.extend(nested.commands);
            return;
        }
        let mut command = Vec::with_capacity(words.len() + 1);
        command.push(program);
        command.extend(words);
        out.commands.push(command);
        out.complete &= !env_prefixed;
        return;
    }
    for i in 0..node.named_child_count() {
        if let Some(child) = node.named_child(i) {
            collect_executed(&child, src, out);
        }
    }
}

fn redirect_writes_file(redirect: &Node, src: &[u8]) -> bool {
    let mut cursor = redirect.walk();
    let operator = redirect
        .children(&mut cursor)
        .find(|child| !child.is_named());
    match operator.map(|operator| operator.kind()) {
        Some(">" | ">>" | "&>" | "&>>" | ">|") => true,
        Some(">&") => {
            // >&2 duplicates an existing fd; >&path opens a file. An opaque
            // destination might be either and cannot receive metadata scope.
            !redirect
                .child_by_field_name("destination")
                .and_then(|node| resolve_literal(&node, src))
                .is_some_and(|target| {
                    !target.is_empty() && target.bytes().all(|byte| byte.is_ascii_digit())
                })
        }
        _ => false,
    }
}

/// Arguments of a `command` node; each is `None` when it is not a plain
/// literal (expansions, substitutions, quoting mixes).
fn literal_arguments(cmd: &Node, src: &[u8]) -> Vec<Option<String>> {
    let mut cursor = cmd.walk();
    cmd.children_by_field_name("argument", &mut cursor)
        .map(|arg| resolve_literal(&arg, src))
        .collect()
}

/// Resolve a `command_name` node to a plain literal program name.
fn resolve_command_name(name: &Node, src: &[u8]) -> Option<String> {
    debug_assert_eq!(name.kind(), "command_name");
    if name.named_child_count() != 1 {
        return None;
    }
    resolve_literal(&name.named_child(0)?, src)
}

/// Resolve a `word` / `number` / `raw_string` / literal-only `string` node to
/// its text. Anything richer — `concatenation` (`"r"m`), `expansion`
/// (`${X}`), `simple_expansion` (`$X`), `command_substitution`,
/// `ansi_c_string`, or backslash escapes inside a `word` — is not a value we
/// can vet statically, so it resolves to `None`.
fn resolve_literal(node: &Node, src: &[u8]) -> Option<String> {
    let text = node.utf8_text(src).ok()?;
    match node.kind() {
        // A word is literal unless it carries backslash escapes (`\rm` runs
        // `rm`); unescaping is shell semantics we deliberately don't emulate.
        "word" | "number" => (!text.contains('\\')).then(|| text.to_string()),
        // 'single-quoted': completely literal; strip the quotes.
        "raw_string" => Some(strip_quotes(text).to_string()),
        // "double-quoted": literal only with no expansions inside
        // (`string_content` children are plain text).
        "string" => {
            let literal = (0..node.named_child_count()).all(|i| {
                node.named_child(i)
                    .is_some_and(|c| c.kind() == "string_content")
            });
            literal.then(|| strip_quotes(text).to_string())
        }
        _ => None,
    }
}

/// Strip the surrounding quotes of a `string` / `raw_string` node text.
fn strip_quotes(text: &str) -> &str {
    text.get(1..text.len().saturating_sub(1)).unwrap_or(text)
}

/// A `file_redirect` is dangerous when its literal target escapes the working
/// directory: an absolute path, or any `..` segment. The three standard output
/// devices are process I/O sinks, not arbitrary filesystem writes, so they are
/// safe exact-name exceptions. Redirects to ordinary relative paths — and
/// targets that don't resolve to a literal (`$OUT`, `>&2`) — do not by
/// themselves change the verdict.
fn redirect_target_is_dangerous(redirect: &Node, src: &[u8]) -> bool {
    let Some(destination) = redirect.child_by_field_name("destination") else {
        return false;
    };
    let Some(target) = resolve_literal(&destination, src) else {
        return false;
    };
    if matches!(target.as_str(), "/dev/null" | "/dev/stdout" | "/dev/stderr") {
        return false;
    }
    // A `..` segment is dangerous wherever it appears, and it must be rejected
    // BEFORE the temp-root exemption: `/tmp/../etc/passwd` is `/etc/passwd`.
    if target.split('/').any(|segment| segment == "..") {
        return true;
    }
    // Ordinary temporary files are a normal development operation. Without this
    // the classifier asked for `/tmp/x` while the sandbox would have allowed it
    // — and the caller saw a prompt for the most ordinary write there is.
    if crate::command::is_shared_temp_path(&target) {
        return false;
    }
    target.starts_with('/')
}

/// A heredoc feeding a shell (`bash <<EOF … EOF`, possibly through a
/// pipeline) is a script channel just like `bash -c`, except the body arrives
/// on stdin and we cannot vet it — treat as dangerous. Heredocs into any
/// other program are inert data; their text is still walked for command
/// substitutions by the main loop.
fn heredoc_feeds_shell(stmt: &Node, src: &[u8]) -> bool {
    let has_heredoc = (0..stmt.named_child_count()).any(|i| {
        stmt.named_child(i)
            .is_some_and(|c| c.kind() == "heredoc_redirect")
    });
    if !has_heredoc {
        return false;
    }
    // With a pipeline body (`echo x | sh <<EOF`) the heredoc lands on the
    // stdin of the last pipeline member.
    let Some(body) = stmt.child_by_field_name("body") else {
        return false;
    };
    let command = match body.kind() {
        "command" => body,
        "pipeline" => {
            let Some(last) = (0..body.named_child_count())
                .filter_map(|i| body.named_child(i))
                .rfind(|c| c.kind() == "command")
            else {
                return false;
            };
            last
        }
        _ => return false,
    };
    let Some(name) = command.child_by_field_name("name") else {
        return false;
    };
    // An unresolvable program is already flagged by the command walk itself.
    resolve_command_name(&name, src).is_some_and(|prog| is_shell_wrapper_program(&prog))
}

/// The commands one *successful* invocation proves actually ran and exited
/// zero — the execution fact completion evidence is built on.
///
/// A program that is not a shell wrapper is itself the command. A shell
/// wrapper (`sh -c "…"`) is decomposed only where the overall exit code is a
/// statement about EVERY command in it: a single command, or a chain joined
/// solely by `&&`. Anything else — `||`, `;`, pipelines, redirections,
/// subshells, negation, background, an unparseable or non-literal script —
/// yields nothing, because a zero exit there proves nothing about the members.
///
/// Wrapper-independent by construction: what is recorded follows from what
/// ran, not from which tool the caller happened to route it through.
pub fn proven_executed_commands(program: &str, args: &[String]) -> Vec<Vec<String>> {
    if is_shell_wrapper_program(program) {
        return match shell_c_script(args) {
            Some(script) => proven_commands(script),
            None => Vec::new(),
        };
    }
    let mut command = Vec::with_capacity(args.len() + 1);
    command.push(program.to_string());
    command.extend(args.iter().cloned());
    vec![command]
}

#[derive(PartialEq)]
struct OutputRedirect {
    argv: Vec<String>,
    append: bool,
    destination: String,
}

fn literal_redirect(action: Node<'_>, src: &[u8], possible: bool) -> Option<OutputRedirect> {
    if action.kind() != "redirected_statement" || action.child_count() != 2 {
        return None;
    }
    let mut body = action.child(0)?;
    // In a list or pipeline, the parser can attach a final redirect to the
    // entire statement. Its last command may have run, but that is not proof.
    while possible && matches!(body.kind(), "list" | "pipeline") {
        body = body.named_child(body.named_child_count().checked_sub(1)?)?;
    }
    let file = action.child(1)?;
    if body.kind() != "command" || file.kind() != "file_redirect" || file.child_count() != 2 {
        return None;
    }
    let append = match file.child(0)?.kind() {
        ">" => false,
        ">>" => true,
        _ => return None,
    };
    let literal = |node: Node<'_>| {
        let value = resolve_literal(&node, src)?;
        (node.kind() != "word" || !value.contains(['*', '?', '[', '{', '~'])).then_some(value)
    };
    let destination = literal(file.child_by_field_name("destination")?)?;
    let program = literal(body.child_by_field_name("name")?.named_child(0)?)?;
    let mut argv = vec![program];
    let mut cursor = body.walk();
    for arg in body.children_by_field_name("argument", &mut cursor) {
        argv.push(literal(arg)?);
    }
    if body.named_child_count() != argv.len()
        || destination.is_empty()
        || shell_state_change(&argv[0], &argv)
    {
        return None;
    }
    Some(OutputRedirect {
        argv,
        append,
        destination,
    })
}

fn parse_redirect(script: &str) -> Option<OutputRedirect> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(script, None)?;
    let root = tree.root_node();
    if root.has_error() || root.child_count() != 1 {
        return None;
    }
    literal_redirect(root.child(0)?, script.as_bytes(), false)
}

/// The entire script must be one literal command with one stdout redirect.
pub fn is_standalone_output_redirect(script: &str) -> bool {
    parse_redirect(script).is_some()
}

/// A possible prior execution must block retries even when the script does
/// not prove success. Compare syntax, preserving operators and quoted data.
pub fn mentions_output_redirect(line: &str, target: &str) -> bool {
    let Some(expected) = parse_redirect(target) else {
        return false;
    };
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .is_err()
    {
        return false;
    }
    let Some(tree) = parser.parse(line, None) else {
        return false;
    };
    let mut nodes = vec![tree.root_node()];
    while let Some(node) = nodes.pop() {
        if literal_redirect(node, line.as_bytes(), true).as_ref() == Some(&expected) {
            return true;
        }
        let mut cursor = node.walk();
        nodes.extend(node.named_children(&mut cursor));
    }
    false
}

/// Match one exact redirected action inside an earlier successful shell line.
/// A quoted operator is data. Splitting into argv would erase that distinction.
pub fn has_single_redirected_member(line: &str, target: &str) -> bool {
    fn count(node: Node<'_>, src: &[u8], target: &str) -> Option<usize> {
        if node.kind() == "list" && node.child_count() == 3 && node.child(1)?.kind() == "&&" {
            return Some(count(node.child(0)?, src, target)? + count(node.child(2)?, src, target)?);
        }
        if node.kind() == "redirected_statement" {
            if node.utf8_text(src).ok()? == target {
                return Some(1);
            }
            // A trailing redirect can attach to the entire list. Prove
            // the prefix before comparing the final member's exact source.
            let list = node.child(0)?;
            if list.kind() == "list" && list.child_count() == 3 && list.child(1)?.kind() == "&&" {
                let last = list.child(2)?;
                if last.kind() == "command"
                    && src.get(last.start_byte()..node.end_byte())? == target.as_bytes()
                {
                    return Some(count(list.child(0)?, src, target)? + 1);
                }
            }
            return None;
        }
        let mut commands = Vec::new();
        if node.kind() != "command" || !collect_proven(&node, src, &mut commands) {
            return None;
        }
        let argv = commands.first()?;
        (!shell_state_change(argv.first()?, argv)).then_some(0)
    }
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .is_err()
    {
        return false;
    }
    let Some(tree) = parser.parse(line, None) else {
        return false;
    };
    let root = tree.root_node();
    !root.has_error()
        && root.child_count() == 1
        && root
            .child(0)
            .and_then(|n| count(n, line.as_bytes(), target.trim()))
            == Some(1)
}

/// [`proven_executed_commands`] for a shell script body.
fn proven_commands(script: &str) -> Vec<Vec<String>> {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .is_err()
    {
        return Vec::new();
    }
    let Some(tree) = parser.parse(script, None) else {
        return Vec::new();
    };
    let root = tree.root_node();
    // Unparseable, empty, or several statements (`a; b`, two lines): the exit
    // code belongs to the last one alone, so nothing is proven about the rest.
    if root.has_error() || root.named_child_count() != 1 {
        return Vec::new();
    }
    // `cmd &` backgrounds the statement: the wrapper's exit code is the
    // shell's, and the command may still be running. The `&` hangs off the
    // root next to the statement, so it has to be looked for here.
    let mut cursor = root.walk();
    if root.children(&mut cursor).any(|c| c.kind() == "&") {
        return Vec::new();
    }
    let Some(only) = root.named_child(0) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if !collect_proven(&only, script.as_bytes(), &mut out) {
        return Vec::new();
    }
    // A member that changes the shell's own state breaks the proof for every
    // member after it: `exit 0` ends the line before anything that follows
    // runs, `cd dir` makes later commands run somewhere else, and `trap` can
    // replace the exit status. The zero exit still proves the members BEFORE
    // it, so stop at the first one instead of discarding the whole line.
    if let Some(index) = out.iter().position(|argv| {
        argv.first()
            .is_some_and(|program| shell_state_change(program, argv))
    }) {
        out.truncate(index);
    }
    out
}

/// Commands whose own execution changes what the rest of a shell line means.
///
/// A plain builtin like `echo` or `true` does not; these do. `command` and
/// `builtin` are judged by the builtin they name, so `command -v go` stays a
/// harmless probe while `command cd dir` changes the working directory.
/// Matching is on the program name (basename), which is the conservative
/// reading: a real binary named `cd` on `PATH` cannot make the proof sound
/// either.
fn shell_state_change(program: &str, argv: &[String]) -> bool {
    fn changes_state(name: &str) -> bool {
        matches!(
            basename(name),
            "cd" | "pushd" | "popd" | "exit" | "exec" | "logout" | "trap" | "eval" | "source" | "."
        )
    }
    if changes_state(program) {
        return true;
    }
    if matches!(basename(program), "command" | "builtin") {
        return argv
            .iter()
            .skip(1)
            .find(|word| !word.starts_with('-'))
            .is_some_and(|word| changes_state(word));
    }
    false
}

/// Walk one statement, pushing every command whose success the statement's own
/// zero exit implies. Returns false when the shape proves nothing.
fn collect_proven(node: &Node, src: &[u8], out: &mut Vec<Vec<String>>) -> bool {
    match node.kind() {
        "command" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                match child.kind() {
                    // A redirect makes the visible outcome someone else's
                    // story; an assignment prefix changes the environment the
                    // command ran in. Neither is the plain execution the
                    // fingerprint claims.
                    "file_redirect" | "heredoc_redirect" | "variable_assignment" => return false,
                    _ => {}
                }
            }
            let Some(name) = node.child_by_field_name("name") else {
                return false;
            };
            let Some(program) = resolve_command_name(&name, src) else {
                return false;
            };
            let mut words = vec![program];
            for arg in literal_arguments(node, src) {
                // A word we cannot read statically (`$FLAGS`, `$(…)`) means we
                // do not know which command ran.
                let Some(word) = arg else {
                    return false;
                };
                words.push(word);
            }
            out.push(words);
            true
        }
        // `a && b`: exit 0 means a succeeded AND b ran and succeeded. `||`
        // (and any other list operator) says nothing of the sort.
        "list" => {
            let mut cursor = node.walk();
            let mut saw_and = false;
            for child in node.children(&mut cursor) {
                match child.kind() {
                    "&&" => saw_and = true,
                    "||" | "&" | ";" => return false,
                    _ => {}
                }
            }
            if !saw_and {
                return false;
            }
            let (Some(left), Some(right)) = (node.named_child(0), node.named_child(1)) else {
                return false;
            };
            collect_proven(&left, src, out) && collect_proven(&right, src, out)
        }
        // pipeline, subshell, negated_command, redirected_statement, loops,
        // function definitions, …: not a shape whose exit code speaks for its
        // members.
        _ => false,
    }
}

/// All plain-literal words appearing as command arguments anywhere in the
/// script, nested `sh -c '…'` bodies included. This is the read-preflight's
/// view of the paths a shell string touches (R004 F3): expansions and
/// substitutions resolve to nothing here — those shapes already route to the
/// danger classifier / approval instead.
///
/// Returns `None` when the script does not parse cleanly, so the caller can
/// decide its own conservative fallback.
pub fn literal_command_words(script: &str) -> Option<Vec<String>> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(script, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let src = script.as_bytes();
    let mut words = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "command" {
            let args = literal_arguments(&node, src);
            // Nested `sh -c 'body'`: the body's words are what actually runs.
            let program = node
                .child_by_field_name("name")
                .and_then(|n| resolve_command_name(&n, src));
            if let Some(program) = &program
                && is_shell_wrapper_program(program)
                && let Some(pos) = args
                    .iter()
                    .position(|a| a.as_deref().is_some_and(is_shell_c_flag))
                && let Some(Some(body)) = args.get(pos + 1)
                && let Some(mut inner) = literal_command_words(body)
            {
                words.append(&mut inner);
                continue;
            }
            words.extend(args.into_iter().flatten());
        }
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                stack.push(child);
            }
        }
    }
    Some(words)
}

/// The program names a shell script would run, in source order, whatever
/// shape they sit in — pipeline members, `;` chains, env-prefixed commands,
/// the body of a nested `sh -c`. This is the model's view of "what I ran",
/// as opposed to [`proven_executed_commands`], which is the ledger's view of
/// what a zero exit proves. The gap between the two is exactly what a
/// runtime note has to explain.
///
/// `None` when the script does not parse.
pub fn literal_program_names(script: &str) -> Option<Vec<String>> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(script, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let src = script.as_bytes();
    let mut names = Vec::new();
    collect_program_names(&root, src, &mut names);
    Some(names)
}

/// Source-order walk behind [`literal_program_names`].
fn collect_program_names(node: &Node, src: &[u8], out: &mut Vec<String>) {
    if node.kind() == "command" {
        let program = node
            .child_by_field_name("name")
            .and_then(|n| resolve_command_name(&n, src));
        if let Some(program) = program {
            let args = literal_arguments(node, src);
            if is_shell_wrapper_program(&program)
                && let Some(pos) = args
                    .iter()
                    .position(|a| a.as_deref().is_some_and(is_shell_c_flag))
                && let Some(Some(body)) = args.get(pos + 1)
                && let Some(mut inner) = literal_program_names(body)
            {
                out.append(&mut inner);
                return;
            }
            out.push(program);
        }
    }
    for i in 0..node.named_child_count() {
        if let Some(child) = node.named_child(i) {
            collect_program_names(&child, src, out);
        }
    }
}

#[cfg(test)]
mod tests {
    //! Pins the *internal* contract of [`classify_bash_script`]: which inputs
    //! the AST decides (`Some`) and which it defers to the string fallback
    //! (`None`). End-to-end verdicts live in `tests/classify_adversarial.rs`.
    use super::*;

    fn proven(script: &str) -> Vec<Vec<String>> {
        proven_executed_commands("sh", &["-c".to_string(), script.to_string()])
    }

    #[test]
    fn a_structured_invocation_is_its_own_command() {
        assert_eq!(
            proven_executed_commands("go", &["build".into(), "./...".into()]),
            vec![vec![
                "go".to_string(),
                "build".to_string(),
                "./...".to_string()
            ]]
        );
    }

    #[test]
    fn a_shell_wrapper_yields_the_command_it_actually_ran() {
        assert_eq!(
            proven("go build ./..."),
            vec![vec![
                "go".to_string(),
                "build".to_string(),
                "./...".to_string()
            ]]
        );
        // Quoting is the shell's, not part of the command that ran.
        assert_eq!(
            proven("go test './...'"),
            vec![vec![
                "go".to_string(),
                "test".to_string(),
                "./...".to_string()
            ]]
        );
    }

    /// `&&` is the one operator whose zero exit speaks for every member, for
    /// any chain length — not just the two-member grammar case.
    #[test]
    fn a_long_and_chain_proves_every_member() {
        assert_eq!(
            proven("gofmt -w x && go build ./... && gofmt -w y"),
            vec![
                vec!["gofmt".to_string(), "-w".to_string(), "x".to_string()],
                vec!["go".to_string(), "build".to_string(), "./...".to_string()],
                vec!["gofmt".to_string(), "-w".to_string(), "y".to_string()],
            ]
        );
    }

    /// `&&` is the one operator whose zero exit speaks for every member.
    #[test]
    fn an_and_chain_proves_every_member() {
        assert_eq!(
            proven("go build ./... && go test ./..."),
            vec![
                vec!["go".to_string(), "build".to_string(), "./...".to_string()],
                vec!["go".to_string(), "test".to_string(), "./...".to_string()],
            ]
        );
    }

    /// Shapes where a zero exit proves nothing about the individual commands.
    #[test]
    fn shapes_that_prove_nothing_yield_nothing() {
        for script in [
            "go build ./... || true",         // the fallback may be what passed
            "go build ./...; go test ./...",  // only the last exit survives
            "go test ./... | tee out.txt",    // the pipeline's exit is tee's
            "go test ./... > out.txt",        // redirect: outcome is elsewhere
            "! go test ./...",                // negation inverts the meaning
            "(go test ./...)",                // subshell
            "GOFLAGS=-mod=mod go test ./...", // ran under a changed environment
            "go test $PKGS",                  // we cannot read what ran
            "go test ./... &",                // never waited for
            "if true; then go test ./...; fi",
            "for p in a b; do go test $p; done",
            "go test ./... &&", // does not parse
        ] {
            assert!(
                proven(script).is_empty(),
                "must prove nothing for: {script}"
            );
        }
    }

    #[test]
    fn a_shell_wrapper_without_a_script_proves_nothing() {
        assert!(proven_executed_commands("sh", &["-c".to_string()]).is_empty());
        assert!(proven_executed_commands("bash", &[]).is_empty());
    }

    /// A zero exit proves a member only when the shell's own state was intact
    /// when it ran. Builtins that exit, relocate the working directory, or
    /// rewrite the exit status break the proof for everything after them; the
    /// members before them are still real.
    #[test]
    fn shell_state_changes_stop_the_proof_at_the_first_one() {
        // `exit 0` ends the line: the build after it never ran.
        assert!(proven("exit 0 && go build ./...").is_empty());
        assert_eq!(
            proven("go build ./... && exit 0"),
            vec![vec![
                "go".to_string(),
                "build".to_string(),
                "./...".to_string()
            ]]
        );
        // A working-directory change makes later members run somewhere else.
        assert_eq!(
            proven("go build ./... && cd sub && go test ./..."),
            vec![vec![
                "go".to_string(),
                "build".to_string(),
                "./...".to_string()
            ]]
        );
        assert!(proven("cd sub && go build ./...").is_empty());
        // `exec` replaces the shell; `trap` can rewrite the final status.
        assert!(proven("exec true && go build ./...").is_empty());
        assert!(proven("trap 'exit 0' EXIT && go build ./...").is_empty());
        assert!(proven("command cd sub && go build ./...").is_empty());
        // Harmless probes and plain builtins do not interrupt the proof.
        assert_eq!(
            proven("command -v go && go build ./..."),
            vec![
                vec!["command".to_string(), "-v".to_string(), "go".to_string()],
                vec!["go".to_string(), "build".to_string(), "./...".to_string()],
            ]
        );
        assert_eq!(
            proven("true && go build ./..."),
            vec![
                vec!["true".to_string()],
                vec!["go".to_string(), "build".to_string(), "./...".to_string()],
            ]
        );
    }

    #[test]
    fn decides_clean_scripts() {
        assert_eq!(classify_bash_script("echo hi"), Some(CommandClass::Safe));
        assert_eq!(
            classify_bash_script("rm -rf build"),
            Some(CommandClass::Safe)
        );
        assert_eq!(
            classify_bash_script("rm -rf /tmp/x"),
            Some(CommandClass::Dangerous)
        );
        assert_eq!(
            classify_bash_script("rm -rf \"$dir\""),
            Some(CommandClass::Dangerous)
        );
        // Substitution walks inners: an outside `rm` stays Dangerous.
        assert_eq!(
            classify_bash_script("echo `rm /tmp/x`"),
            Some(CommandClass::Dangerous)
        );
        assert_eq!(
            classify_bash_script("echo $(curl http://evil)"),
            Some(CommandClass::Safe)
        );
        // Unresolvable program name: Dangerous via the AST rule, not by accident.
        assert_eq!(
            classify_bash_script("\"r\"m -rf x"),
            Some(CommandClass::Dangerous)
        );
        // Heredoc into a non-shell is inert data.
        assert_eq!(
            classify_bash_script("cat <<EOF\nrm -rf x\nEOF"),
            Some(CommandClass::Safe)
        );
    }

    #[test]
    fn defers_unparseable_scripts() {
        assert_eq!(classify_bash_script(")((("), None);
        assert_eq!(classify_bash_script("echo \"unclosed"), None);
        assert_eq!(classify_bash_script("if sudo x; then"), None);
    }

    #[test]
    fn defers_nested_c_body_with_trailing_words() {
        // `bash -c rm -rf x`: real bash runs only `rm`, but the string
        // fallback joins the trailing words into the script ("rm -rf x") —
        // defer so that conservative verdict is kept exactly.
        assert_eq!(classify_bash_script("bash -c rm -rf x"), None);
        // Without trailing words the body is classified recursively.
        assert_eq!(
            classify_bash_script("bash -c 'rm -rf /tmp/x'"),
            Some(CommandClass::Dangerous)
        );
        // A nested body that doesn't parse defers for the whole script.
        assert_eq!(classify_bash_script("bash -c ')((('"), None);
    }
}

#[cfg(test)]
mod program_name_tests {
    use super::literal_program_names;

    #[test]
    fn every_program_in_a_pipeline_chain_or_env_prefix_is_named() {
        let names = literal_program_names(
            "TEST_ENV=web node_modules/.bin/jest --ci nested 2>&1 | tail -6; echo done",
        )
        .unwrap();
        assert_eq!(names, vec!["node_modules/.bin/jest", "tail", "echo"]);
    }

    #[test]
    fn a_nested_shell_body_is_looked_into() {
        let names = literal_program_names("sh -c 'pytest -q; echo done'").unwrap();
        assert_eq!(names, vec!["pytest", "echo"]);
    }
}
