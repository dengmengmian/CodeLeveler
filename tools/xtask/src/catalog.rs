//! `./dev catalog ...` — model catalog lifecycle tooling.
//!
//! The implementation lives in the `leveler catalog` CLI so it reuses the same
//! discovery stack, registry and resolver the runtime uses. This wrapper only
//! exposes it through the project's development entry point and makes the
//! release master run the deterministic integrity gate and the structured
//! provider-qualification gate before building the candidate.

use std::collections::BTreeSet;
use std::path::Path;

use crate::error::{Fail, Report};
use crate::exec::{CommandSpec, Host};
use crate::json::Json;

const SUBCOMMANDS: &[&str] = &["validate", "check", "refresh", "qualify"];

pub fn dispatch(host: &dyn Host, repo: &Path, args: &[String]) -> Result<Report, Fail> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(Fail::new(
            "UNKNOWN_COMMAND",
            "usage: ./dev catalog <validate|check|refresh> [--offline] [--json]",
        )
        .exit(2));
    };
    if !SUBCOMMANDS.contains(&subcommand) {
        return Err(Fail::new(
            "UNKNOWN_COMMAND",
            format!("unknown catalog subcommand `{subcommand}`; usage: ./dev catalog <validate|check|refresh> [--offline] [--json]"),
        )
        .exit(2));
    }
    let spec = catalog_spec(repo, subcommand, &args[1..]);
    let out = host.run(&spec).map_err(|err| {
        if err.code == "TOOL_MISSING" {
            Fail::new("TOOL_MISSING", "catalog: cargo is not on PATH")
        } else {
            err
        }
    })?;
    let stdout = out.stdout.trim_end().to_string();
    let stderr = out.stderr.trim_end().to_string();
    if out.status != 0 {
        let detail = if stderr.is_empty() {
            stdout
        } else {
            format!("{stdout}\n{stderr}")
        };
        return Err(Fail::new(
            "CATALOG_BLOCK",
            format!("catalog {subcommand} exited {}\n{detail}", out.status),
        ));
    }
    Ok(Report::ok(stdout))
}

