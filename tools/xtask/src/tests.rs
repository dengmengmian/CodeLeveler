use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cli::{Outcome, dispatch_with};
use crate::exec::{CommandSpec, FakeHost, ProcessOut, SystemHost};
use crate::qualify;
use crate::root::{self, Env, GateOpts};
use crate::version::{self, Level};

pub(crate) const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(crate) const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub(crate) const BASELINE: &str = "0123456789abcdef0123456789abcdef01234567";
pub(crate) const RUN: &str = "eval/release/20260101-000000-aaaaaaaaaaaa";

pub(crate) struct Tmp {
    pub path: PathBuf,
}

impl Tmp {
    pub fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "xtask-dev-{}-{}-{}",
            std::process::id(),
            n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub(crate) fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

pub(crate) fn is_cmd(spec: &CommandSpec, program: &str, expected: &[&str]) -> bool {
    spec.program == program
        && spec
            .args
            .iter()
            .map(String::as_str)
            .eq(expected.iter().copied())
}

pub(crate) fn arg_after(spec: &CommandSpec, flag: &str) -> Option<String> {
    spec.args
        .windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

pub(crate) fn touch(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, b"x").unwrap();
}

pub(crate) fn git(repo: &Path, git_args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(git_args)
        .current_dir(repo)
        .status()
        .unwrap_or_else(|err| panic!("git {git_args:?}: {err}"));
    assert!(status.success(), "git {git_args:?}");
}

pub(crate) fn git_commit(repo: &Path) {
    let status = std::process::Command::new("git")
        .args([
            "-c",
            "user.email=dev@example.com",
            "-c",
            "user.name=dev",
            "commit",
            "-m",
            "init",
        ])
        .current_dir(repo)
        .status()
        .unwrap();
    assert!(status.success(), "git commit");
}

pub(crate) fn write_versions(repo: &Path, version: &str) {
    std::fs::write(
        repo.join("Cargo.toml"),
        format!(
            "[workspace.package]\nversion = \"{version}\"\nrepository = \"https://github.com/example/codeleveler\"\n\n[workspace.dependencies]\nleveler-core = {{ version = \"{version}\", path = \"runtime/leveler-core\" }}\ntokio = {{ version = \"1.0.8\" }}\n"
        ),
    )
    .unwrap();
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(
        repo.join("docs/RELEASE.md"),
        format!("# CodeLeveler {version}\n\nNotes mention {version}.\n"),
    )
    .unwrap();
    std::fs::write(
        repo.join("docs/RELEASE.zh-CN.md"),
        format!("# CodeLeveler {version}\n"),
    )
    .unwrap();
}

pub(crate) fn write_lab(lab: &Path, baseline: &str) {
    std::fs::create_dir_all(lab.join("eval/scripts")).unwrap();
    std::fs::write(lab.join("eval/scripts/release_check.py"), b"# marker\n").unwrap();
    std::fs::write(lab.join("eval/scripts/rc_check.py"), b"# marker\n").unwrap();
    std::fs::create_dir_all(lab.join("repos/codeleveler")).unwrap();
    std::fs::create_dir_all(lab.join("eval/release")).unwrap();
    std::fs::write(lab.join("eval/release/BASELINE"), format!("{baseline}\n")).unwrap();
}

pub(crate) fn point_config(repo: &Path, lab: &Path, model: &str) {
    std::fs::create_dir_all(repo.join(".dev")).unwrap();
    std::fs::write(
        repo.join(".dev/config"),
        format!("dogfood_root={}\nmodel={model}\n", lab.display()),
    )
    .unwrap();
}

pub(crate) fn process(status: i32, stdout: &str) -> ProcessOut {
    ProcessOut {
        status,
        stdout: stdout.to_string(),
        stderr: String::new(),
    }
}

pub(crate) fn text(stdout: &str) -> ProcessOut {
    process(0, stdout)
}

pub(crate) fn assert_fail(outcome: &Outcome, code: &str) {
    assert!(
        outcome.stderr.contains(&format!("FAIL {code}")),
        "expected {code}, got code {} stderr {} stdout {}",
        outcome.code,
        outcome.stderr,
        outcome.stdout
    );
}

pub(crate) fn unformatted() -> &'static str {
    "fn demo() {\nlet _ = 1;\n}\n"
}

