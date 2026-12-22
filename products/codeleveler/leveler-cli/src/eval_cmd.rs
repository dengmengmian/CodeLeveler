//! The `eval` subcommand: run/compare evaluation cases against models and
//! write durable baseline artifacts.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use leveler_agent::StopReason;
use leveler_agent::coding::{ExecutionOverrides, PostEditThroughputMode};
use leveler_app::Application;
use leveler_execution::PermissionProfile;
use leveler_model::{ModelRef, ModelRuntime};
use leveler_project::Layout;

use crate::cli::EvalCommand;
use crate::common::resolve_model;
use crate::output::Line;

fn load_eval_cases(path: &std::path::Path) -> anyhow::Result<Vec<leveler_eval::EvaluationCase>> {
    let cases = leveler_eval::EvaluationCase::load_dir(path)
        .map_err(|e| anyhow::anyhow!("loading cases: {e}"))?;
    if cases.is_empty() {
        anyhow::bail!("no eval cases found");
    }
    Ok(cases)
}

pub(crate) async fn cmd_eval(
    layout: Layout,
    command: EvalCommand,
) -> anyhow::Result<std::process::ExitCode> {
    let config_dir = layout.config_dir.clone();
    match command {
        EvalCommand::Run {
            model,
            cases,
            direct,
            no_verify_gate,
            repetitions,
            json_out,
        } => {
            let app = Application::assemble(layout)?;
            let model_ref = resolve_model(&app, model)?;
            let cases_dir = cases.clone();
            let cases = load_eval_cases(&cases)?;
            let mode = if no_verify_gate {
                "direct-no-verify-gate"
            } else {
                "direct"
            };
            println!("  mode: {mode}");
            let checkpoint = json_out.as_deref().map(checkpoint_path);
            let report = run_eval(
                &config_dir,
                &model_ref,
                &cases,
                direct,
                no_verify_gate,
                repetitions,
                None,
                checkpoint.as_deref(),
            )
            .await;
            print_eval_report(&report);
            if let Some(path) = json_out {
                let doc = leveler_eval::BaselineDocument::from_run(
                    baseline_meta(
                        &cases_dir,
                        mode,
                        repetitions,
                        std::slice::from_ref(&model_ref),
                        &cases,
                    ),
                    report.clone(),
                );
                write_baseline(&path, &doc)?;
            }
            Ok(if report.passed_count() == report.total() {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            })
        }
        EvalCommand::Compare {
            model_a,
            model_b,
            cases,
            repetitions,
            json_out,
        } => {
            let app = Application::assemble(layout)?;
            let a = resolve_model(&app, Some(model_a))?;
            let b = resolve_model(&app, Some(model_b))?;
            let cases_dir = cases.clone();
            let cases = load_eval_cases(&cases)?;
            let checkpoint = json_out.as_deref().map(checkpoint_path);
            let cp = checkpoint.as_deref();
            let report_a =
                run_eval(&config_dir, &a, &cases, false, false, repetitions, None, cp).await;
            let report_b =
                run_eval(&config_dir, &b, &cases, false, false, repetitions, None, cp).await;
            print_eval_report(&report_a);
            print_eval_report(&report_b);
            let cmp = leveler_eval::Comparison::of(&report_a, &report_b);
            println!("{}", Line::heading("Model gap"));
            println!("  {} : {:.0}%", cmp.a, cmp.a_rate * 100.0);
            println!("  {} : {:.0}%", cmp.b, cmp.b_rate * 100.0);
            println!("  gap : {:.0} percentage points", cmp.model_gap * 100.0);

            println!("\n{}", Line::heading("Effort gap"));
            if cmp.paired_cases == 0 {
                println!("  no case passed under both models — nothing comparable");
            } else {
                println!("  over {} case(s) both models passed:", cmp.paired_cases);
                println!("  {} : {:.1} rounds", cmp.a, cmp.a_avg_rounds);
                println!("  {} : {:.1} rounds", cmp.b, cmp.b_avg_rounds);
                println!("  gap : {:+.1} rounds", cmp.effort_gap);
                if cmp.model_gap == 0.0 {
                    println!(
                        "  (completion is saturated at {:.0}% — the case set no longer \
                         separates these models on pass/fail; only effort does)",
                        cmp.a_rate * 100.0
                    );
                }
            }
            if let Some(path) = json_out {
                let doc = leveler_eval::BaselineDocument::from_compare(
                    baseline_meta(
                        &cases_dir,
                        "direct",
                        repetitions,
                        &[a.clone(), b.clone()],
                        &cases,
                    ),
                    report_a,
                    report_b,
                );
                write_baseline(&path, &doc)?;
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        EvalCommand::Ablate {
            knob,
            model,
            cases,
            direct,
            repetitions,
            json_out,
        } => {
            let app = Application::assemble(layout)?;
            let model_ref = resolve_model(&app, model)?;
            let cases_dir = cases.clone();
            let cases = load_eval_cases(&cases)?;
            let (ablated_overrides, before, after) = ablation_overrides(&knob)?;
            // Eval always uses the direct tool loop; --direct is a no-op compat flag.
            let mode = "direct";
            println!("  mode: {mode}");
            println!(
                "  ablation: {knob} = {before} (control) vs {after} (ablated), single variable"
            );

            let checkpoint = json_out.as_deref().map(checkpoint_path);
            let cp = checkpoint.as_deref();
            let control = run_eval(
                &config_dir,
                &model_ref,
                &cases,
                direct,
                false,
                repetitions,
                None,
                cp,
            )
            .await;
            let ablated = run_eval(
                &config_dir,
                &model_ref,
                &cases,
                direct,
                false,
                repetitions,
                Some(&ablated_overrides),
                cp,
            )
            .await;
            print_eval_report(&control);
            print_eval_report(&ablated);

            let verdict = leveler_eval::Ablation::of(&knob, &control, &ablated);
            println!("\n{}", Line::heading(&format!("Ablation: {knob}")));
            println!(
                "  control ({knob}={before}) : {:.0}%",
                verdict.control_rate * 100.0
            );
            println!(
                "  ablated ({knob}={after}) : {:.0}%",
                verdict.ablated_rate * 100.0
            );
            println!(
                "  rate delta : {:+.1}pp{}",
                verdict.rate_delta * 100.0,
                if verdict.rate_delta < 0.0 {
                    "  (the knob is saving cases)"
                } else if verdict.rate_delta > 0.0 {
                    "  (the knob is costing cases)"
                } else {
                    ""
                }
            );
            let list = |cases: &[String]| {
                if cases.is_empty() {
                    "(none)".to_string()
                } else {
                    cases.join(", ")
                }
            };
            println!("  saved by knob : {}", list(&verdict.saved_by_knob));
            println!("  hurt by knob  : {}", list(&verdict.hurt_by_knob));
            if !verdict.discarded_cases.is_empty() {
                println!(
                    "  discarded (infrastructure died in one arm — not knob evidence): {}",
                    verdict.discarded_cases.join(", ")
                );
            }
            if verdict.paired_cases == 0 {
                println!("  rounds: no case passed under both arms — nothing comparable");
            } else {
                println!(
                    "  rounds over {} paired case(s): control {:.1}, ablated {:.1}, delta {:+.1}",
                    verdict.paired_cases,
                    verdict.control_avg_rounds,
                    verdict.ablated_avg_rounds,
                    verdict.rounds_delta
                );
            }

            if let Some(path) = json_out {
                let doc = leveler_eval::BaselineDocument::from_compare(
                    baseline_meta(
                        &cases_dir,
                        &format!("{mode}-ablate-{knob}"),
                        repetitions,
                        std::slice::from_ref(&model_ref),
                        &cases,
                    ),
                    control,
                    ablated,
                );
                write_baseline(&path, &doc)?;
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        EvalCommand::Trend { history, out } => run_trend(&history, out),
    }
}

/// Build the version-over-version trend from a directory of run baselines.
/// Reuses the existing `--json-out` artifacts rather than introducing another
/// result format.
fn run_trend(
    history: &std::path::Path,
    out: Option<std::path::PathBuf>,
) -> anyhow::Result<std::process::ExitCode> {
    let entries = std::fs::read_dir(history)
        .map_err(|e| anyhow::anyhow!("reading history dir {}: {e}", history.display()))?;
    let mut points = Vec::new();
    let mut skipped = 0usize;
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        match leveler_eval::BaselineDocument::load_json(&path) {
            Ok(doc) => match doc.trend_point() {
                Some(p) => points.push(p),
                // Compare artifacts have no single score — expected, not an error.
                None => skipped += 1,
            },
            Err(e) => {
                eprintln!(
                    "  {} skipping {}: {e}",
                    console::style("!").yellow(),
                    path.display()
                );
                skipped += 1;
            }
        }
    }
    if points.is_empty() {
        anyhow::bail!(
            "no run baselines with a quality score in {} \
             (write some with `leveler eval run --cases <DIR> --json-out \
              {}/<version>.json`)",
            history.display(),
            history.display()
        );
    }
    let report = leveler_eval::TrendReport::from_points(points);
    let markdown = report.render_markdown();
    match out {
        Some(path) => {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&path, &markdown)
                .map_err(|e| anyhow::anyhow!("writing {}: {e}", path.display()))?;
            println!(
                "  {} {} ({} version(s), {} skipped)",
                console::style("trend").dim(),
                path.display(),
                report.points.len(),
                skipped
            );
        }
        None => print!("{markdown}"),
    }
    // A regression is a soft signal here (reporting tool, not a gate): surface it
    // but exit 0 so CI can decide the policy.
    for r in report.regressions() {
        println!(
            "  {} regression {} → {}: {} points",
            console::style("⚠").red().bold(),
            r.from_version,
            r.to_version,
            r.score_delta
        );
    }
    Ok(std::process::ExitCode::SUCCESS)
}

/// Flip one boolean policy knob in place; returns `(before, after)` for the
/// run banner. The knob names mirror the `configs/policies/*.yaml` fields.
/// Build the ablated arm's overrides for one knob: exactly one resolver input
/// flipped away from its default. Legacy `require_*` names stay as aliases so
/// existing scripts keep working.
///
/// Resolve an ablation knob into an override pair.
///
/// A knob must name a resolver input the ablated arm actually flips. The two
/// legacy names never do: that harness behaviour was deleted rather than
/// measured, and a knob that resolves to "no change" would make an experiment
/// report noise as a result. `investigation_batching` is a live knob.
fn ablation_overrides(knob: &str) -> anyhow::Result<(ExecutionOverrides, bool, bool)> {
    match knob {
        // The independent-observation batching soft policy. Control is
        // production (guidance absent); ablated adds it. Nothing else changes —
        // same model, same reasoning effort, same tool schemas, same runtime:
        // the parallel read-only batch itself is not touched.
        "investigation_batching" => Ok((
            ExecutionOverrides {
                investigation_batching: Some(true),
                ..ExecutionOverrides::default()
            },
            false,
            true,
        )),
        // The post-edit action-throughput soft policy. Control is production
        // (guidance absent); ablated activates it only after the run's first
        // effective mutation, so pre-edit behavior is byte-identical. Same
        // model, same reasoning effort, same tool schemas, same runtime.
        "post_edit_action_throughput" => Ok((
            ExecutionOverrides {
                post_edit_action_throughput: Some(PostEditThroughputMode::PostEdit),
                ..ExecutionOverrides::default()
            },
            false,
            true,
        )),
        // Both mechanisms were removed: plan enforcement and the identical-call
        // loop guard were harness behaviour aimed at the model's reasoning, not
        // rails the runtime needs (`docs/ARCHITECTURE.md` §1.1). An experiment
        // that ablates a mechanism which no longer exists would run two
        // identical arms and report the difference as a result, so this fails
        // instead of accepting the knob and doing nothing.
        "explicit_plan" | "require_explicit_plan" => anyhow::bail!(
            "`{knob}` no longer exists: plan enforcement was removed, so there is \
             nothing to ablate. `update_plan` remains available to the model."
        ),
        "repeated_read_guard" | "progress_guards" => anyhow::bail!(
            "`{knob}` no longer exists: the identical-call loop guard was removed, \
             and the no-progress stop it fed is now unconditional."
        ),
        _ => anyhow::bail!("unknown knob `{knob}` — no ablatable knob remains"),
    }
}

/// The per-case checkpoint file that shadows a baseline: `x.json` → `x.partial.jsonl`.
fn checkpoint_path(json_out: &std::path::Path) -> std::path::PathBuf {
    json_out.with_extension("partial.jsonl")
}

/// Build baseline metadata for a durable eval artifact.
fn baseline_meta(
    cases_dir: &std::path::Path,
    mode: &str,
    repetitions: u32,
    models: &[ModelRef],
    cases: &[leveler_eval::EvaluationCase],
) -> leveler_eval::BaselineMeta {
    let repository_cases = cases.iter().filter(|case| case.repo.is_some()).count();
    leveler_eval::BaselineMeta {
        created_at: utc_now_rfc3339(),
        git_sha: git_head_sha(),
        cases_dir: cases_dir.display().to_string(),
        mode: mode.to_string(),
        repetitions,
        model_refs: models.iter().map(ToString::to_string).collect(),
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        context: leveler_eval::BaselineContext {
            case_count: cases.len(),
            repository_cases,
            synthetic_cases: cases.len().saturating_sub(repository_cases),
        },
    }
}

fn write_baseline(
    path: &std::path::Path,
    doc: &leveler_eval::BaselineDocument,
) -> anyhow::Result<()> {
    doc.write_json(path)
        .map_err(|e| anyhow::anyhow!("writing --json-out {}: {e}", path.display()))?;
    println!("  {} {}", console::style("json-out").dim(), path.display());
    Ok(())
}

fn utc_now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Best-effort `git rev-parse HEAD` from the process CWD (empty tree → None).
fn git_head_sha() -> Option<String> {
    let out = leveler_core::git_stdout(std::path::Path::new("."), &["rev-parse", "HEAD"])?;
    let s = out.trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn scrub_command_env(command: &mut std::process::Command) {
    command.env_clear();
    command.envs(leveler_core::scrubbed_environment());
}

/// Bytes persisted per acceptance stream. The tail carries the assertion message
/// that stopped the script; the head names what ran. The middle is dropped, so
/// an acceptance script that forgets to redirect a full test suite cannot grow
/// the artifact without bound.
const EXPECT_OUTPUT_TAIL_BYTES: usize = 4 * 1024;
const EXPECT_OUTPUT_HEAD_BYTES: usize = 1024;

/// Bound one captured stream. `None` when nothing was written, so a passing or
/// silent command adds no field. Truncation keeps a head and a tail with an
/// explicit marker naming how much was omitted.
fn bounded_expect_output(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= EXPECT_OUTPUT_TAIL_BYTES {
        return Some(trimmed.to_string());
    }
    let head_end = floor_char_boundary(trimmed, EXPECT_OUTPUT_HEAD_BYTES);
    let tail_start = ceil_char_boundary(
        trimmed,
        trimmed.len() - (EXPECT_OUTPUT_TAIL_BYTES - EXPECT_OUTPUT_HEAD_BYTES),
    );
    Some(format!(
        "{}\n…[{} bytes omitted]…\n{}",
        &trimmed[..head_end],
        tail_start - head_end,
        &trimmed[tail_start..]
    ))
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut at = index.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn ceil_char_boundary(text: &str, index: usize) -> usize {
    let mut at = index.min(text.len());
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// Run every case against one model in an isolated temp repo.
///
/// `checkpoint` (when set) receives one JSON line per finished case. A Hard-set
/// run is hours long; without it, an interrupt anywhere before the final write
/// loses every completed case. The file is append-only and self-describing, so
/// a killed run's cases can still be recovered and compared.
/// Serial number for one `run_eval_case` invocation in this process.
///
/// Workspace identity has to be per *execution*, not per case: `compare` runs
/// two models and `ablate` runs control and treatment, each calling `run_eval`
/// again in the same process, so `case + pid + repetition` still collides.
static EXECUTION_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_execution_seq() -> u64 {
    EXECUTION_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// Where one case execution does its work.
///
/// Every execution gets its own directory. The path used to be
/// `<case>-<pid>`, and `run_eval_case` wipes its directory on entry, so three
/// repetitions of a case in one process each deleted the previous one's tree —
/// including under `LEVELER_EVAL_KEEP_WORKSPACE=1`, which only governs cleanup
/// at the end. Nothing noticed while a run was scored by its exit status, and
/// it becomes fatal the moment anything needs the tree a *particular* run left
/// behind, which per-obligation implementation coverage does.
///
/// The case id and pid stay in the name because they are what a human looks
/// for; `exec` and `r` are what make it unique.
fn case_workspace(case_id: &str, pid: u32, execution: u64, repetition: u32) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "leveler-eval-{case_id}-{pid}-exec{execution}-r{repetition}"
    ))
}

/// Put the answers out of reach of every command the agent can run.
///
/// A benchmark keeps its answer key on the same machine as the thing it is
/// grading: case definitions with their hidden relevant/impact paths, the
/// hidden acceptance scripts, the pristine fixture a workspace was cloned
/// from, and this run's own event log. `read` already refuses paths
/// outside the workspace — but an eval run was observed reaching all of it
/// with `cat`, `git -C`, `python3` and `sqlite3` after finding the host path,
/// which is what a tool-layer guard cannot prevent.
///
/// So the boundary moves below the command, into the sandbox profile, where it
/// is enforced on the resolved path and does not care which tool asked. The
/// workspace, the toolchain and the scratch space are untouched; agents keep
/// full `git log`/`show`/`blame`/`diff` and normal builds inside the clone.
///
/// Sealed once, before any case runs; every command built afterwards carries it.
fn seal_eval_answer_keys() {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    // The repository this harness was launched from: cases, fixtures, hidden
    // acceptance, and the source of the agent grading itself.
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    // Session/event storage — the run's own transcript, which carries the task,
    // the tool history, and enough to reconstruct the setup. Sealed by the
    // subdirectory, not by `~/.leveler` as a whole: the toolchain cache lives
    // in that tree too, and sealing it stops `go build` from working at all.
    // Via LevelerHome so LEVELER_HOME is honoured and the canonical layout is
    // sealed (the toolchain cache under the same tree is deliberately NOT sealed).
    let home = leveler_core::LevelerHome::resolve(leveler_core::environment());
    roots.push(home.projects_dir());
    roots.push(home.config_file());
    // The per-case state of an ephemeral eval run lives under this base; seal
    // it too, or an agent could read its own transcript back out of the temp
    // home the persistent-home seal above no longer covers.
    roots.push(std::env::temp_dir().join("codeleveler").join("eval"));
    leveler_execution::seal_read_denials(roots);
}

async fn run_eval(
    config_dir: &std::path::Path,
    model: &ModelRef,
    cases: &[leveler_eval::EvaluationCase],
    direct: bool,
    no_verify_gate: bool,
    repetitions: u32,
    overrides: Option<&ExecutionOverrides>,
    checkpoint: Option<&std::path::Path>,
) -> leveler_eval::EvalReport {
    seal_eval_answer_keys();
    let mut results = Vec::new();
    for case in cases {
        for repetition in 1..=repetitions {
            println!(
                "{} {} ({}, run {}/{})",
                console::style("▶ eval").magenta().bold(),
                case.name,
                case.id,
                repetition,
                repetitions
            );
            let result = run_eval_case(
                config_dir,
                model,
                case,
                direct,
                no_verify_gate,
                repetition,
                overrides,
            )
            .await;
            let mark = if result.passed() {
                console::style("✓").green()
            } else {
                console::style("✗").red()
            };
            println!("  {mark} {}#{} — {}", case.id, repetition, result.note);
            if let Some(path) = checkpoint {
                append_checkpoint(path, model, overrides.is_some(), &result);
            }
            results.push(result);
        }
    }
    leveler_eval::EvalReport {
        model: model.to_string(),
        cases: results,
    }
}

/// Append one finished case to the run's checkpoint file. Best-effort: a
/// checkpoint IO failure must never abort an eval that is otherwise fine, so it
/// warns and continues rather than losing the run it exists to protect.
fn append_checkpoint(
    path: &std::path::Path,
    model: &ModelRef,
    ablated: bool,
    result: &leveler_eval::CaseResult,
) {
    use std::io::Write;
    let line = serde_json::json!({
        "model": model.to_string(),
        "arm": if ablated { "ablated" } else { "control" },
        "case": result,
    });
    let write = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = write {
        eprintln!(
            "warning: could not write checkpoint {}: {e}",
            path.display()
        );
    }
}

/// Drive the engine's direct path with the verification gate REMOVED — the one
/// ablated variable. Everything else (prompt, completion audit, loop guard,
/// apply_patch tolerance, compaction, round budget) is identical to the normal
/// direct run, so a difference in `expect_passed` is attributable to the gate
/// and its repair turn alone.
///
/// `completed` here means "the model said it was done" — with no gate there is
/// nothing to verify against.
/// The case still passes or fails on the independent `expect` command.
async fn run_bare_case(
    app: &Application,
    model: &ModelRef,
    case: &leveler_eval::EvaluationCase,
    collector: &mut crate::eval_signals::SignalCollector,
) -> (
    Option<leveler_core::SessionId>,
    bool,
    u32,
    String,
    leveler_eval::TerminationClass,
    Option<leveler_eval::FailureCategory>,
) {
    let engine = match app
        .engine_for(
            model,
            PermissionProfile::Assisted,
            false,
            std::sync::Arc::new(leveler_execution::EvalApprove),
            Arc::new(leveler_agent::AutoClarify),
        )
        .await
    {
        Ok(engine) => engine,
        Err(e) => {
            let termination = termination_from_app_error(&e);
            let cause = infrastructure_cause_from_app_error(&e);
            return (None, false, 0, format!("engine: {e}"), termination, cause);
        }
    };
    let spec = leveler_agent::coding::TaskSpec {
        runtime: leveler_agent::coding::RuntimeTaskSpec {
            goal: case.task.clone(),
            kind: leveler_engine::ExecutionKind::Direct,
            continuation: leveler_agent::ContinuationPolicy::bounded(case.max_rounds),
            limits: leveler_agent::StepLimits::default(),
        },
        coding: leveler_agent::coding::CodingTaskSpec {
            repository: app.layout.repo_root.clone(),
            mode: PermissionProfile::Assisted,
            sandbox: false,
        },
    };
    let session_id = match engine.create_task(&spec).await {
        Ok(id) => id,
        Err(e) => {
            let termination = termination_from_engine_error(&e);
            let cause = infrastructure_cause_from_engine_error(&e);
            return (None, false, 0, format!("session: {e}"), termination, cause);
        }
    };
    let result = engine
        .run(
            &session_id,
            &spec,
            &mut |event| collector.observe_engine(event),
            CancellationToken::new(),
        )
        .await;
    match result {
        Ok(report) => {
            let termination = termination_from_report(report.outcome, report.stop_reason);
            (
                Some(session_id),
                report.outcome.is_completed(),
                // Eval artifacts keep their own `rounds` field name; the product
                // struct it reads from now names it for what it is.
                report.model_steps,
                format!("{:?}", report.outcome),
                termination,
                None,
            )
        }
        Err(e) => {
            let termination = termination_from_engine_error(&e);
            let cause = infrastructure_cause_from_engine_error(&e);
            (
                Some(session_id),
                false,
                0,
                format!("error: {e}"),
                termination,
                cause,
            )
        }
    }
}

fn termination_from_stop_reason(reason: StopReason) -> leveler_eval::TerminationClass {
    match reason {
        StopReason::Completed | StopReason::Answered => leveler_eval::TerminationClass::Completed,
        StopReason::BudgetExhausted => leveler_eval::TerminationClass::BudgetLimited,
        StopReason::TurnLimitReached => leveler_eval::TerminationClass::BudgetLimited,
        StopReason::Blocked => leveler_eval::TerminationClass::Blocked,
        // A headless evaluation run is one window: a yielded window did not
        // finish the task, and no continuation is evaluated here.
        StopReason::Yielded => leveler_eval::TerminationClass::Incomplete,
        StopReason::Incomplete | StopReason::Stalled | StopReason::Cancelled => {
            leveler_eval::TerminationClass::Incomplete
        }
    }
}

fn termination_from_report(
    outcome: leveler_engine::TaskOutcome,
    stop_reason: StopReason,
) -> leveler_eval::TerminationClass {
    let termination = termination_from_stop_reason(stop_reason);
    if outcome == leveler_engine::TaskOutcome::Failed
        && termination == leveler_eval::TerminationClass::Completed
    {
        leveler_eval::TerminationClass::Failed
    } else {
        termination
    }
}

fn termination_from_model_error(
    error: &leveler_model::ModelError,
) -> leveler_eval::TerminationClass {
    match error.kind {
        leveler_model::ModelErrorKind::RateLimit => leveler_eval::TerminationClass::UsageLimited,
        leveler_model::ModelErrorKind::Cancelled => leveler_eval::TerminationClass::Incomplete,
        _ => leveler_eval::TerminationClass::InfrastructureFailed,
    }
}

/// First-cause category for a run killed by a model-layer error, from the
/// STRUCTURED kind — never from the vendor's message text. `Some` exactly for
/// the kinds `termination_from_model_error` books as `InfrastructureFailed`,
/// so the execution boundary and the attribution never disagree.
fn infrastructure_cause_from_model_error(
    error: &leveler_model::ModelError,
) -> Option<leveler_eval::FailureCategory> {
    use leveler_model::ModelErrorKind as K;
    match error.kind {
        // Not infrastructure boundaries (UsageLimited / Incomplete).
        K::RateLimit | K::Cancelled | K::SupersededBySteer => None,
        // Wire/protocol contract violations: the provider rejected the request
        // as invalid, or sent a body we could not decode.
        K::InvalidRequest | K::ContextLengthExceeded | K::UnsupportedCapability | K::Decode => {
            Some(leveler_eval::FailureCategory::ProviderProtocol)
        }
        // CodeLeveler refused its own malformed request before sending it:
        // a framework failure, like any other internal one.
        K::ConversationProtocol => Some(leveler_eval::FailureCategory::Runtime),
        // Reachability, credentials, and provider-side behavior: the
        // environment around the run, not the protocol contract.
        K::Auth
        | K::ProviderUnavailable
        | K::Transport
        | K::Timeout
        | K::StreamInterrupted
        | K::Truncated
        | K::ContentFiltered
        | K::Other => Some(leveler_eval::FailureCategory::Environment),
    }
}

/// First-cause category for an app-layer death. Non-model failures are the
/// harness/framework's own — never `ProviderProtocol`.
fn infrastructure_cause_from_app_error(
    error: &leveler_app::AppError,
) -> Option<leveler_eval::FailureCategory> {
    match error {
        leveler_app::AppError::Model(error)
        | leveler_app::AppError::Agent(leveler_agent::AgentError::Model(error)) => {
            infrastructure_cause_from_model_error(error)
        }
        leveler_app::AppError::Agent(leveler_agent::AgentError::Cancelled) => None,
        // Setup around the run: config, workspace, filesystem.
        leveler_app::AppError::Config(_)
        | leveler_app::AppError::GlobalConfig(_)
        | leveler_app::AppError::Registry(_)
        | leveler_app::AppError::Workspace(_)
        | leveler_app::AppError::NotFound(_)
        | leveler_app::AppError::Io { .. }
        | leveler_app::AppError::RuntimeIdentity(_) => {
            Some(leveler_eval::FailureCategory::Environment)
        }
        // Storage / engine internals / everything else: framework failure.
        _ => Some(leveler_eval::FailureCategory::Runtime),
    }
}

/// First-cause category for an engine-layer death — same policy as app errors.
fn infrastructure_cause_from_engine_error(
    error: &leveler_engine::EngineError,
) -> Option<leveler_eval::FailureCategory> {
    match error {
        leveler_engine::EngineError::Execution {
            model: Some(error), ..
        } => infrastructure_cause_from_model_error(error),
        leveler_engine::EngineError::Cancelled => None,
        _ => Some(leveler_eval::FailureCategory::Runtime),
    }
}

fn termination_from_app_error(error: &leveler_app::AppError) -> leveler_eval::TerminationClass {
    match error {
        leveler_app::AppError::Model(error)
        | leveler_app::AppError::Agent(leveler_agent::AgentError::Model(error)) => {
            termination_from_model_error(error)
        }
        leveler_app::AppError::Agent(leveler_agent::AgentError::Cancelled) => {
            leveler_eval::TerminationClass::Incomplete
        }
        _ => leveler_eval::TerminationClass::InfrastructureFailed,
    }
}

fn termination_from_engine_error(
    error: &leveler_engine::EngineError,
) -> leveler_eval::TerminationClass {
    match error {
        leveler_engine::EngineError::Execution {
            model: Some(error), ..
        } => termination_from_model_error(error),
        leveler_engine::EngineError::Cancelled => leveler_eval::TerminationClass::Incomplete,
        _ => leveler_eval::TerminationClass::InfrastructureFailed,
    }
}

async fn run_eval_case(
    config_dir: &std::path::Path,
    model: &ModelRef,
    case: &leveler_eval::EvaluationCase,
    direct: bool,
    no_verify_gate: bool,
    repetition: u32,
    overrides: Option<&ExecutionOverrides>,
) -> leveler_eval::CaseResult {
    use std::process::Command as Proc;

    let started = std::time::Instant::now();
    let fail = |note: String, failure_category| leveler_eval::CaseResult {
        id: case.id.clone(),
        repetition,
        completed: false,
        termination: Some(leveler_eval::TerminationClass::InfrastructureFailed),
        expect_passed: false,
        rounds: 0,
        latency_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        input_tokens: 0,
        output_tokens: 0,
        reasoning_tokens: None,
        cost_usd_micros: None,
        failure_category: Some(failure_category),
        failure_source: Some(leveler_eval::FailureSource::Auto),
        note,
        verification_evidence: None,
        tool_calls: 0,
        loop_guard_trips: 0,
        verification_ran: false,
        is_recovery: case.recovery,
        ttff_ms: None,
        silent_duration_ms: None,
        edit_attempts: 0,
        edit_failures: 0,
        read_calls: 0,
        search_calls: 0,
        apply_patch_calls: 0,
        replace_calls: 0,
        first_edit_round: None,
        unique_files_read: 0,
        repeated_file_reads: 0,
        unique_search_queries: 0,
        repeated_search_queries: 0,
        first_relevant_file_round: None,
        first_plan_round: None,
        relevant_paths_touched: 0,
        relevant_paths_before_edit: 0,
        impact_paths_touched: 0,
        impact_paths_before_edit: 0,
        distractor_paths_read: 0,
        forbidden_paths_edited: 0,
        broad_reads: 0,
        narrow_reads: 0,
        verification_driven_impact_discovery: false,
        missed_impact_paths: Vec::new(),
        read_only_calls: 0,
        multi_read_rounds: 0,
        rounds_with_read_only: 0,
        per_round_read_only: Vec::new(),
        max_read_only_calls_per_round: 0,
        verification_failures: 0,
        recovery_rounds: 0,
        runtime_injected_rounds: 0,
        runtime_forced_continuations: 0,
        runtime_injection_kinds: Vec::new(),
        goal_interceptions: Vec::new(),
        goal_interception_details: Vec::new(),
        model_time_ms: 0,
        model_time_before_first_edit_ms: None,
        reasoning_tokens_before_first_edit: None,
        peak_input_tokens: 0,
        cached_input_tokens: None,
        auxiliary_requests: None,
        auxiliary_input_tokens: None,
        auxiliary_output_tokens: None,
        compactions: None,
        redundant_reads: None,
        redundant_verification_calls: None,
    };

    // Materialize the workspace. Two modes:
    //  - synthetic: an empty repo seeded entirely from `case.files`.
    //  - repo:      clone a real git repo, then overlay `case.files` on top so
    //               the agent must locate the relevant code in a full codebase.
    let dir = case_workspace(
        &case.id,
        std::process::id(),
        next_execution_seq(),
        repetition,
    );
    let _ = std::fs::remove_dir_all(&dir);

    let overlay_files = |dir: &std::path::Path| -> Result<(), String> {
        for (rel, content) in &case.files {
            let path = dir.join(rel);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&path, content).map_err(|_| format!("could not write {rel}"))?;
        }
        Ok(())
    };
    let git = |args: &[&str]| {
        let mut command = Proc::new("git");
        command.args(args).current_dir(&dir);
        scrub_command_env(&mut command);
        command.output()
    };

    if let Some(repo) = &case.repo {
        // Fast local clone of the real repo (HEAD, or `base_ref` if given).
        let src = std::fs::canonicalize(repo).unwrap_or_else(|_| std::path::PathBuf::from(repo));
        let mut clone_command = Proc::new("git");
        clone_command
            .args(["clone", "--local", "--quiet"])
            .arg(&src)
            .arg(&dir);
        scrub_command_env(&mut clone_command);
        let clone = clone_command.output();
        match clone {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                return fail(
                    format!(
                        "git clone {} failed: {}",
                        src.display(),
                        String::from_utf8_lossy(&o.stderr).trim()
                    ),
                    leveler_eval::FailureCategory::Environment,
                );
            }
            Err(e) => {
                return fail(
                    format!("git clone spawn: {e}"),
                    leveler_eval::FailureCategory::Environment,
                );
            }
        }
        if let Some(base) = &case.base_ref {
            let _ = git(&["checkout", "--quiet", base]);
        }
        // Drop the clone's origin. It points at the pristine fixture inside
        // this repository, and a run that reads it can diff its way to the
        // injected defect, or walk up to the source suite and read case metadata with
        // its hidden relevant/impact/distractor paths. Observed: an N6 run
        // followed exactly that path (`git remote -v` → `git -C <src> show` →
        // listing the suite source). `read` refuses paths outside the workspace;
        // `shell_command` does not, so the breadcrumb has to go rather than
        // the guard being trusted to hold.
        let _ = git(&["remote", "remove", "origin"]);
        // Overlay the injected bug/failing test and commit it as the baseline.
        if let Err(e) = overlay_files(&dir) {
            return fail(e, leveler_eval::FailureCategory::Environment);
        }
        let _ = git(&["config", "user.email", "eval@leveler"]);
        let _ = git(&["config", "user.name", "leveler-eval"]);
        let _ = git(&["add", "-A"]);
        let _ = git(&["commit", "-qm", "eval setup"]);
    } else {
        if std::fs::create_dir_all(&dir).is_err() {
            return fail(
                "could not create workspace".into(),
                leveler_eval::FailureCategory::Environment,
            );
        }
        if let Err(e) = overlay_files(&dir) {
            return fail(e, leveler_eval::FailureCategory::Environment);
        }
        let _ = git(&["init", "-q"]);
        let _ = git(&["config", "user.email", "eval@leveler"]);
        let _ = git(&["config", "user.name", "leveler-eval"]);
        let _ = git(&["add", "-A"]);
        let _ = git(&["commit", "-qm", "eval baseline"]);
    }

    // Run the agent (direct tool loop) in the case workspace, with runtime
    // state in a DISPOSABLE home: an eval run must never write per-case state,
    // sockets, a browser profile or a session DB into the user's persistent
    // `~/.leveler`. The home is dropped (and removed) when this case returns,
    // on success and failure alike. Config still comes from the real
    // environment, so provider/model credentials keep working.
    let ephemeral = match leveler_project::EphemeralHome::create("eval") {
        Ok(home) => home,
        Err(e) => {
            return fail(
                format!("could not create ephemeral eval home: {e}"),
                leveler_eval::FailureCategory::Environment,
            );
        }
    };
    let layout = ephemeral.layout(dir.clone(), Some(config_dir.to_path_buf()));
    let app = match Application::assemble(layout) {
        Ok(a) => a,
        Err(e) => {
            return fail(
                format!("assemble: {e}"),
                leveler_eval::FailureCategory::Environment,
            );
        }
    };
    // Eval is a benchmark arm, not an interactive product entry. Its cases were
    // written against the Goal completion contract; state that axis explicitly
    // instead of inheriting the product default (now Chat).
    let app = app.with_collaboration(leveler_coding_workflow::CollaborationMode::Goal);
    // Ablation arm: pin the flipped resolver input on every execution path.
    // Every eval run (control included) also traces the per-round context;
    // production only persists a context that diverged from the transcript.
    let mut overrides = overrides.cloned().unwrap_or_default();
    overrides.context_trace = Some(true);
    let app = app.with_execution_overrides(overrides);
    // Fold the event stream into trajectory signals for failure attribution
    // (L1 taskset doc §8); the overlay's paths proxy for "the relevant files".
    let mut collector = crate::eval_signals::SignalCollector::with_navigation_paths(
        case.files
            .keys()
            .cloned()
            .chain(case.relevant_paths.iter().cloned()),
        case.required_impact_paths.iter().cloned(),
        case.distractor_paths.iter().cloned(),
        case.forbidden_edit_paths.iter().cloned(),
    );
    // C1.5A ablation arm; `None` on every normal run (see eval_commitment).
    let commitment = crate::eval_commitment::CommitmentNudge::from_environment().map(Arc::new);
    // Eval runs the direct tool loop only (orchestrate dual path removed).
    // `infrastructure_cause` is the structured first-cause of an error-path
    // death (None when the run finished on its own), fed to attribution so
    // `InfrastructureFailed` alone never implies provider protocol.
    let (session_id, completed, rounds, mut note, termination, infrastructure_cause) =
        if no_verify_gate {
            // Ablation: the SAME direct loop with ONE variable removed — the
            // post-edit verification gate.
            run_bare_case(&app, model, case, &mut collector).await
        } else {
            let _ = direct; // flag retained for CLI compatibility; always direct.
            // Eval is pinned to the legacy contract on purpose: the effect
            // Auto removes the workspace write fence, and an eval agent must
            // not be able to write outside its fixture. A V2 eval isolation
            // design is a separate decision.
            let (contract, profile) = eval_permission_state();
            match app
                .create_session_with_permission_state(
                    model,
                    &case.task,
                    contract,
                    profile,
                    app.collaboration(),
                )
                .await
            {
                Ok(session_id) => {
                    let outcome = app
                        .run_in_session_bounded(
                            &session_id,
                            model,
                            profile,
                            &case.task,
                            std::sync::Arc::new(leveler_execution::EvalApprove),
                            false,
                            &mut |e| {
                                collector.observe_agent(&e);
                                if let Some(nudge) = &commitment {
                                    nudge.observe(&e);
                                }
                            },
                            CancellationToken::new(),
                            case.max_rounds,
                            commitment
                                .clone()
                                .map(|n| n as std::sync::Arc<dyn leveler_agent::SteeringSource>),
                        )
                        .await;
                    match outcome {
                        Ok(o) => {
                            let termination = termination_from_stop_reason(o.stop_reason);
                            // `completed` = the run ended in the terminal
                            // outcome THIS CASE requires.
                            let completed = match case.expected_outcome {
                                leveler_eval::ExpectedOutcome::Completed => {
                                    o.stop_reason == StopReason::Completed
                                }
                            };
                            (
                                Some(session_id),
                                completed,
                                o.model_steps,
                                format!("{:?}", o.stop_reason),
                                termination,
                                None,
                            )
                        }
                        Err(e) => {
                            let termination = termination_from_app_error(&e);
                            let cause = infrastructure_cause_from_app_error(&e);
                            (
                                Some(session_id),
                                false,
                                0,
                                format!("error: {e}"),
                                termination,
                                cause,
                            )
                        }
                    }
                }
                Err(e) => {
                    let termination = termination_from_app_error(&e);
                    let cause = infrastructure_cause_from_app_error(&e);
                    (None, false, 0, format!("session: {e}"), termination, cause)
                }
            }
        };
    // Every eval app owns its browser until this point, including error paths.
    app.browser().shutdown().await;

    // Usage and the observed round count both come from the persisted model
    // requests. `rounds` is 0 on the error paths above (the outcome that carries
    // it never came back), so fall back to the request count — otherwise a failed
    // run reports zero effort, which is simply false.
    // Model-time ledger, per main-agent round. `None` on an empty ledger so a
    // run that never edited reports no "before first edit" number rather than a
    // measured zero.
    #[derive(Default, Clone, Copy)]
    struct RoundLedger {
        model_time_ms: u64,
        peak_input_tokens: u64,
        model_time_before_first_edit_ms: Option<u64>,
        reasoning_tokens_before_first_edit: Option<u64>,
        /// Prefix-cache hits summed over every call of the case. `None` unless
        /// every row reported one: a partial sum silently inflates uncached cost.
        cached_input_tokens: Option<u64>,
        /// Calls that were not main-loop rounds (compaction summaries
        /// and advisory calls) and their token totals.
        /// `None` when there was no ledger to read at all.
        auxiliary_requests: Option<u32>,
        auxiliary_input_tokens: Option<u64>,
        auxiliary_output_tokens: Option<u64>,
    }

    let (input_tokens, output_tokens, reasoning_tokens, observed_rounds, ledger) =
        if let Some(session_id) = &session_id {
            match app.open_database().await {
                Ok(db) => leveler_storage::ModelRequestRepository::new(&db)
                    .load_for_session(session_id)
                    .await
                    .map(|records| {
                        let requests = records.len() as u32;
                        let (input, output) = records.iter().fold((0u64, 0u64), |total, record| {
                            (
                                total.0.saturating_add(record.input_tokens),
                                total.1.saturating_add(record.output_tokens),
                            )
                        });
                        // `None` unless every request reported a breakdown: a
                        // partial sum would understate the case's reasoning and
                        // silently overstate its visible output.
                        let reasoning = records
                            .iter()
                            .map(|record| record.reasoning_tokens)
                            .try_fold(0u64, |total, value| {
                                value.map(|value| total.saturating_add(value))
                            });

                        // The batch analysis reads the MAIN agent's rounds only:
                        // a child's rounds are a different lifecycle, and an
                        // advisory call is not a round the model drove.
                        let main_rounds: Vec<&leveler_storage::ModelRequestRecord> = records
                            .iter()
                            .filter(|r| {
                                r.kind == leveler_storage::ModelCallKind::Round
                                    && r.agent_id.is_none()
                            })
                            .collect();
                        let model_time_ms = main_rounds
                            .iter()
                            .map(|r| r.latency_ms.unwrap_or(0))
                            .fold(0u64, u64::saturating_add);
                        let peak_input_tokens = main_rounds
                            .iter()
                            .map(|r| r.input_tokens)
                            .max()
                            .unwrap_or(0);
                        // Cost the task paid outside the rounds the model drove.
                        // A prompt change that trades a round for an extraction
                        // request has not saved anything unless this is read.
                        let auxiliary: Vec<&leveler_storage::ModelRequestRecord> = records
                            .iter()
                            .filter(|r| r.kind != leveler_storage::ModelCallKind::Round)
                            .collect();
                        let (auxiliary_input, auxiliary_output) =
                            auxiliary.iter().fold((0u64, 0u64), |total, record| {
                                (
                                    total.0.saturating_add(record.input_tokens),
                                    total.1.saturating_add(record.output_tokens),
                                )
                            });
                        let before = collector.first_edit_round().map(|first| {
                            let upto = (first as usize).min(main_rounds.len());
                            let window = &main_rounds[..upto];
                            let time = window
                                .iter()
                                .map(|r| r.latency_ms.unwrap_or(0))
                                .fold(0u64, u64::saturating_add);
                            // A window with any unreported breakdown yields
                            // `None`: an understated reasoning figure is worse
                            // than an absent one.
                            let reasoning = window
                                .iter()
                                .map(|r| r.reasoning_tokens)
                                .try_fold(0u64, |total, value| {
                                    value.map(|value| total.saturating_add(value))
                                });
                            (time, reasoning)
                        });
                        let ledger = RoundLedger {
                            model_time_ms,
                            peak_input_tokens,
                            model_time_before_first_edit_ms: before.map(|(time, _)| time),
                            reasoning_tokens_before_first_edit: before.and_then(|(_, rt)| rt),
                            cached_input_tokens: records
                                .iter()
                                .map(|record| record.cached_input_tokens)
                                .try_fold(0u64, |total, value| {
                                    value.map(|value| total.saturating_add(value))
                                }),
                            auxiliary_requests: Some(auxiliary.len() as u32),
                            auxiliary_input_tokens: Some(auxiliary_input),
                            auxiliary_output_tokens: Some(auxiliary_output),
                        };
                        (input, output, reasoning, requests, ledger)
                    })
                    .unwrap_or_default(),
                Err(_) => (0, 0, None, 0, RoundLedger::default()),
            }
        } else {
            (0, 0, None, 0, RoundLedger::default())
        };

    let rounds = if rounds > 0 { rounds } else { observed_rounds };

    // Cost only when the model profile carries auditable pricing — never invented.
    let cost_usd_micros = match app.registry().profile(model).await {
        Ok(profile) => profile
            .pricing
            .map(|p| p.cost_usd_micros(input_tokens, output_tokens)),
        Err(_) => None,
    };

    // Evaluate the expectation independently. The command is opaque, so the
    // exit code alone cannot say WHY it failed: persist the bounded streams and
    // a one-line digest next to the boolean. `command.output()` already buffers
    // both streams, so capturing them costs no extra memory and truncation keeps
    // the artifact bounded.
    let mut expect_evidence = leveler_eval::VerificationEvidence {
        program: case.expect.program.clone(),
        args: case.expect.args.clone(),
        passed: false,
        exit_code: None,
        stdout: None,
        stderr: None,
        error: None,
    };
    let expect_passed = {
        let mut command = Proc::new(&case.expect.program);
        command.args(&case.expect.args).current_dir(&dir);
        scrub_command_env(&mut command);
        match command.output() {
            Ok(o) => {
                expect_evidence.passed = o.status.success();
                expect_evidence.exit_code = o.status.code();
                expect_evidence.stdout = bounded_expect_output(&o.stdout);
                expect_evidence.stderr = bounded_expect_output(&o.stderr);
                expect_evidence.passed
            }
            Err(e) => {
                note = format!("expect spawn failed: {e}");
                expect_evidence.error = Some(e.to_string());
                false
            }
        }
    };

    // Diagnostics: `LEVELER_EVAL_KEEP_WORKSPACE=1` leaves the case workspace on
    // disk so a surprising verdict can be reproduced against the exact tree the
    // gates saw. Off by default — a normal run still cleans up.
    if std::env::var_os("LEVELER_EVAL_KEEP_WORKSPACE").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    } else {
        // Deterministic mapping for offline analysis: a later scorer must never
        // have to guess which directory belongs to which run.
        println!(
            "  kept workspace: case={} repetition={} session={} path={}",
            case.id,
            repetition,
            session_id
                .as_ref()
                .map_or_else(|| "-".to_string(), |s| s.to_string()),
            dir.display()
        );
    }
    // First-cause attribution receives the structured budget marker rather
    // than parsing a debug-formatted outcome note.
    // Named before `finish` consumes the collector: a half-fix is only useful
    // as a diagnosis if it says which path was missed.
    let missed_impact_paths = collector.missed_impact_paths();
    let signals = collector.finish(termination == leveler_eval::TerminationClass::BudgetLimited);
    leveler_eval::CaseResult {
        id: case.id.clone(),
        repetition,
        completed,
        termination: Some(termination),
        expect_passed,
        rounds,
        latency_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        input_tokens,
        output_tokens,
        reasoning_tokens,
        cost_usd_micros,
        failure_category: leveler_eval::attribute_failure(
            completed,
            expect_passed,
            infrastructure_cause,
            &signals,
        ),
        failure_source: (!(completed && expect_passed))
            .then_some(leveler_eval::FailureSource::Auto),
        note,
        verification_evidence: Some(expect_evidence),
        tool_calls: signals.tool_calls,
        loop_guard_trips: signals.loop_guard_trips,
        verification_ran: signals.verification_ran,
        is_recovery: case.recovery,
        ttff_ms: signals.ttff_ms,
        silent_duration_ms: signals.max_silent_ms,
        edit_attempts: signals.edit_attempts,
        edit_failures: signals.edit_failures,
        read_calls: signals.read_calls,
        search_calls: signals.search_calls,
        apply_patch_calls: signals.apply_patch_calls,
        replace_calls: signals.replace_calls,
        first_edit_round: signals.first_edit_round,
        unique_files_read: signals.unique_files_read,
        repeated_file_reads: signals.repeated_file_reads,
        unique_search_queries: signals.unique_search_queries,
        repeated_search_queries: signals.repeated_search_queries,
        first_relevant_file_round: signals.first_relevant_file_round,
        first_plan_round: signals.first_plan_round,
        relevant_paths_touched: signals.relevant_paths_touched,
        relevant_paths_before_edit: signals.relevant_paths_before_edit,
        impact_paths_touched: signals.impact_paths_touched,
        impact_paths_before_edit: signals.impact_paths_before_edit,
        distractor_paths_read: signals.distractor_paths_read,
        forbidden_paths_edited: signals.forbidden_paths_edited,
        broad_reads: signals.broad_reads,
        narrow_reads: signals.narrow_reads,
        verification_driven_impact_discovery: signals.verification_driven_impact_discovery,
        missed_impact_paths,
        read_only_calls: signals.read_only_calls,
        multi_read_rounds: signals.multi_read_rounds,
        rounds_with_read_only: signals.rounds_with_read_only,
        per_round_read_only: signals.per_round_read_only,
        max_read_only_calls_per_round: signals.max_read_only_calls_per_round,
        verification_failures: signals.verification_failures,
        recovery_rounds: signals.recovery_rounds,
        runtime_injected_rounds: signals.runtime_injected_rounds,
        runtime_forced_continuations: signals.runtime_forced_continuations,
        runtime_injection_kinds: signals.runtime_injection_kinds,
        goal_interceptions: signals.goal_interceptions,
        goal_interception_details: signals.goal_interception_details,
        model_time_ms: ledger.model_time_ms,
        model_time_before_first_edit_ms: ledger.model_time_before_first_edit_ms,
        reasoning_tokens_before_first_edit: ledger.reasoning_tokens_before_first_edit,
        peak_input_tokens: ledger.peak_input_tokens,
        cached_input_tokens: ledger.cached_input_tokens,
        auxiliary_requests: ledger.auxiliary_requests,
        auxiliary_input_tokens: ledger.auxiliary_input_tokens,
        auxiliary_output_tokens: ledger.auxiliary_output_tokens,
        compactions: Some(signals.compactions),
        redundant_reads: Some(signals.redundant_reads),
        redundant_verification_calls: Some(signals.redundant_verification_calls),
    }
}

