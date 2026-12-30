//! Deterministic execution-efficiency gate.
//!
//! Runs offline only: no paid provider is contacted. The gates pin the
//! provider-visible fixed input surface (control prefix + tool definitions),
//! prefix-cache stability across an in-turn tool round, the prompt surface
//! budget, and schema-compaction equivalence. `--out DIR` writes the measured
//! JSON artifacts for inspection or before/after comparison.

use std::path::{Path, PathBuf};

use crate::error::{Fail, Report};
use crate::exec::{self, CommandSpec, Host};

const USAGE: &str = "Usage: ./dev efficiency [--out DIR]";

pub fn dispatch(host: &dyn Host, repo: &Path, args: &[String]) -> Result<Report, Fail> {
    let mut out_dir: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--out" => {
                index += 1;
                let dir = args.get(index).ok_or_else(|| Fail::new("USAGE", USAGE))?;
                let path = PathBuf::from(dir);
                out_dir = Some(if path.is_absolute() {
                    path
                } else {
                    repo.join(path)
                });
            }
            other => {
                return Err(Fail::new(
                    "USAGE",
                    format!("{USAGE}\nunknown argument: {other}"),
                ));
            }
        }
        index += 1;
    }

    let mut lines = Vec::new();
    let gates: [(&str, &[&str]); 17] = [
        (
            "fixed-input surface and prefix stability (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "execution_efficiency_surface",
                "--",
                "--test-threads=1",
            ],
        ),
        (
            "prompt surface budget (leveler-agent)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-agent",
                "--test",
                "prompt_surface_budget",
            ],
        ),
        (
            "progress and repetition controls (leveler-agent)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-agent",
                "--test",
                "progress_controls",
                "--",
                "--test-threads=1",
            ],
        ),
        (
            "bot tool schema contract (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--lib",
                "bot::tools::schema_tests",
            ],
        ),
        (
            "schema compaction equivalence (leveler-tools)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-tools",
                "--lib",
                "schema_noise_is_compacted_without_changing_validation",
            ],
        ),
        (
            "write no-op and edit contract (leveler-tools)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-tools",
                "--lib",
                "tools::write::tests::rewriting_identical_content_reports_no_change_without_a_mutation",
            ],
        ),
        (
            "DeepSeek official protocol contract (leveler-provider, offline)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-provider",
                "--test",
                "deepseek_official_contract",
            ],
        ),
        (
            "memory capture boundary policy (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--lib",
                "memory::capture::tests::capture_boundary_waits_for_batch_quiet_or_max_delay",
            ],
        ),
        (
            "assist suggestion cache replay (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "assist_suggestion_dedup",
            ],
        ),
        (
            "memory facts independent of mindspace (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "memory_mindspace_decoupling",
                "explicit_remember_writes_vault_markdown_and_recalls_in_a_new_session",
            ],
        ),
        (
            "no fixed per-turn capture or idle memory request (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "msm_capture_gating",
            ],
        ),
        (
            "memory scope and permission isolation (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "msm_scope_security",
            ],
        ),
        (
            "incremental memory dream lease and idempotency (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "msm_memory_dream",
            ],
        ),
        (
            "unified memory markdown flow (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "msm_unified_flow",
            ],
        ),
        (
            "legacy memory migration preview/apply/rollback (leveler-cli)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-cli",
                "--test",
                "memory_commands",
                "legacy_memory_preview_apply_idempotency_and_rollback",
            ],
        ),
        (
            "personal assistant global memory readiness (leveler-app)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-app",
                "--test",
                "msm_personal_assistant",
            ],
        ),
        (
            "argument-free markdown memory recovery (leveler-mindspace)",
            &[
                "test",
                "-q",
                "-p",
                "leveler-mindspace",
                "--test",
                "memory_notes",
                "markdown_only_recovery_rebuilds_index_without_rewriting_files",
            ],
        ),
    ];
    for (name, args) in gates {
        let mut spec = CommandSpec::new("cargo", args.iter().copied(), repo).quiet();
        if let Some(dir) = &out_dir {
            std::fs::create_dir_all(dir)
                .map_err(|error| Fail::new("EFFICIENCY_IO", error.to_string()))?;
            spec = spec
                .env("LEVELER_EFFICIENCY_OUT", dir.display().to_string())
                .env("LEVELER_EFFICIENCY_DUMP", "1");
        }
        run_gate(host, &spec, name)?;
        lines.push(format!("{name}: PASS"));
    }

    // Prefix-cache gate runs its own wire-level assertions (5 cases).
    let mut example_args = vec![
        "run".to_string(),
        "-q".to_string(),
        "-p".to_string(),
        "leveler-protocol".to_string(),
        "--example".to_string(),
        "prefix_cache_gate".to_string(),
    ];
    if let Some(dir) = &out_dir {
        example_args.push("--".to_string());
        example_args.push("--out".to_string());
        example_args.push(dir.join("prefix-cache-gate.json").display().to_string());
    }
    let spec = CommandSpec::new("cargo", example_args, repo).quiet();
    run_gate(host, &spec, "prefix cache gate (leveler-protocol)")?;
    lines.push("prefix cache gate (leveler-protocol): PASS".to_string());
    lines.push("efficiency: PASS".to_string());
    Ok(Report::ok(lines.join("\n")))
}

fn run_gate(host: &dyn Host, spec: &CommandSpec, name: &str) -> Result<(), Fail> {
    let out = host.run(spec).map_err(|err| {
        if err.code == "TOOL_MISSING" {
            Fail::new("TOOL_MISSING", format!("{name}: cargo is not on PATH"))
        } else {
            err
        }
    })?;
    if out.status == 0 {
        return Ok(());
    }
    Err(Fail::new(
        "EFFICIENCY_FAIL",
        format!(
            "{name}: exited {}\n{}\n{}",
            out.status,
            exec::tail(&out.stdout, 40),
            exec::tail(&out.stderr, 40)
        ),
    ))
}