#[test]
fn fmt_formats_only_the_staged_file() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    git(repo, &["init"]);
    std::fs::write(repo.join("rustfmt.toml"), "edition = \"2024\"\n").unwrap();
    std::fs::write(repo.join("owned.rs"), "fn demo() {\n    let _ = 1;\n}\n").unwrap();
    std::fs::write(repo.join("other.rs"), "fn demo() {\n    let _ = 1;\n}\n").unwrap();
    git(repo, &["add", "owned.rs", "other.rs", "rustfmt.toml"]);
    git_commit(repo);
    std::fs::write(repo.join("owned.rs"), unformatted()).unwrap();
    std::fs::write(repo.join("other.rs"), unformatted()).unwrap();
    git(repo, &["add", "owned.rs"]);
    let other_before = std::fs::read(repo.join("other.rs")).unwrap();
    let outcome = dispatch_with(
        repo,
        &args(&["fmt"]),
        &Env::default(),
        &SystemHost { echo: false },
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let owned = std::fs::read_to_string(repo.join("owned.rs")).unwrap();
    assert!(owned.contains("    let _ = 1;"), "{owned}");
    assert_eq!(std::fs::read(repo.join("other.rs")).unwrap(), other_before);
}

#[test]
fn fmt_explicit_path_leaves_other_staged_file() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    git(repo, &["init"]);
    std::fs::write(repo.join("rustfmt.toml"), "edition = \"2024\"\n").unwrap();
    std::fs::write(repo.join("owned.rs"), unformatted()).unwrap();
    std::fs::write(repo.join("other.rs"), unformatted()).unwrap();
    git(repo, &["add", "owned.rs", "other.rs"]);
    let other_before = std::fs::read(repo.join("other.rs")).unwrap();
    let outcome = dispatch_with(
        repo,
        &args(&["fmt", "owned.rs"]),
        &Env::default(),
        &SystemHost { echo: false },
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        std::fs::read_to_string(repo.join("owned.rs"))
            .unwrap()
            .contains("    let _ = 1;")
    );
    assert_eq!(std::fs::read(repo.join("other.rs")).unwrap(), other_before);
}

#[test]
fn fmt_batches_a_large_file_list_under_the_windows_command_line_limit() {
    let tmp = Tmp::new();
    let files: Vec<PathBuf> = (0..2000)
        .map(|index| {
            PathBuf::from(format!(
                r"C:\repo\some\rather\long\source\directory\module_{index:05}.rs"
            ))
        })
        .collect();
    let host = FakeHost::new(|_| Ok(text("")));
    crate::fmt::format_files(&host, &tmp.path, &files).unwrap();
    let log = host.log();
    assert!(
        log.len() > 1,
        "the list must split into several rustfmt calls"
    );
    let mut seen = Vec::new();
    for spec in &log {
        assert_eq!(spec.program, "rustfmt");
        let total: usize = spec.args.iter().map(|arg| arg.len() + 3).sum();
        assert!(
            total < 32_767,
            "one rustfmt argv would exceed the Windows CreateProcess limit: {total}"
        );
        assert_eq!(spec.args[0], "--edition");
        assert_eq!(spec.args[1], "2024");
        assert_eq!(spec.args[2], "--config-path");
        seen.extend(spec.args.iter().skip(4).cloned());
    }
    let expected: Vec<String> = files
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    assert_eq!(seen, expected, "every owned file is formatted exactly once");
}

#[test]
fn fmt_reports_parse_failure() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    git(repo, &["init"]);
    std::fs::write(repo.join("rustfmt.toml"), "edition = \"2024\"\n").unwrap();
    std::fs::write(repo.join("bad.rs"), "fn (\n").unwrap();
    let outcome = dispatch_with(
        repo,
        &args(&["fmt", "bad.rs"]),
        &Env::default(),
        &SystemHost { echo: false },
    );
    assert_fail(&outcome, "FMT_FAIL");
}