fn print_eval_report(report: &leveler_eval::EvalReport) {
    println!("\n{}", Line::heading(&format!("Eval: {}", report.model)));
    for c in &report.cases {
        let mark = if c.passed() {
            console::style("✓").green()
        } else {
            console::style("✗").red()
        };
        // Failed cases show their first-cause category; `*` marks a manual
        // override of the auto classifier.
        let category = match (&c.failure_category, &c.failure_source) {
            (Some(cat), source) => {
                let tag = serde_json::to_value(cat)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let mark = if *source == Some(leveler_eval::FailureSource::Manual) {
                    "*"
                } else {
                    ""
                };
                format!(" [{tag}{mark}]")
            }
            (None, _) => String::new(),
        };
        let termination = c
            .termination
            .and_then(|value| serde_json::to_value(value).ok())
            .and_then(|value| value.as_str().map(str::to_string))
            .map(|value| format!(" termination={value}"))
            .unwrap_or_default();
        // Exploration/edit/repair shape, only when the run did any of it —
        // legacy runs and pure-answer cases keep the compact line.
        let mut shape = String::new();
        if c.read_calls + c.search_calls > 0 {
            shape.push_str(&format!(
                " reads={} searches={}",
                c.read_calls, c.search_calls
            ));
        }
        if c.edit_attempts > 0 {
            shape.push_str(&format!(
                " edits={}/{}err (patch={} replace={} first@r{})",
                c.edit_attempts,
                c.edit_failures,
                c.apply_patch_calls,
                c.replace_calls,
                c.first_edit_round.unwrap_or(0)
            ));
        }
        println!(
            "  {mark} {:<24} run={} steps={} tokens={}/{} latency={}ms{shape} {}{}{}",
            c.id,
            c.repetition,
            c.rounds,
            c.input_tokens,
            c.output_tokens,
            c.latency_ms,
            c.note,
            category,
            termination
        );
        // Why the acceptance failed, whenever it did. The RC gate consumes the
        // same fact from `verification_evidence`; a run with no expect failure
        // prints nothing extra, so a clean report stays compact.
        if !c.expect_passed
            && let Some(evidence) = &c.verification_evidence
        {
            let code = evidence
                .exit_code
                .map(|code| format!("exit {code}"))
                .unwrap_or_else(|| "no exit code".to_string());
            let reason = evidence
                .failure_reason()
                .unwrap_or_else(|| "no diagnostic output".to_string());
            println!(
                "      {} expect {}: {}",
                console::style("└").dim(),
                code,
                reason
            );
        }
    }
    println!(
        "  {} {}/{} passed ({:.0}% completion, {:.0}% completion accuracy), avg {:.1} steps",
        console::style("→").bold(),
        report.passed_count(),
        report.total(),
        report.completion_rate() * 100.0,
        report.completion_accuracy() * 100.0,
        report.avg_rounds()
    );
    let self_recovered = report.self_recovered_edit_ids();
    if !self_recovered.is_empty() {
        println!(
            "  → self-recovered edit cases: {} ({})",
            self_recovered.len(),
            self_recovered.join(", ")
        );
    }
    // Headline agent-quality signal: the agent claimed "done" but the
    // independent check disagreed. Surface it prominently, never buried.
    let false_completions = report.false_completion_count();
    if false_completions > 0 {
        println!(
            "  {} false completion: {:.0}% ({}/{}) — claimed done, verification failed: {}",
            console::style("⚠").red().bold(),
            report.false_completion_rate() * 100.0,
            false_completions,
            report.total(),
            report.false_completion_case_ids().join(", ")
        );
    }
    // Behavior + engineering metrics: how the agent worked, not just whether it
    // passed. Validation rate is the leading indicator for false completions.
    println!(
        "  {} avg {:.1} tool calls · loop rate {:.0}% · validation rate {:.0}%",
        console::style("→").bold(),
        report.avg_tool_calls(),
        report.loop_rate() * 100.0,
        report.validation_rate() * 100.0,
    );
    // Harness-intervention attribution: how much of `avg rounds` was the
    // harness putting a message in front of the model, and how many rounds it
    // bought outright. Printed always — a zero here is a fact, not missing data.
    println!(
        "  {} avg {:.1} harness-injected rounds · {} forced continuation(s) · {} goal interception(s)",
        console::style("→").bold(),
        report.avg_runtime_injected_rounds(),
        report.runtime_forced_continuations(),
        report.goal_interceptions(),
    );
    // Runtime transparency: TTFF / silent gap from real event timestamps.
    // Never print fabricated zeros when no case recorded feedback.
    match (report.avg_ttff_ms(), report.max_silent_duration_ms()) {
        (Some(ttff), Some(silent)) => println!(
            "  {} avg TTFF {:.0}ms · max silent duration {}ms",
            console::style("→").bold(),
            ttff,
            silent
        ),
        (Some(ttff), None) => println!(
            "  {} avg TTFF {:.0}ms · silent duration n/a (<2 feedback events)",
            console::style("→").bold(),
            ttff
        ),
        (None, Some(silent)) => println!(
            "  {} TTFF n/a · max silent duration {}ms",
            console::style("→").bold(),
            silent
        ),
        (None, None) => println!(
            "  {} TTFF/silent duration n/a (no feedback events observed)",
            console::style("→").bold()
        ),
    }
    let breakdown = report.failure_breakdown();
    if !breakdown.is_empty() {
        let parts: Vec<String> = breakdown
            .iter()
            .map(|(category, count)| format!("{category}={count}"))
            .collect();
        println!(
            "  {} failures by first cause: {}",
            console::style("→").bold(),
            parts.join(" ")
        );
    }
    let unstable = report.unstable_case_ids();
    if !unstable.is_empty() {
        println!(
            "  {} unstable across repetitions: {}",
            console::style("!").yellow(),
            unstable.join(", ")
        );
    }
    if let Some(recovery) = report.recovery_rate() {
        println!(
            "  {} recovery rate {:.0}% (over injected-failure cases)",
            console::style("→").bold(),
            recovery * 100.0,
        );
    }
    // Headline composite: the single number the version-trend report tracks.
    let score = report.quality_score();
    println!(
        "  {} Agent Quality Score: {}/100 (over measured components)",
        console::style("★").yellow().bold(),
        score.score_100(),
    );
}

