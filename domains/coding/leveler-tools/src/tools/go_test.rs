//! Evidence for an explicitly uncached Go test invocation. The Go tool's
//! test2json stream is a protocol; neither log text nor package success is a
//! test result. No counts are inferred from other commands or from files.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use leveler_core::EnvSnapshot;
use leveler_execution::ProcessOutput;

/// Accept only a standalone invocation from the host toolchain. In particular,
/// a pipeline, a shell assignment, a wrapper in the repository or a relative
/// PATH lookup cannot supply test evidence. Windows command lookup also checks
/// the current directory, so this adapter is unavailable there.
pub(super) fn supports(program: &str, args: &[String], env: &EnvSnapshot, root: &Path) -> bool {
    if !cfg!(unix) || program != "sh" || args.len() != 2 || args[0] != "-c" {
        return false;
    }
    if !matches!(
        args[1].as_str(),
        "go test -json -count=1" | "go test -json -count=1 ." | "go test -json -count=1 ./..."
    ) {
        return false;
    }
    let dirs = env.paths("PATH");
    ["sh", "go"].iter().all(|name| {
        for dir in &dirs {
            if !dir.is_absolute() {
                return false;
            }
            let candidate = dir.join(name);
            let metadata = match candidate.metadata() {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return false,
            };
            // Do not guess which later PATH entry the shell would choose.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            return metadata.is_file()
                && dir.canonicalize().is_ok_and(|path| !path.starts_with(root))
                && candidate
                    .canonicalize()
                    .is_ok_and(|path| !path.starts_with(root));
        }
        false
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Event {
    time: String,
    action: String,
    package: String,
    test: Option<String>,
}

#[derive(Default)]
struct Package {
    running: HashSet<String>,
    seen: HashSet<String>,
    parents: HashSet<String>,
    finished: bool,
}

/// Count passing leaf cases. A parent may pass when all its subtests skip.
/// An incomplete, malformed or contradictory stream supplies no evidence.
pub(super) fn passed(output: &ProcessOutput) -> Option<u64> {
    if !output.success() || output.truncated || output.dropped_bytes != 0 {
        return None;
    }
    let mut packages = HashMap::<String, Package>::new();
    let mut passed = 0;
    for line in output.stdout.lines() {
        let Event {
            time,
            action,
            package,
            test,
        } = serde_json::from_str(line).ok()?;
        if package.is_empty() || time.is_empty() || test.as_deref() == Some("") {
            return None;
        }
        if action == "start" && test.is_none() {
            if packages.insert(package, Package::default()).is_some() {
                return None;
            }
            continue;
        }
        let state = packages.get_mut(&package)?;
        if state.finished {
            return None;
        }
        match (action.as_str(), test) {
            ("output", _) => {}
            ("run", Some(name)) => {
                if !state.seen.insert(name.clone()) {
                    return None;
                }
                // Subtest labels can themselves contain slashes.
                for (slash, _) in name.match_indices('/') {
                    let parent = &name[..slash];
                    if state.running.contains(parent) {
                        state.parents.insert(parent.to_owned());
                    }
                }
                state.running.insert(name);
            }
            ("pause" | "cont", Some(name)) if state.running.contains(&name) => {}
            ("pass" | "skip", Some(name)) if state.running.remove(&name) => {
                if action == "pass" && !state.parents.contains(&name) {
                    passed += 1;
                }
            }
            ("pass", None) if state.running.is_empty() => state.finished = true,
            ("skip", None) if state.seen.is_empty() => state.finished = true,
            _ => return None,
        }
    }
    (!packages.is_empty() && packages.values().all(|p| p.finished)).then_some(passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(events: &[(&str, &str, Option<&str>)]) -> ProcessOutput {
        let mut stdout = String::new();
        for (pkg, action, test) in events {
            let event = serde_json::json!({
                "Package":pkg, "Time":"2026-12-20T00:15:05Z", "Test":test,
                "Action":action, "Output":"pass: 99 tests executed"
            });
            stdout.push_str(&format!("{event}\n"));
        }
        ProcessOutput {
            exit_code: Some(0),
            stdout,
            stderr: String::new(),
            timed_out: false,
            truncated: false,
            dropped_bytes: 0,
            live_dropped_bytes: 0,
        }
    }

    #[test]
    fn count_only_matched_non_skipped_leaf_tests_across_packages() {
        let mut output = stream(&[
            ("a", "start", None),
            ("a", "run", Some("TestA")),
            ("b", "start", None),
            ("b", "run", Some("TestA")),
            ("a", "run", Some("TestA/one/two")),
            ("a", "skip", Some("TestA/one/two")),
            ("a", "pass", Some("TestA")),
            ("a", "pass", None),
            ("b", "pass", Some("TestA")),
            ("b", "pass", None),
        ]);
        assert_eq!(passed(&output), Some(1));
        output.truncated = true;
        assert_eq!(passed(&output), None);
        output.truncated = false;
        output.exit_code = Some(1);
        assert_eq!(passed(&output), None);
        output.exit_code = Some(0);
        output.timed_out = true;
        assert_eq!(passed(&output), None);
    }

    #[test]
    fn package_success_and_logged_claims_cannot_prove_execution() {
        let mut output = stream(&[
            ("a", "start", None),
            ("a", "run", Some("TestA")),
            ("a", "output", Some("TestA")),
            ("a", "skip", Some("TestA")),
            ("a", "pass", None),
        ]);
        assert_eq!(passed(&output), Some(0));
        assert_eq!(
            passed(&stream(&[
                ("a", "start", None),
                ("a", "run", Some("TestA")),
                ("a", "pass", Some("TestA")),
                ("a", "skip", None)
            ])),
            None
        );
        output.stdout.push_str("unstructured");
        assert_eq!(passed(&output), None);
        assert_eq!(
            passed(&stream(&[("a", "start", None), ("a", "skip", None)])),
            Some(0)
        );
        assert_eq!(
            passed(&stream(&[("a", "start", None), ("a", "pass", None)])),
            Some(0)
        );
        assert_eq!(
            passed(&stream(&[
                ("a", "start", None),
                ("a", "pass", Some("TestA")),
                ("a", "pass", None)
            ])),
            None
        );
        assert_eq!(
            passed(&stream(&[
                ("a", "start", None),
                ("a", "run", Some("TestA")),
                ("a", "pass", Some("TestA"))
            ])),
            None
        );
        assert_eq!(
            passed(&stream(&[
                ("a", "start", None),
                ("a", "run", Some("TestA")),
                ("a", "run", Some("TestA"))
            ])),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_an_uncached_standalone_host_invocation_is_recognized() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let accepts = |path: &Path, command: &str| {
            let env = EnvSnapshot::new([("PATH".into(), path.into())], root.clone(), root.clone());
            let (program, args) = leveler_execution::shell_invocation(command);
            supports(&program, &args, &env, &root.canonicalize().unwrap())
        };
        use std::os::unix::fs::PermissionsExt;
        let install = |path: &Path| {
            std::fs::write(path, "").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let bin = dir.path();
        let target = "go test -json -count=1";
        install(&bin.join("sh"));
        std::fs::write(bin.join("go"), "").unwrap();
        assert!(!accepts(bin, target), "non-executable tool");
        install(&bin.join("go"));
        assert!(accepts(bin, target));
        install(&root.join("sh"));
        let shadow = std::env::join_paths([root.as_path(), bin]).unwrap();
        assert!(!accepts(Path::new(&shadow), target), "workspace shell");
        install(&root.join("go"));
        assert!(!accepts(&root, target));
        assert!(!accepts(Path::new("."), target));
        for command in [
            "go test -json",
            "go test -json -count=1 | cat",
            "echo go test -json -count=1",
            "go test -json -count=1 && cat proof",
            "PATH=. go test -json -count=1",
        ] {
            assert!(!accepts(dir.path(), command));
        }
    }
}