#[test]
fn fmt_verify_stops_before_cargo_when_rustfmt_fails() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    write_versions(repo, "1.0.8");
    std::fs::write(repo.join("bad.rs"), "fn (\n").unwrap();
    let host = FakeHost::new(|spec| {
        if spec.program == "rustfmt" {
            return Ok(ProcessOut {
                status: 1,
                stdout: String::new(),
                stderr: "error: expected identifier\n".to_string(),
            });
        }
        if spec.program == "cargo" {
            panic!("verify must not cargo after rustfmt fails");
        }
        Ok(text(""))
    });
    let outcome = dispatch_with(repo, &args(&["verify", "bad.rs"]), &Env::default(), &host);
    assert_fail(&outcome, "FMT_FAIL");
}

#[test]
fn clean_default_keeps_target_and_unknown_dirs() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    touch(&repo.join("target/debug/keep"));
    touch(&repo.join("mystery/keep"));
    touch(&repo.join("dist/gone"));
    touch(&repo.join("domains/coding/leveler-execution/leveler-tool-cache/gone"));
    touch(&repo.join("domains/coding/leveler-execution/leveler-ac-test/gone"));
    touch(&repo.join(".shots-1/gone"));
    let host = FakeHost::new(|_| panic!("default clean must not spawn a command"));
    let outcome = dispatch_with(repo, &args(&["clean"]), &Env::default(), &host);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(repo.join("target/debug/keep").is_file());
    assert!(repo.join("mystery/keep").is_file());
    assert!(!repo.join("dist").exists());
    assert!(
        !repo
            .join("domains/coding/leveler-execution/leveler-tool-cache")
            .exists()
    );
    assert!(
        !repo
            .join("domains/coding/leveler-execution/leveler-ac-test")
            .exists()
    );
    assert!(!repo.join(".shots-1").exists());
}

#[test]
fn clean_all_invokes_cargo_clean_and_keeps_unknown_dirs() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    touch(&repo.join("target/debug/keep"));
    touch(&repo.join("mystery/keep"));
    touch(&repo.join("dist/gone"));
    touch(&repo.join(".codeleveler-target/keep"));
    let host = FakeHost::new(|spec| {
        assert_eq!(spec.program, "cargo");
        assert_eq!(spec.args.first().map(String::as_str), Some("clean"));
        Ok(text(""))
    });
    let outcome = dispatch_with(repo, &args(&["clean", "--all"]), &Env::default(), &host);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(repo.join("target/debug/keep").is_file());
    assert!(repo.join("mystery/keep").is_file());
    assert!(!repo.join("dist").exists());
    let log = host.log();
    assert!(log.iter().any(|spec| is_cmd(spec, "cargo", &["clean"])));
    assert!(log.iter().any(|spec| {
        is_cmd(
            spec,
            "cargo",
            &["clean", "--target-dir", ".codeleveler-target"],
        )
    }));
}

/// Unix only. The fixture calls `std::os::unix::fs::symlink`, which is not a
/// Windows API — that is the compile break in CI run 36526610858, before the
/// test could run. The guard itself only reads link metadata, and this run
/// exercises that.
#[cfg(unix)]
#[test]
fn clean_unlinks_registered_symlink_without_following_it() {
    let tmp = Tmp::new();
    let outside = Tmp::new();
    let repo = tmp.path.as_path();
    touch(&outside.path.join("secret"));
    std::os::unix::fs::symlink(outside.path.join("secret"), repo.join("dist")).unwrap();
    let host = FakeHost::new(|_| panic!("default clean must not spawn a command"));
    let outcome = dispatch_with(repo, &args(&["clean"]), &Env::default(), &host);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(outside.path.join("secret").is_file());
    assert!(std::fs::symlink_metadata(repo.join("dist")).is_err());
}