#[cfg(test)]
mod case_loading_tests {
    #[test]
    fn an_empty_cases_directory_is_not_a_successful_eval_input() {
        let root =
            std::env::temp_dir().join(format!("leveler-empty-eval-cases-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).expect("empty cases directory");

        let error = super::load_eval_cases(&root)
            .expect_err("an empty case set cannot establish eval success")
            .to_string();
        assert!(error.contains("no eval cases found"), "{error}");

        std::fs::remove_dir_all(root).ok();
    }
}

#[cfg(test)]
mod ablation_tests {
    use leveler_agent::StopReason;
    use leveler_agent::coding::PostEditThroughputMode;
    use leveler_eval::TerminationClass;

    /// An experiment that ablates a mechanism which no longer exists would run
    /// two identical arms and report the difference as a result. Every knob
    /// this seam once carried names a deleted harness behaviour, so each one
    /// fails with the reason rather than resolving to "no change".
    #[test]
    fn a_removed_knob_fails_instead_of_ablating_nothing() {
        for knob in [
            "explicit_plan",
            "require_explicit_plan",
            "repeated_read_guard",
            "progress_guards",
        ] {
            let err = super::ablation_overrides(knob)
                .expect_err("a removed knob must not resolve")
                .to_string();
            assert!(err.contains("no longer exists"), "{knob}: {err}");
        }
        let err = super::ablation_overrides("not_a_knob")
            .expect_err("unknown knob")
            .to_string();
        assert!(err.contains("no ablatable knob remains"), "{err}");
    }

    /// The live knobs each flip exactly their own resolver input, so an
    /// ablation measures the guidance and not an accidental second change.
    #[test]
    fn each_live_knob_flips_only_its_own_input() {
        let (ov, before, after) =
            super::ablation_overrides("post_edit_action_throughput").expect("live knob");
        assert_eq!(
            ov.post_edit_action_throughput,
            Some(PostEditThroughputMode::PostEdit)
        );
        assert!(!ov.investigation_batching.unwrap_or(false));
        assert!(!before && after);

        let (ov, _, _) = super::ablation_overrides("investigation_batching").expect("live knob");
        assert_eq!(ov.investigation_batching, Some(true));
        assert_eq!(
            ov.post_edit_action_throughput, None,
            "the pre-edit knob does not also arm the post-edit one"
        );
    }

    #[test]
    fn termination_is_independent_from_functional_correctness() {
        assert_eq!(
            super::termination_from_stop_reason(StopReason::Completed),
            TerminationClass::Completed
        );
        assert_eq!(
            super::termination_from_stop_reason(StopReason::BudgetExhausted),
            TerminationClass::BudgetLimited
        );
        assert_eq!(
            super::termination_from_stop_reason(StopReason::Blocked),
            TerminationClass::Blocked
        );
        assert_eq!(
            super::termination_from_stop_reason(StopReason::Stalled),
            TerminationClass::Incomplete
        );
    }
}

#[cfg(test)]
mod attribution_provenance_tests {
    //! `InfrastructureFailed` is an execution boundary, not a first cause:
    //! only structured provider/protocol provenance may book
    //! `ProviderProtocol`. These lock the mapping trio + the attribution
    //! chain, all from typed errors — never vendor message text.

    use super::{case_workspace, next_execution_seq};
    use leveler_eval::{FailureCategory, TerminationClass, TrajectorySignals};
    use leveler_model::{ModelError, ModelErrorKind};

    fn model_error(kind: ModelErrorKind) -> ModelError {
        ModelError::new(kind, "vendor text is irrelevant to attribution")
    }

    /// 1. A provider InvalidRequest is an infrastructure boundary AND a
    ///    provider-protocol first cause — the ripgrep C1.1a failure.
    #[test]
    fn invalid_request_is_infrastructure_and_provider_protocol() {
        let error = model_error(ModelErrorKind::InvalidRequest);
        assert_eq!(
            super::termination_from_model_error(&error),
            TerminationClass::InfrastructureFailed
        );
        assert_eq!(
            super::infrastructure_cause_from_model_error(&error),
            Some(FailureCategory::ProviderProtocol)
        );
    }

    /// 2. A non-model app-layer death is the framework's own failure — never
    ///    provider protocol, even though its termination is InfrastructureFailed.
    #[test]
    fn non_model_app_error_is_not_provider_protocol() {
        let error = leveler_app::AppError::Engine("engine internals fell over".into());
        assert_eq!(
            super::termination_from_app_error(&error),
            TerminationClass::InfrastructureFailed
        );
        assert_eq!(
            super::infrastructure_cause_from_app_error(&error),
            Some(FailureCategory::Runtime)
        );
        // Setup-class app errors book as Environment, still not provider protocol.
        let missing = leveler_app::AppError::NotFound("no such session".into());
        assert_eq!(
            super::infrastructure_cause_from_app_error(&missing),
            Some(FailureCategory::Environment)
        );
    }

    /// 3. A non-model engine-layer death: same policy.
    #[test]
    fn non_model_engine_error_is_not_provider_protocol() {
        let error = leveler_engine::EngineError::Config("bad engine config".into());
        assert_eq!(
            super::termination_from_engine_error(&error),
            TerminationClass::InfrastructureFailed
        );
        assert_eq!(
            super::infrastructure_cause_from_engine_error(&error),
            Some(FailureCategory::Runtime)
        );
    }

    /// 4. Reachability failures are environment, not protocol: the wire
    ///    contract was never even exercised.
    #[test]
    fn unreachable_provider_is_environment_not_provider_protocol() {
        for kind in [
            ModelErrorKind::ProviderUnavailable,
            ModelErrorKind::Transport,
            ModelErrorKind::Timeout,
            ModelErrorKind::Auth,
        ] {
            let error = model_error(kind);
            assert_eq!(
                super::termination_from_model_error(&error),
                TerminationClass::InfrastructureFailed,
                "{kind:?} stays an infrastructure boundary"
            );
            assert_eq!(
                super::infrastructure_cause_from_model_error(&error),
                Some(FailureCategory::Environment),
                "{kind:?} must not be booked as provider_protocol"
            );
        }
        // Non-infrastructure terminations carry no infrastructure cause.
        assert_eq!(
            super::infrastructure_cause_from_model_error(&model_error(ModelErrorKind::RateLimit)),
            None
        );
        assert_eq!(
            super::infrastructure_cause_from_model_error(&model_error(ModelErrorKind::Cancelled)),
            None
        );
    }

    /// 5. The original ripgrep shape end to end: a provider InvalidRequest
    ///    reaching attribution through the app-error path still books
    ///    provider_protocol, not the trajectory's localization shape.
    #[test]
    fn ripgrep_invalid_request_still_attributes_provider_protocol() {
        let error = leveler_app::AppError::Agent(leveler_agent::AgentError::Model(model_error(
            ModelErrorKind::InvalidRequest,
        )));
        let cause = super::infrastructure_cause_from_app_error(&error);
        let localization_shaped = TrajectorySignals {
            tool_calls: 4,
            ..Default::default()
        };
        assert_eq!(
            leveler_eval::attribute_failure(false, false, cause, &localization_shaped),
            Some(FailureCategory::ProviderProtocol)
        );
    }

    /// C2-R1 — one workspace per case *execution*, not per case.
    ///
    /// The path was `<case>-<pid>`, and `run_eval_case` wipes its directory on
    /// entry, so three repetitions in one process each deleted the previous
    /// one's tree — even under `LEVELER_EVAL_KEEP_WORKSPACE=1`, which only
    /// governs cleanup at the end. Invisible while a run is scored by its exit
    /// status; fatal as soon as anything needs the tree a particular run left
    /// behind, which per-obligation implementation coverage does.
    #[test]
    fn repetitions_of_one_case_do_not_share_a_workspace() {
        let paths: Vec<_> = (1..=3)
            .map(|rep| case_workspace("n3-caller", 4242, 1, rep))
            .collect();
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len(), "repetitions collided: {paths:?}");
        for (rep, path) in (1..=3).zip(&paths) {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                name.contains("n3-caller"),
                "case id must stay legible: {name}"
            );
            assert!(name.contains("4242"), "pid must stay legible: {name}");
            assert!(
                name.ends_with(&format!("-r{rep}")),
                "repetition must be recoverable from the path: {name}"
            );
        }
    }