/// Reject duplicate object keys anywhere in the structured gate output. The
/// CLI emits one document; a duplicated state field must never be silently
/// collapsed into its last or first value.
fn reject_duplicate_keys(value: &Json, path: &str) -> Result<(), String> {
    match value {
        Json::Obj(pairs) => {
            let mut seen = BTreeSet::new();
            for (key, nested) in pairs {
                if !seen.insert(key.as_str()) {
                    return Err(format!("duplicate key `{key}` at {path}"));
                }
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                reject_duplicate_keys(nested, &child)?;
            }
        }
        Json::Arr(items) => {
            for (index, item) in items.iter().enumerate() {
                reject_duplicate_keys(item, &format!("{path}.{index}"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Run one catalog subcommand in its structured JSON mode and parse exactly one
/// document. Any nonzero exit, empty/extra output, malformed JSON, or duplicate
/// key is a fail-closed gate failure.
fn run_catalog_json(host: &dyn Host, repo: &Path, subcommand: &str) -> Result<Json, Fail> {
    let spec = catalog_spec(repo, subcommand, &["--json".to_string()]);
    let out = host.run(&spec).map_err(|err| {
        if err.code == "TOOL_MISSING" {
            Fail::new("TOOL_MISSING", "catalog: cargo is not on PATH")
        } else {
            err
        }
    })?;
    let stdout = out.stdout.trim().to_string();
    let stderr = out.stderr.trim_end().to_string();
    if out.status != 0 {
        let detail = if stderr.is_empty() {
            stdout
        } else {
            format!("{stdout}\n{stderr}")
        };
        return Err(Fail::new(
            "CATALOG_BLOCK",
            format!("catalog {subcommand} exited {}\n{detail}", out.status),
        ));
    }
    if stdout.is_empty() {
        return Err(Fail::new(
            "CATALOG_BLOCK",
            format!("catalog {subcommand} produced no structured output (fail-closed)"),
        ));
    }
    let value = Json::parse(&stdout).map_err(|error| {
        Fail::new(
            "CATALOG_BLOCK",
            format!("catalog {subcommand} produced invalid JSON (fail-closed): {error}\n{stdout}"),
        )
    })?;
    reject_duplicate_keys(&value, "").map_err(|error| {
        Fail::new(
            "CATALOG_BLOCK",
            format!("catalog {subcommand} produced ambiguous JSON (fail-closed): {error}"),
        )
    })?;
    Ok(value)
}

fn require_str<'a>(value: &'a Json, path: &str, what: &str) -> Result<&'a str, Fail> {
    value.path_str(path).ok_or_else(|| {
        Fail::new(
            "CATALOG_BLOCK",
            format!("catalog {what} is missing required field `{path}` (fail-closed)"),
        )
    })
}

const PROVIDER_STATUSES: &[&str] = &[
    "VERIFIED",
    "FAILED",
    "BLOCKED_EXTERNAL",
    "NOT_REQUIRED",
    "STALE",
];

/// Release master hook.
///
/// 1. The deterministic integrity gate (`catalog validate --json`) must report
///    `gate: integrity` and `status: PASS`.
/// 2. The structured catalog check (`catalog check --json`) must report
///    integrity PASS, release policy ALLOW, and a recognized surveillance
///    status. Every provider entry must carry a known status.
///
/// Both steps parse structured JSON and fail closed on missing, duplicated,
/// unknown, malformed, or nonzero-exit output. No human text is parsed.
pub fn release_check(host: &dyn Host, repo: &Path) -> Result<String, Fail> {
    let integrity = run_catalog_json(host, repo, "validate")?;
    let gate = require_str(&integrity, "gate", "validate")?;
    if gate != "integrity" {
        return Err(Fail::new(
            "CATALOG_BLOCK",
            format!("catalog validate reported unexpected gate `{gate}` (fail-closed)"),
        ));
    }
    let status = require_str(&integrity, "status", "validate")?;
    match status {
        "PASS" => {}
        "FAIL" => {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                "catalog integrity gate status FAIL blocks the release",
            ));
        }
        other => {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                format!(
                    "catalog integrity gate reported unrecognized status `{other}` (fail-closed)"
                ),
            ));
        }
    }

    let check = run_catalog_json(host, repo, "check")?;
    let schema = require_str(&check, "schema", "check")?;
    if schema != "leveler.catalog.gate.v1" {
        return Err(Fail::new(
            "CATALOG_BLOCK",
            format!("catalog check reported unexpected schema `{schema}` (fail-closed)"),
        ));
    }
    let integrity_status = require_str(&check, "integrity.status", "check")?;
    if integrity_status != "PASS" {
        return Err(Fail::new(
            "CATALOG_BLOCK",
            format!("catalog integrity gate status {integrity_status} blocks the release"),
        ));
    }
    let decision = require_str(&check, "release_policy.decision", "check")?;
    match decision {
        "ALLOW" => {}
        "BLOCK" => {
            let reasons = check
                .path("release_policy.reasons")
                .and_then(Json::as_arr)
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(|entry| entry.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .unwrap_or_default();
            return Err(Fail::new(
                "CATALOG_BLOCK",
                format!("catalog release policy BLOCK\n{reasons}"),
            ));
        }
        other => {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                format!(
                    "catalog release policy reported unrecognized decision `{other}` (fail-closed)"
                ),
            ));
        }
    }
    let surveillance = require_str(&check, "surveillance.status", "check")?;
    match surveillance {
        "COMPLETE" | "INCOMPLETE" => {}
        "FAILED" => {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                "catalog surveillance status FAILED blocks the release",
            ));
        }
        other => {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                format!(
                    "catalog surveillance reported unrecognized status `{other}` (fail-closed)"
                ),
            ));
        }
    }
    let providers = check
        .path("providers")
        .and_then(Json::as_arr)
        .ok_or_else(|| {
            Fail::new(
                "CATALOG_BLOCK",
                "catalog check is missing the structured providers array (fail-closed)",
            )
        })?;
    let mut seen = BTreeSet::new();
    let mut summary = Vec::new();
    for (index, provider) in providers.iter().enumerate() {
        let id = provider.get("id").and_then(Json::as_str).ok_or_else(|| {
            Fail::new(
                "CATALOG_BLOCK",
                format!("catalog check provider[{index}] is missing `id` (fail-closed)"),
            )
        })?;
        if !seen.insert(id.to_string()) {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                format!("catalog check lists duplicate provider `{id}` (fail-closed)"),
            ));
        }
        let status = provider
            .get("status")
            .and_then(Json::as_str)
            .ok_or_else(|| {
                Fail::new(
                    "CATALOG_BLOCK",
                    format!("catalog check provider `{id}` is missing `status` (fail-closed)"),
                )
            })?;
        if !PROVIDER_STATUSES.contains(&status) {
            return Err(Fail::new(
                "CATALOG_BLOCK",
                format!(
                    "catalog check provider `{id}` reported unrecognized status `{status}` (fail-closed)"
                ),
            ));
        }
        // Three certification dimensions are mandatory in the structured gate
        // (Catalog / Runtime / Product). A report that omits them or claims
        // ALLOW while a required dimension is not VERIFIED is refused rather
        // than trusting the top-level decision alone.
        let qualifications = provider.get("qualifications").ok_or_else(|| {
            Fail::new(
                "CATALOG_BLOCK",
                format!("catalog check provider `{id}` is missing `qualifications` (fail-closed)"),
            )
        })?;
        for dimension in ["catalog", "runtime", "product"] {
            let entry = qualifications.get(dimension).ok_or_else(|| {
                Fail::new(
                    "CATALOG_BLOCK",
                    format!(
                        "catalog check provider `{id}` is missing qualification dimension `{dimension}` (fail-closed)"
                    ),
                )
            })?;
            let dim_status = entry.get("status").and_then(Json::as_str).ok_or_else(|| {
                Fail::new(
                    "CATALOG_BLOCK",
                    format!(
                        "catalog check provider `{id}` {dimension} qualification is missing `status` (fail-closed)"
                    ),
                )
            })?;
            if !PROVIDER_STATUSES.contains(&dim_status) {
                return Err(Fail::new(
                    "CATALOG_BLOCK",
                    format!(
                        "catalog check provider `{id}` reported unrecognized {dimension} qualification status `{dim_status}` (fail-closed)"
                    ),
                ));
            }
            let dim_required = entry
                .get("required")
                .and_then(Json::as_bool)
                .ok_or_else(|| {
                    Fail::new(
                        "CATALOG_BLOCK",
                        format!(
                            "catalog check provider `{id}` {dimension} qualification is missing boolean `required` (fail-closed)"
                        ),
                    )
                })?;
            if entry.get("reason").and_then(Json::as_str).is_none() {
                return Err(Fail::new(
                    "CATALOG_BLOCK",
                    format!(
                        "catalog check provider `{id}` {dimension} qualification is missing `reason` (fail-closed)"
                    ),
                ));
            }
            if dim_status == "FAILED" {
                return Err(Fail::new(
                    "CATALOG_BLOCK",
                    format!(
                        "catalog check provider `{id}` {dimension} qualification FAILED blocks the release"
                    ),
                ));
            }
            if dim_required && dim_status != "VERIFIED" {
                return Err(Fail::new(
                    "CATALOG_BLOCK",
                    format!(
                        "catalog check provider `{id}` requires {dimension} qualification but status is {dim_status} (fail-closed)"
                    ),
                ));
            }
        }
        summary.push(format!("{id}={status}"));
    }
    Ok(format!(
        "catalog integrity: PASS; release policy: ALLOW; surveillance: {surveillance}; providers: {}",
        summary.join(", ")
    ))
}

