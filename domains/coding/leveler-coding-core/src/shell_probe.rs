//! Conservative classification for presentation and answer attribution only.
//! This predicate never authorizes execution or decides whether to ask for consent.

#[derive(serde::Deserialize)]
pub struct Command {
    #[serde(alias = "cmd")]
    command: Option<String>,
    program: Option<String>,
    #[serde(default)]
    args: Vec<String>,
}

/// Accept legacy plain command lines as well as structured tool arguments.
pub fn is_probe(raw: &str, parsed: Option<Command>) -> bool {
    match parsed {
        None => line(raw, true),
        Some(Command {
            command: Some(cmd),
            program: None,
            args,
        }) if args.is_empty() => line(&cmd, true),
        Some(Command {
            command: None,
            program: Some(program),
            args,
        }) => program_probe(
            &program,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
            true,
        ),
        _ => false,
    }
}

fn line(raw: &str, allow_shell: bool) -> bool {
    // Only unambiguous bare words. Quotes, expansions, redirections, operators,
    // separators and escapes need a shell parser, so keep their work visible.
    if !raw
        .chars()
        .all(|c| c.is_alphanumeric() || " \t_-.+/=:[]@,%".contains(c))
    {
        return false;
    }
    let mut parts = raw.split_ascii_whitespace();
    parts
        .next()
        .is_some_and(|program| program_probe(program, &parts.collect::<Vec<_>>(), allow_shell))
}

fn program_probe(program: &str, args: &[&str], allow_shell: bool) -> bool {
    let base = std::path::Path::new(program)
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or(program);
    match base {
        "ls" | "pwd" | "stat" | "dirname" | "basename" | "realpath" | "readlink" | "test" | "["
        | "which" | "type" => true,
        "command" => matches!(args, ["-v" | "-V", _, ..]),
        "find" => args.iter().all(|arg| {
            !arg.starts_with('-')
                || matches!(
                    *arg,
                    "-name" | "-iname" | "-type" | "-maxdepth" | "-mindepth" | "-print" | "-print0"
                )
        }),
        "tree" => args
            .iter()
            .all(|arg| !arg.starts_with('-') || matches!(*arg, "-a" | "-d" | "-L")),
        "bash" | "sh" | "zsh" | "dash" if allow_shell => {
            matches!(args, ["-c", script] if line(script, false))
        }
        _ => false,
    }
}