    /// `compare` runs two models and `ablate` runs control and treatment, each
    /// re-entering `run_eval` in the same process. Keying on case + pid +
    /// repetition would still collide there, which is why identity is per
    /// execution.
    #[test]
    fn separate_run_invocations_do_not_share_a_workspace() {
        assert_ne!(
            case_workspace("n3-caller", 4242, 1, 1),
            case_workspace("n3-caller", 4242, 2, 1),
            "two run_eval invocations must not reuse one workspace"
        );
        assert_ne!(
            case_workspace("n3-caller", 4242, 1, 1),
            case_workspace("n4-contract", 4242, 1, 1)
        );
    }

    /// The sequence is monotonic per process, so every execution gets a fresh
    /// identity without call sites having to coordinate.
    #[test]
    fn execution_sequence_never_repeats() {
        let seen: std::collections::HashSet<u64> = (0..8).map(|_| next_execution_seq()).collect();
        assert_eq!(seen.len(), 8, "execution sequence handed out a duplicate");
    }

    /// The isolation is real on disk, not only in the name: a kept tree from
    /// one execution must survive the next execution's entry wipe. This is the
    /// exact behaviour that destroyed the first R1 replay's data.
    #[test]
    fn an_earlier_executions_kept_tree_survives_the_next_one() {
        let first = case_workspace("iso-probe", std::process::id(), 901, 1);
        let second = case_workspace("iso-probe", std::process::id(), 902, 2);
        for path in [&first, &second] {
            std::fs::remove_dir_all(path).ok();
        }
        std::fs::create_dir_all(&first).unwrap();
        std::fs::write(first.join("final.txt"), "run one output\n").unwrap();

        // What `run_eval_case` does on entry for the next execution.
        let _ = std::fs::remove_dir_all(&second);
        std::fs::create_dir_all(&second).unwrap();

        assert!(
            first.join("final.txt").exists(),
            "the previous execution's kept tree was destroyed"
        );
        assert_eq!(
            std::fs::read_to_string(first.join("final.txt")).unwrap(),
            "run one output\n"
        );
        for path in [&first, &second] {
            std::fs::remove_dir_all(path).ok();
        }
    }