#[test]
fn clean_eval_is_not_a_local_target() {
    let tmp = Tmp::new();
    let host = FakeHost::new(|_| Ok(text("")));
    let outcome = dispatch_with(
        tmp.path.as_path(),
        &args(&["clean", "eval"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "UNKNOWN_CLEAN_TARGET");
    assert!(outcome.stderr.contains("reclaim_builds.py"));
}

#[test]
fn publish_levels_malformed_mismatch_and_existing_tag() {
    let current = version::parse_stable("1.0.9").unwrap();
    assert_eq!(
        version::bump(current, Level::Patch).unwrap().to_string(),
        "1.0.10"
    );
    assert_eq!(
        version::bump(current, Level::Minor).unwrap().to_string(),
        "1.1.0"
    );
    assert_eq!(
        version::bump(current, Level::Major).unwrap().to_string(),
        "2.0.0"
    );

    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[workspace.package]\nversion = \"1.2\"\nrepository = \"https://github.com/example/codeleveler\"\n",
    )
    .unwrap();
    let host = publish_host("", "v1.0.8\n", "v1.0.8\n");
    let outcome = dispatch_with(
        repo,
        &args(&["publish", "--dry-run"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "MALFORMED_VERSION");

    let mismatch = Tmp::new();
    write_versions(mismatch.path.as_path(), "1.0.8");
    let host = publish_host("", "v1.0.7\n", "v1.0.8\n");
    let outcome = dispatch_with(
        mismatch.path.as_path(),
        &args(&["publish", "--dry-run"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "VERSION_MISMATCH");

    let tagged = Tmp::new();
    write_versions(tagged.path.as_path(), "1.0.8");
    let host = publish_host("", "v1.0.8\nv1.0.9\n", "v1.0.8\n");
    let outcome = dispatch_with(
        tagged.path.as_path(),
        &args(&["publish", "--dry-run"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "TAG_EXISTS");
}

#[test]
fn publish_dry_run_does_not_mutate_or_invoke_gates() {
    let repo_tmp = Tmp::new();
    let lab_tmp = Tmp::new();
    let repo = repo_tmp.path.canonicalize().unwrap();
    let lab = lab_tmp.path.canonicalize().unwrap();
    write_versions(&repo, "1.0.8");
    write_lab(&lab, BASELINE);
    point_config(&repo, &lab, "example/model");
    let before = std::fs::read(repo.join("Cargo.toml")).unwrap();
    let host = publish_host("", "v1.0.8\n", "v1.0.8\n");
    let outcome = dispatch_with(
        &repo,
        &args(&["publish", "--minor", "--dry-run"]),
        &Env::default(),
        &host,
    );
    assert_eq!(outcome.code, 0, "{}{}", outcome.stdout, outcome.stderr);
    assert!(
        outcome.stdout.contains("next:       1.1.0"),
        "{}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("Stage 1: Build & Static"),
        "{}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("READY_TO_PUBLISH: NO"),
        "{}",
        outcome.stdout
    );
    assert_eq!(std::fs::read(repo.join("Cargo.toml")).unwrap(), before);
    assert!(
        !repo.join(".dev/release").exists(),
        "dry-run must not create release state"
    );
    for spec in host.log() {
        assert_ne!(spec.program, "python3");
        assert_ne!(spec.program, "cargo");
        assert_ne!(spec.program, "rustc");
        assert_ne!(spec.args.first().map(String::as_str), Some("commit"));
        assert_ne!(spec.args.first().map(String::as_str), Some("push"));
    }
}

#[test]
fn publish_refuses_conflicting_levels_and_dirty_tree() {
    let tmp = Tmp::new();
    let host = FakeHost::new(|_| Ok(text("")));
    let outcome = dispatch_with(
        tmp.path.as_path(),
        &args(&["publish", "--patch", "--major"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "PUBLISH_LEVEL_CONFLICT");

    write_versions(tmp.path.as_path(), "1.0.8");
    let host = publish_host(" M README.md\n", "v1.0.8\n", "v1.0.8\n");
    let outcome = dispatch_with(
        tmp.path.as_path(),
        &args(&["publish", "--dry-run"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "WORKTREE_DIRTY");
    assert!(host.log().iter().all(|spec| spec.program != "python3"));
}

#[test]
fn run_id_discovery_ignores_runs_the_gate_only_mentions() {
    // `release_check` prints a `written:` block listing exactly the files this
    // invocation produced. A reuse note names a *different* run by absolute
    // path, which also contains `eval/release/`, so a mention must never be
    // able to turn this run's id into an ambiguous one.
    let text = format!(
        "  L1 PASS (REUSED) source: /mnt/lab/dogfood/eval/release/20251231-235959-bbbbbbbbbbbb/L1.json\n\
         written:\n  {RUN}/L0.json\n  {RUN}/release.json\n"
    );
    assert_eq!(qualify::find_release_runs(&text), vec![RUN.to_string()]);
}

#[test]
fn run_id_discovery_still_reads_a_mention_when_nothing_was_written() {
    let text = format!("gate exited before writing\nnamed: {RUN}/\n");
    assert_eq!(qualify::find_release_runs(&text), vec![RUN.to_string()]);
}

#[test]
fn lab_resolution_prefers_config_and_does_not_fall_through() {
    let parent = Tmp::new();
    let repo = parent.path.join("codeleveler");
    std::fs::create_dir_all(&repo).unwrap();
    write_lab(&parent.path.join("dogfood"), BASELINE);
    std::fs::create_dir_all(repo.join(".dev")).unwrap();
    std::fs::write(
        repo.join(".dev/config"),
        "dogfood_root=/this/lab/does/not/exist\n",
    )
    .unwrap();
    let err = root::resolve_lab(&repo, &GateOpts::default(), &Env::default()).unwrap_err();
    assert_eq!(err.code, "DOGFOOD_ROOT_INVALID");

    std::fs::remove_file(repo.join(".dev/config")).unwrap();
    let lab = root::resolve_lab(&repo, &GateOpts::default(), &Env::default()).unwrap();
    assert_eq!(
        lab.root,
        parent.path.join("dogfood").canonicalize().unwrap()
    );
    assert_eq!(lab.model, version::DEFAULT_MODEL);

    write_lab(&parent.path.join("dogfood-eval"), BASELINE);
    let err = root::resolve_lab(&repo, &GateOpts::default(), &Env::default()).unwrap_err();
    assert_eq!(err.code, "DOGFOOD_ROOT_AMBIGUOUS");
}

#[test]
fn check_maps_a_crate_file_and_a_lockfile() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    std::fs::create_dir_all(repo.join("capabilities/demo/src")).unwrap();
    std::fs::write(
        repo.join("capabilities/demo/Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(repo.join("capabilities/demo/src/lib.rs"), "fn demo() {}\n").unwrap();
    std::fs::write(repo.join("Cargo.lock"), "# lock\n").unwrap();
    let host = FakeHost::new(|spec| {
        assert_eq!(spec.program, "cargo");
        assert!(
            !spec
                .args
                .iter()
                .any(|arg| arg == "--all-features" || arg == "--locked")
        );
        Ok(text(""))
    });
    let outcome = dispatch_with(
        repo,
        &args(&["check", "capabilities/demo/src/lib.rs"]),
        &Env::default(),
        &host,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(outcome.stdout.contains("check: demo"), "{}", outcome.stdout);
    assert!(
        host.log()
            .iter()
            .any(|spec| is_cmd(spec, "cargo", &["check", "-p", "demo"]))
    );

    let host = FakeHost::new(|_| Ok(text("")));
    let outcome = dispatch_with(
        repo,
        &args(&["check", "Cargo.lock"]),
        &Env::default(),
        &host,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(
        outcome.stdout.contains("Cargo.lock is in scope"),
        "{}",
        outcome.stdout
    );
    assert!(
        host.log()
            .iter()
            .any(|spec| is_cmd(spec, "cargo", &["check", "--workspace"]))
    );
}

#[test]
fn verify_without_owned_files_checks_version_and_skips_cargo() {
    let tmp = Tmp::new();
    let repo = tmp.path.as_path();
    write_versions(repo, "1.0.8");
    let host = FakeHost::new(|spec| {
        if spec.program == "git" {
            return Ok(text(""));
        }
        if spec.program == "cargo" {
            panic!("empty scope must not cargo");
        }
        Ok(text(""))
    });
    let outcome = dispatch_with(repo, &args(&["verify"]), &Env::default(), &host);
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    assert!(outcome.stdout.contains("NO_OWNED_CHANGES"));
    assert!(outcome.stdout.contains("version: 1.0.8"));
}

#[test]
fn dirty_worktree_does_not_start_dogfood() {
    let tmp = Tmp::new();
    write_versions(tmp.path.as_path(), "1.0.8");
    let host = FakeHost::new(|spec| {
        if is_cmd(spec, "git", &["rev-parse", "HEAD"]) {
            return Ok(text(SHA_A));
        }
        if is_cmd(spec, "git", &["status", "--porcelain"]) {
            return Ok(text(" M src/lib.rs\n"));
        }
        if spec.program == "python3" {
            panic!("dirty tree must not start the gate");
        }
        Ok(text(""))
    });
    let outcome = dispatch_with(
        tmp.path.as_path(),
        &args(&["dogfood"]),
        &Env::default(),
        &host,
    );
    assert_fail(&outcome, "WORKTREE_DIRTY");
}

#[test]
fn help_lists_the_three_groups() {
    let tmp = Tmp::new();
    let host = FakeHost::new(|_| Ok(text("")));
    let outcome = dispatch_with(tmp.path.as_path(), &[], &Env::default(), &host);
    assert_eq!(outcome.code, 0);
    assert!(outcome.stdout.contains("Development"));
    assert!(outcome.stdout.contains("Maintenance"));
    assert!(outcome.stdout.contains("Release"));
    assert!(outcome.stdout.contains("dogfood"));
    let outcome = dispatch_with(tmp.path.as_path(), &args(&["nope"]), &Env::default(), &host);
    assert_eq!(outcome.code, 2);
    assert_fail(&outcome, "UNKNOWN_COMMAND");
}

#[test]
fn source_has_no_machine_path_or_hardcoded_baseline() {
    let home = ["/", "Use", "rs/"].concat();
    let lab = ["dengmeng", "mian/", "dog", "food"].concat();
    let baseline = ["5b8f31e5c360", "2a384e086462e6687b481dabb5ad"].concat();
    let retired = ["deepseek-v4", "-flash"].concat();
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for entry in std::fs::read_dir(manifest_dir.join("src")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&home), "{}", path.display());
        assert!(!text.contains(&lab), "{}", path.display());
        assert!(!text.contains(&baseline), "{}", path.display());
        assert!(!text.contains(&retired), "{}", path.display());
    }
    let dev = std::fs::read_to_string(manifest_dir.join("../../dev")).unwrap();
    assert!(!dev.contains(&home));
    assert!(!dev.contains(&lab));
}

fn publish_host(porcelain: &str, tags: &str, releases: &str) -> FakeHost {
    let porcelain = porcelain.to_string();
    let tags = tags.to_string();
    let releases = releases.to_string();
    FakeHost::new(move |spec| {
        if is_cmd(spec, "git", &["rev-parse", "HEAD"]) {
            return Ok(text(SHA_A));
        }
        if is_cmd(spec, "git", &["status", "--porcelain"]) {
            return Ok(text(&porcelain));
        }
        if is_cmd(spec, "git", &["rev-parse", "--abbrev-ref", "HEAD"]) {
            return Ok(text("main"));
        }
        if is_cmd(spec, "git", &["remote"]) {
            return Ok(text("origin\n"));
        }
        if is_cmd(spec, "git", &["tag", "--list"]) {
            return Ok(text(&tags));
        }
        if spec.program == "gh" {
            return Ok(text(&releases));
        }
        Ok(text(""))
    })
}