fn catalog_spec(repo: &Path, subcommand: &str, rest: &[String]) -> CommandSpec {
    let mut args = vec![
        "run".to_string(),
        "-q".to_string(),
        "-p".to_string(),
        "leveler-cli".to_string(),
        "--bin".to_string(),
        "leveler".to_string(),
        "--".to_string(),
        "--repo".to_string(),
        repo.display().to_string(),
        "catalog".to_string(),
        subcommand.to_string(),
    ];
    args.extend(rest.iter().cloned());
    CommandSpec::new("cargo", args, repo).quiet()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{FakeHost, ProcessOut};

    fn reply(status: i32, stdout: &str, stderr: &str) -> Result<ProcessOut, Fail> {
        Ok(ProcessOut {
            status,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        })
    }

    const VALIDATE_PASS: &str =
        r#"{"schema":"leveler.catalog.integrity.v1","gate":"integrity","status":"PASS"}"#;
    const CHECK_PASS: &str = r#"{"schema":"leveler.catalog.gate.v1","status":"PASS","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW","reasons":[]},"surveillance":{"status":"INCOMPLETE"},"providers":[{"id":"openai","status":"BLOCKED_EXTERNAL","required":false,"qualifications":{"catalog":{"status":"BLOCKED_EXTERNAL","required":false,"reason":"no creds"},"runtime":{"status":"BLOCKED_EXTERNAL","required":false,"reason":"no creds"},"product":{"status":"BLOCKED_EXTERNAL","required":false,"reason":"no creds"}}},{"id":"bigmodel","status":"VERIFIED","required":false,"qualifications":{"catalog":{"status":"VERIFIED","required":false,"reason":"listing ok"},"runtime":{"status":"VERIFIED","required":false,"reason":"probe ok"},"product":{"status":"VERIFIED","required":false,"reason":"product ok"}}}]}"#;

    fn provider_json(id: &str, status: &str, required: bool) -> String {
        format!(
            r#"{{"id":"{id}","status":"{status}","required":{required},"qualifications":{{"catalog":{{"status":"{status}","required":{required},"reason":"test"}},"runtime":{{"status":"{status}","required":{required},"reason":"test"}},"product":{{"status":"{status}","required":{required},"reason":"test"}}}}}}"#
        )
    }

    fn check_json(decision: &str, surveillance: &str, providers: &[String]) -> String {
        format!(
            r#"{{"schema":"leveler.catalog.gate.v1","status":"FAIL","integrity":{{"status":"PASS"}},"release_policy":{{"decision":"{decision}","reasons":["x"]}},"surveillance":{{"status":"{surveillance}"}},"providers":[{}]}}"#,
            providers.join(",")
        )
    }

    fn release_host(validate: &'static str, check: &'static str) -> FakeHost {
        FakeHost::new(move |spec| {
            assert!(spec.args.iter().any(|arg| arg == "--json"));
            if spec.args.iter().any(|arg| arg == "validate") {
                reply(0, validate, "")
            } else {
                reply(0, check, "")
            }
        })
    }

    #[test]
    fn dispatch_forwards_catalog_subcommand_and_returns_output_once() {
        let host = FakeHost::new(|spec| {
            assert_eq!(spec.program, "cargo");
            assert!(spec.args.iter().any(|arg| arg == "catalog"));
            assert!(spec.args.iter().any(|arg| arg == "validate"));
            assert!(spec.quiet, "catalog output must not be echoed twice");
            reply(0, "Model catalog validation\n  status: PASS\n", "")
        });
        let report = dispatch(&host, Path::new("/tmp/repo"), &["validate".to_string()])
            .expect("PASS dispatches");
        assert!(report.text.contains("status: PASS"), "{}", report.text);
    }

    #[test]
    fn block_exit_status_becomes_catalog_block_failure() {
        let host = FakeHost::new(|_| reply(2, "Model catalog check\n  BLOCK: bad preset\n", ""));
        let err = dispatch(&host, Path::new("/tmp/repo"), &["check".to_string()])
            .expect_err("BLOCK must fail");
        assert_eq!(err.code, "CATALOG_BLOCK");
        assert!(err.to_string().contains("BLOCK: bad preset"), "{err}");
    }

    #[test]
    fn release_check_reports_structured_integrity_policy_and_provider_statuses() {
        let host = release_host(VALIDATE_PASS, CHECK_PASS);
        let line = release_check(&host, Path::new("/tmp/repo")).expect("PASS releases");
        assert!(line.contains("catalog integrity: PASS"), "{line}");
        assert!(line.contains("release policy: ALLOW"), "{line}");
        assert!(line.contains("surveillance: INCOMPLETE"), "{line}");
        assert!(line.contains("openai=BLOCKED_EXTERNAL"), "{line}");
        assert!(line.contains("bigmodel=VERIFIED"), "{line}");
    }

    #[test]
    fn release_check_blocks_on_integrity_failure_policy_block_and_failed_surveillance() {
        let failed =
            r#"{"schema":"leveler.catalog.integrity.v1","gate":"integrity","status":"FAIL"}"#;
        let host = release_host(failed, CHECK_PASS);
        let err = release_check(&host, Path::new("/tmp/repo")).expect_err("FAIL blocks");
        assert_eq!(err.code, "CATALOG_BLOCK", "{err}");

        let blocked = r#"{"schema":"leveler.catalog.gate.v1","status":"FAIL","integrity":{"status":"PASS"},"release_policy":{"decision":"BLOCK","reasons":["required provider `openai` is BLOCKED_EXTERNAL"]},"surveillance":{"status":"INCOMPLETE"},"providers":[{"id":"openai","status":"BLOCKED_EXTERNAL","required":true}]}"#;
        let host = release_host(VALIDATE_PASS, blocked);
        let err = release_check(&host, Path::new("/tmp/repo")).expect_err("policy BLOCK blocks");
        assert_eq!(err.code, "CATALOG_BLOCK", "{err}");
        assert!(err.to_string().contains("required provider"), "{err}");

        let surveillance_failed = &check_json(
            "ALLOW",
            "FAILED",
            &[provider_json("openai", "VERIFIED", true)],
        );
        let host = release_host(
            VALIDATE_PASS,
            Box::leak(surveillance_failed.clone().into_boxed_str()),
        );
        let err =
            release_check(&host, Path::new("/tmp/repo")).expect_err("FAILED surveillance blocks");
        assert_eq!(err.code, "CATALOG_BLOCK", "{err}");
    }

    #[test]
    fn release_check_fails_closed_on_fragile_structured_states() {
        for (validate, check, label) in [
            ("", "", "empty"),
            ("{}", CHECK_PASS, "missing validate gate/status"),
            (
                r#"{"gate":"integrity","status":"PASS","status":"PASS"}"#,
                CHECK_PASS,
                "duplicate validate status",
            ),
            (
                VALIDATE_PASS,
                r#"{"schema":"leveler.catalog.gate.v1"}"#,
                "missing check fields",
            ),
            (
                VALIDATE_PASS,
                r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"MAYBE"},"surveillance":{"status":"INCOMPLETE"},"providers":[]}"#,
                "unknown decision",
            ),
            (
                VALIDATE_PASS,
                r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"GREEN"},"providers":[]}"#,
                "unknown surveillance",
            ),
            (
                VALIDATE_PASS,
                r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"COMPLETE"},"providers":[{"id":"openai","status":"MAYBE"}]}"#,
                "unknown provider status",
            ),
            (
                VALIDATE_PASS,
                r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"COMPLETE"},"providers":[{"id":"openai","status":"VERIFIED","qualifications":{"catalog":{"status":"VERIFIED","required":true,"reason":"t"},"runtime":{"status":"VERIFIED","required":true,"reason":"t"},"product":{"status":"VERIFIED","required":true,"reason":"t"}}},{"id":"openai","status":"VERIFIED","qualifications":{"catalog":{"status":"VERIFIED","required":true,"reason":"t"},"runtime":{"status":"VERIFIED","required":true,"reason":"t"},"product":{"status":"VERIFIED","required":true,"reason":"t"}}}]}"#,
                "duplicate provider",
            ),
            (VALIDATE_PASS, "not json", "malformed JSON"),
            (
                VALIDATE_PASS,
                &format!("{CHECK_PASS}\n{CHECK_PASS}"),
                "duplicate documents",
            ),
        ] {
            let host = release_host(
                Box::leak(validate.to_string().into_boxed_str()),
                Box::leak(check.to_string().into_boxed_str()),
            );
            let err = release_check(&host, Path::new("/tmp/repo"))
                .expect_err(&format!("{label} must block the release"));
            assert_eq!(err.code, "CATALOG_BLOCK", "{label}: {err}");
        }
    }

    #[test]
    fn release_check_blocks_when_either_catalog_command_exits_nonzero() {
        for subcommand in ["validate", "check"] {
            let host = FakeHost::new(move |spec| {
                let is_target = spec.args.iter().any(|arg| arg == subcommand);
                if is_target {
                    reply(2, "{\"gate\":\"integrity\",\"status\":\"FAIL\"}", "boom")
                } else {
                    reply(0, VALIDATE_PASS, "")
                }
            });
            let err = release_check(&host, Path::new("/tmp/repo"))
                .expect_err(&format!("{subcommand} nonzero exit must fail"));
            assert_eq!(err.code, "CATALOG_BLOCK", "{subcommand}: {err}");
        }
    }

    #[test]
    fn release_check_blocks_missing_or_unverified_required_qualification_dimensions() {
        // Omitted qualifications object.
        let missing_dimensions = r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"COMPLETE"},"providers":[{"id":"openai","status":"VERIFIED","required":true}]}"#;
        let host = release_host(VALIDATE_PASS, missing_dimensions);
        let err =
            release_check(&host, Path::new("/tmp/repo")).expect_err("missing qualifications block");
        assert!(
            err.to_string().contains("missing `qualifications`"),
            "{err}"
        );

        // Required runtime dimension blocked while the decision claims ALLOW.
        let unverified_runtime = r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"INCOMPLETE"},"providers":[{"id":"openai","status":"VERIFIED","required":true,"qualifications":{"catalog":{"status":"VERIFIED","required":true,"reason":"listing"},"runtime":{"status":"BLOCKED_EXTERNAL","required":true,"reason":"no creds"},"product":{"status":"VERIFIED","required":true,"reason":"ok"}}}]}"#;
        let host = release_host(VALIDATE_PASS, unverified_runtime);
        let err = release_check(&host, Path::new("/tmp/repo"))
            .expect_err("unverified required runtime blocks");
        assert!(
            err.to_string().contains("requires runtime qualification"),
            "{err}"
        );

        // Runtime FAILED blocks even when the provider was not required.
        let failed_runtime = r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"INCOMPLETE"},"providers":[{"id":"openai","status":"VERIFIED","required":false,"qualifications":{"catalog":{"status":"VERIFIED","required":false,"reason":"listing"},"runtime":{"status":"FAILED","required":false,"reason":"probe failed"},"product":{"status":"VERIFIED","required":false,"reason":"ok"}}}]}"#;
        let host = release_host(VALIDATE_PASS, failed_runtime);
        let err = release_check(&host, Path::new("/tmp/repo")).expect_err("failed runtime blocks");
        assert!(
            err.to_string().contains("runtime qualification FAILED"),
            "{err}"
        );

        // Unknown dimension status is refused.
        let odd_dimension = r#"{"schema":"leveler.catalog.gate.v1","integrity":{"status":"PASS"},"release_policy":{"decision":"ALLOW"},"surveillance":{"status":"COMPLETE"},"providers":[{"id":"openai","status":"VERIFIED","required":false,"qualifications":{"catalog":{"status":"VERIFIED","required":false,"reason":"t"},"runtime":{"status":"MAYBE","required":false,"reason":"t"},"product":{"status":"VERIFIED","required":false,"reason":"t"}}}]}"#;
        let host = release_host(VALIDATE_PASS, odd_dimension);
        let err = release_check(&host, Path::new("/tmp/repo"))
            .expect_err("unknown dimension status blocks");
        assert!(
            err.to_string()
                .contains("unrecognized runtime qualification status"),
            "{err}"
        );
    }
}