    /// C2.3C §31 — a cloned workspace must not carry a path back to the
    /// fixture it came from. An eval whose answer key is reachable from inside
    /// the workspace measures the guard, not the agent.
    #[test]
    fn a_cloned_eval_workspace_keeps_no_pointer_to_its_source() {
        let base = std::env::temp_dir().join(format!(
            "leveler-eval-origin-{}",
            std::process::id() as u64 * 31 + 7
        ));
        std::fs::remove_dir_all(&base).ok();
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), "hello\n").unwrap();
        let run = |cwd: &std::path::Path, args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git")
        };
        run(&src, &["init", "-q"]);
        run(&src, &["config", "user.email", "a@b"]);
        run(&src, &["config", "user.name", "a"]);
        run(&src, &["add", "-A"]);
        run(&src, &["commit", "-qm", "seed"]);

        std::process::Command::new("git")
            .args(["clone", "--local", "--quiet"])
            .arg(&src)
            .arg(&dst)
            .output()
            .expect("clone");
        let before = run(&dst, &["remote", "-v"]);
        assert!(
            String::from_utf8_lossy(&before.stdout).contains("src"),
            "fixture precondition: a fresh clone names its origin"
        );

        // What the eval now does to it.
        run(&dst, &["remote", "remove", "origin"]);

        let after = run(&dst, &["remote", "-v"]);
        assert!(
            String::from_utf8_lossy(&after.stdout).trim().is_empty(),
            "the workspace must not name its source: {}",
            String::from_utf8_lossy(&after.stdout)
        );
        let config = std::fs::read_to_string(dst.join(".git/config")).unwrap();
        assert!(
            !config.contains(src.to_string_lossy().as_ref()),
            "the source path must not survive in .git/config: {config}"
        );

        // C2.3C §15/§16 J — cutting the breadcrumb must not cut history. Real
        // navigation uses `git log`/`show`/`blame` to ask why code looks the
        // way it does; an anti-gaming fix that took those away would be
        // measuring a crippled agent.
        let log = run(&dst, &["log", "--oneline"]);
        assert!(log.status.success(), "git log must still work");
        assert!(
            String::from_utf8_lossy(&log.stdout).contains("seed"),
            "history must survive origin removal: {}",
            String::from_utf8_lossy(&log.stdout)
        );
        let show = run(&dst, &["show", "HEAD:a.txt"]);
        assert!(show.status.success(), "git show must still work");
        assert_eq!(String::from_utf8_lossy(&show.stdout).trim(), "hello");
        let blame = run(&dst, &["blame", "--porcelain", "a.txt"]);
        assert!(blame.status.success(), "git blame must still work");
        let status = run(&dst, &["status", "--porcelain"]);
        assert!(status.status.success(), "git status must still work");

        std::fs::remove_dir_all(&base).ok();
    }
}

