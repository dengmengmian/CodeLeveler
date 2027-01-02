use std::path::{Path, PathBuf};

use crate::error::Fail;
use crate::exec::{self, Host};

/// Windows caps a CreateProcess command line at 32,767 characters. Cargo-fmt
/// passes many files (including path dependencies) in one rustfmt call, which
/// exceeds that cap on a workspace this size (`os error 206`). Batch the file
/// list so each invocation stays comfortably below the limit on every host.
const MAX_RUSTFMT_ARGS_BYTES: usize = 24 * 1024;
const FIXED_ARGS_BYTES: usize = "--edition 2024 --config-path rustfmt.toml rustfmt".len() + 64;

pub fn format_files(host: &dyn Host, repo: &Path, files: &[PathBuf]) -> Result<(), Fail> {
    if files.is_empty() {
        return Ok(());
    }
    let config = repo.join("rustfmt.toml");
    for chunk in chunks(files) {
        let mut args = vec![
            "--edition".to_string(),
            "2024".to_string(),
            "--config-path".to_string(),
            config.display().to_string(),
        ];
        for file in &chunk {
            args.push(file.display().to_string());
        }
        let spec = crate::exec::CommandSpec::new("rustfmt", args, repo);
        match host.run(&spec) {
            Err(err) if err.code == "TOOL_MISSING" => {
                return Err(Fail::new("FMT_TOOL_MISSING", "rustfmt is not on PATH"));
            }
            Err(err) => return Err(err),
            Ok(out) if out.status != 0 => {
                return Err(Fail::new(
                    "FMT_FAIL",
                    format!(
                        "rustfmt exited {}\n{}",
                        out.status,
                        exec::first_lines(&out.stderr, 40)
                    ),
                ));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

fn chunks(files: &[PathBuf]) -> Vec<Vec<&PathBuf>> {
    let mut out = Vec::new();
    let mut current: Vec<&PathBuf> = Vec::new();
    let mut bytes = FIXED_ARGS_BYTES;
    for file in files {
        // Room for the separating space and the quotes CreateProcess adds
        // around an argument containing a space.
        let cost = file.display().to_string().len() + 3;
        if !current.is_empty() && bytes + cost > MAX_RUSTFMT_ARGS_BYTES {
            out.push(std::mem::take(&mut current));
            bytes = FIXED_ARGS_BYTES;
        }
        current.push(file);
        bytes += cost;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Check formatting for every workspace package. This is the Windows-safe
/// equivalent of `cargo fmt --all -- --check`: cargo-fmt still runs once per
/// package (the same underlying check), avoiding one oversized rustfmt argv.
pub fn check_workspace(host: &dyn Host, repo: &Path) -> Result<usize, Fail> {
    let metadata = exec::ok_stdout(
        host,
        crate::exec::CommandSpec::new(
            "cargo",
            ["metadata", "--no-deps", "--format-version", "1"],
            repo,
        )
        .quiet(),
        "FMT_METADATA_FAIL",
    )?;
    let parsed = crate::json::Json::parse(&metadata).map_err(|error| {
        Fail::new(
            "FMT_METADATA_FAIL",
            format!("invalid metadata JSON: {error}"),
        )
    })?;
    let packages = parsed
        .get("packages")
        .and_then(crate::json::Json::as_arr)
        .ok_or_else(|| Fail::new("FMT_METADATA_FAIL", "cargo metadata has no packages array"))?;
    let members: Vec<&str> = parsed
        .get("workspace_members")
        .and_then(crate::json::Json::as_arr)
        .map(|ids| ids.iter().filter_map(crate::json::Json::as_str).collect())
        .unwrap_or_default();
    let mut checked = 0usize;
    for package in packages {
        let Some(id) = package.get("id").and_then(crate::json::Json::as_str) else {
            continue;
        };
        if !members.is_empty() && !members.contains(&id) {
            continue;
        }
        let Some(name) = package.get("name").and_then(crate::json::Json::as_str) else {
            continue;
        };
        let spec =
            crate::exec::CommandSpec::new("cargo", ["fmt", "-p", name, "--", "--check"], repo);
        let out = host.run(&spec).map_err(|err| {
            if err.code == "TOOL_MISSING" {
                Fail::new("FMT_TOOL_MISSING", "cargo is not on PATH")
            } else {
                err
            }
        })?;
        if out.status != 0 {
            return Err(Fail::new(
                "FMT_FAIL",
                format!(
                    "cargo fmt -p {name} -- --check exited {}\n{}",
                    out.status,
                    exec::first_lines(&out.stderr, 40)
                ),
            ));
        }
        checked += 1;
    }
    if checked == 0 {
        return Err(Fail::new(
            "FMT_METADATA_FAIL",
            "no workspace packages found",
        ));
    }
    Ok(checked)
}
