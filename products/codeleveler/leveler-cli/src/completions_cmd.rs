//! `leveler completions <shell>` — emit a shell completion script.
//!
//! The script is generated from the same clap definition the binary parses
//! with, so it cannot drift from the real subcommands and flags. Output goes to
//! stdout alone: a shell sources this file, and any banner or log line would be
//! a syntax error there.

use clap::CommandFactory;
use clap_complete::Shell;

use crate::cli::Cli;

pub fn cmd_completions(shell: Shell) -> anyhow::Result<std::process::ExitCode> {
    let mut command = Cli::command();
    let bin_name = command.get_name().to_string();
    // Generate into memory first. `clap_complete::generate` writes straight to
    // the supplied stream and `expect`s the write, so aiming it at stdout turns
    // a closed downstream reader (`… | head -1`) into a panic. Building the
    // script here keeps the failure at this level, where a broken pipe is
    // recognized as the pipeline working normally.
    let mut script: Vec<u8> = Vec::new();
    clap_complete::generate(shell, &mut command, bin_name, &mut script);
    crate::output::write_stdout_or_exit(&script)?;
    Ok(std::process::ExitCode::SUCCESS)
}