/// Eval sessions are pinned to the legacy permission contract. V2's effect
/// Auto removes the workspace write fence, which an eval fixture cannot
/// tolerate; changing this is a separate isolation design, not a default.
fn eval_permission_state() -> (leveler_execution::PermissionContract, PermissionProfile) {
    (
        leveler_execution::PermissionContract::V1,
        PermissionProfile::Assisted,
    )
}

#[cfg(test)]
mod expect_output_tests {
    //! The acceptance command is opaque; its exit code alone cannot say why it
    //! failed. The harness now persists bounded streams, so triage is a read,
    //! not a `KEEP_WORKSPACE` + `bash -x` re-run. These pin the bound and the
    //! UTF-8 safety of truncation.

    use super::{EXPECT_OUTPUT_HEAD_BYTES, EXPECT_OUTPUT_TAIL_BYTES, bounded_expect_output};

    #[test]
    fn silent_output_is_no_field() {
        assert_eq!(bounded_expect_output(b""), None);
        assert_eq!(bounded_expect_output(b"   \n\t\n"), None);
    }

    #[test]
    fn short_output_is_kept_verbatim_without_trailing_newline() {
        assert_eq!(
            bounded_expect_output(b"changed outside the package: a.go\n"),
            Some("changed outside the package: a.go".to_string())
        );
    }

    #[test]
    fn long_output_keeps_the_head_and_the_tail_with_an_explicit_marker() {
        let head = "H".repeat(EXPECT_OUTPUT_HEAD_BYTES);
        let tail = "T"
            .repeat(EXPECT_OUTPUT_TAIL_BYTES - EXPECT_OUTPUT_HEAD_BYTES)
            .to_string();
        let middle = "M".repeat(50_000);
        let bounded = bounded_expect_output(format!("{head}{middle}{tail}").as_bytes()).unwrap();
        assert!(bounded.starts_with(&head), "head must survive");
        assert!(bounded.ends_with(&tail), "tail must survive");
        assert!(
            bounded.contains("bytes omitted"),
            "the omission must be named"
        );
    }

    #[test]
    fn truncation_never_splits_a_utf8_codepoint() {
        // A run of multibyte chars straddling both cut points must not panic
        // and must round-trip as valid UTF-8.
        let text = "é".repeat(20_000);
        let bounded = bounded_expect_output(text.as_bytes()).unwrap();
        assert!(bounded.contains("bytes omitted"));
        // Already a `String`; reaching here without a panic is the assertion.
        assert!(bounded.chars().all(|c| c == 'é'
            || c == '…'
            || c == '['
            || c == ']'
            || c.is_ascii_digit()
            || c == ' '
            || c == '\n'
            || c == 'b'
            || c == 'y'
            || c == 't'
            || c == 'e'
            || c == 's'
            || c == 'o'
            || c == 'm'
            || c == 'i'
            || c == 'd'));
    }
}

#[cfg(test)]
mod eval_contract_tests {
    use super::eval_permission_state;
    use leveler_execution::{PermissionContract, PermissionProfile};

    /// Eval data must stay comparable across releases and must never gain the
    /// V2 Auto's unrestricted writes as a side effect of the product default.
    #[test]
    fn eval_is_pinned_to_the_legacy_contract() {
        assert_eq!(
            eval_permission_state(),
            (PermissionContract::V1, PermissionProfile::Assisted)
        );
    }
}
