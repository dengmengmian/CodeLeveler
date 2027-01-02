//! F1 test-environment isolation and negative controls.
//!
//! Proves the shared isolation helper fails closed for missing/empty
//! environment, explicit real-vault overrides, symlink and parent-dir escapes,
//! real-daemon sockets, wrong user-data directories, lost child environment
//! and colliding roots — without ever writing to the real user Vault.

#[path = "support/isolated_env.rs"]
mod isolated_env;

use std::ffi::OsStr;
use std::path::Path;

#[cfg(unix)]
use isolated_env::validate_child_environment;
use isolated_env::{
    IsolatedTestEnv, IsolationError, REAL_VAULT_RELATIVE, has_parent_redirect, validate_target,
};

fn outside_dir(prefix: &str) -> tempfile::TempDir {
    let base = option_env!("CARGO_TARGET_TMPDIR")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(base)
        .unwrap()
}

#[test]
fn process_environment_points_every_writable_root_inside_the_test_root() {
    let env = IsolatedTestEnv::init_process("msm-isolation-process");
    assert_eq!(std::env::var_os("HOME").unwrap(), env.home().as_os_str());
    assert_eq!(
        std::env::var_os("LEVELER_HOME").unwrap(),
        env.leveler_home().as_os_str()
    );
    assert!(
        env.guard_path(&env.leveler_home().join("mindspace/vault"))
            .is_ok()
    );
    assert!(
        env.guard_path(&env.leveler_home().join("mindspace/state"))
            .is_ok()
    );
    assert!(
        env.guard_path(&env.root().join("electron-user-data"))
            .is_ok()
    );
    assert!(
        env.guard_path(&env.leveler_home().join("run/runtime.sock"))
            .is_ok()
    );
    assert!(env.guard_path(&env.root().join("obsidian-vault")).is_ok());
}

#[test]
fn missing_or_empty_environment_fails_closed() {
    let env = IsolatedTestEnv::create("msm-isolation-env").unwrap();
    let target = env.leveler_home().join("mindspace/vault");
    assert!(matches!(
        validate_target(
            env.root(),
            None,
            Some(env.leveler_home().as_os_str()),
            None,
            &target
        ),
        Err(IsolationError::MissingVar("HOME"))
    ));
    assert!(matches!(
        validate_target(
            env.root(),
            Some(env.home().as_os_str()),
            None,
            None,
            &target
        ),
        Err(IsolationError::MissingVar("LEVELER_HOME"))
    ));
    assert!(matches!(
        validate_target(
            env.root(),
            Some(OsStr::new("")),
            Some(env.leveler_home().as_os_str()),
            None,
            &target
        ),
        Err(IsolationError::EmptyVar("HOME"))
    ));
    assert!(matches!(
        validate_target(
            env.root(),
            Some(env.home().as_os_str()),
            Some(OsStr::new("")),
            None,
            &target
        ),
        Err(IsolationError::EmptyVar("LEVELER_HOME"))
    ));
    assert!(matches!(
        validate_target(
            env.root(),
            Some(Path::new("relative").as_os_str()),
            Some(env.leveler_home().as_os_str()),
            None,
            &target
        ),
        Err(IsolationError::NotAbsolute(_))
    ));
    // Inherited environment that points HOME outside the test root is not
    // isolation, even if the target itself sits under the root.
    let outside = outside_dir("msm-isolation-foreign-home");
    assert!(matches!(
        validate_target(
            env.root(),
            Some(outside.path().as_os_str()),
            Some(env.leveler_home().as_os_str()),
            None,
            &target
        ),
        Err(IsolationError::OutsideRoot { .. })
    ));
}

#[test]
fn real_vault_and_real_leveler_home_overlaps_are_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-real").unwrap();
    let synthetic_real = env.root().join("real-user");
    std::fs::create_dir_all(&synthetic_real).unwrap();
    let real_vault = synthetic_real.join(REAL_VAULT_RELATIVE);
    std::fs::create_dir_all(&real_vault).unwrap();
    let real_leveler = synthetic_real.join(".leveler");
    std::fs::create_dir_all(&real_leveler).unwrap();

    for target in [
        real_vault.join("06-Memory/Preferences/x.md"),
        real_leveler.join("mindspace/state/sessions.db"),
        real_leveler.join("state/no-workspace/sessions.db"),
        synthetic_real.join(".leveler"),
    ] {
        let result = validate_target(
            env.root(),
            Some(env.home().as_os_str()),
            Some(env.leveler_home().as_os_str()),
            Some(&synthetic_real),
            &target,
        );
        assert!(
            matches!(result, Err(IsolationError::OverlapsRealHome { .. })),
            "{} -> {result:?}",
            target.display()
        );
    }
}

#[test]
fn explicit_external_vault_override_is_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-override").unwrap();
    let outside = outside_dir("msm-isolation-external-vault");
    let external_vault = outside.path().join("leveler-mindspace");
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        None,
        &external_vault,
    );
    assert!(
        matches!(result, Err(IsolationError::OutsideRoot { .. })),
        "{result:?}"
    );
}

#[cfg(unix)]
#[test]
fn symlink_and_dangling_symlink_escapes_are_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-symlink").unwrap();
    let outside = outside_dir("msm-isolation-symlink-target");
    std::os::unix::fs::symlink(outside.path(), env.root().join("escape")).unwrap();
    let through_symlink = env.root().join("escape/leveler-mindspace/memory.md");
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        None,
        &through_symlink,
    );
    assert!(
        matches!(result, Err(IsolationError::OutsideRoot { .. })),
        "{result:?}"
    );

    let dangling = env.root().join("dangling");
    std::os::unix::fs::symlink(outside.path().join("new-vault"), &dangling).unwrap();
    let through_dangling = dangling.join("06-Memory/Preferences/x.md");
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        None,
        &through_dangling,
    );
    assert!(
        matches!(result, Err(IsolationError::OutsideRoot { .. })),
        "{result:?}"
    );
}

#[test]
fn parent_directory_redirect_is_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-parent").unwrap();
    // Build lexically: Windows `PathBuf::push` collapses `..` on verbatim
    // roots, while the security boundary must still see the raw spelling.
    let redirected =
        std::path::PathBuf::from(format!("{}/home/../../msm-escape", env.root().display()));
    assert!(has_parent_redirect(&redirected));
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        None,
        &redirected,
    );
    assert!(
        matches!(result, Err(IsolationError::OutsideRoot { .. })),
        "{result:?}"
    );
}

#[test]
fn real_daemon_socket_and_wrong_user_data_directory_are_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-socket").unwrap();
    let outside = outside_dir("msm-isolation-real-home");
    let real_home = outside.path();
    let real_leveler = real_home.join(".leveler");
    std::fs::create_dir_all(real_leveler.join("run")).unwrap();
    let real_socket = real_leveler.join("run/runtime.sock");
    std::fs::write(&real_socket, b"").unwrap();
    assert!(matches!(
        validate_target(
            env.root(),
            Some(env.home().as_os_str()),
            Some(env.leveler_home().as_os_str()),
            Some(real_home),
            &real_socket
        ),
        Err(IsolationError::OutsideRoot { .. })
    ));
    let wrong_user_data = real_home.join("Library/Application Support/CodeLeveler");
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        Some(real_home),
        &wrong_user_data,
    );
    assert!(
        matches!(result, Err(IsolationError::OutsideRoot { .. })),
        "{result:?}"
    );
    // A socket path inside the isolated home is accepted; a socket name that
    // points elsewhere through the isolated root is not.
    let ok = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        Some(real_home),
        &env.leveler_home().join("run/runtime.sock"),
    );
    assert!(ok.is_ok(), "{ok:?}");
}

#[cfg(unix)]
#[test]
fn child_process_env_is_inherited_and_loss_fails_closed() {
    let env = IsolatedTestEnv::init_process("msm-isolation-child");
    let output = env
        .child_command("sh")
        .args(["-c", "printf '%s\\n%s' \"$HOME\" \"$LEVELER_HOME\""])
        .output()
        .expect("spawn isolated child");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        vec![
            env.home().to_str().unwrap(),
            env.leveler_home().to_str().unwrap()
        ]
    );

    let pairs = env.child_environment();
    let resolved = validate_child_environment(env.root(), &pairs, env.real_home())
        .expect("isolated child env");
    assert_eq!(resolved, env.leveler_home());

    let without_leveler: Vec<_> = pairs
        .iter()
        .filter(|(key, _)| key != OsStr::new("LEVELER_HOME"))
        .cloned()
        .collect();
    assert!(matches!(
        validate_child_environment(env.root(), &without_leveler, env.real_home()),
        Err(IsolationError::MissingVar("LEVELER_HOME"))
    ));

    let mut real_leveler = pairs.clone();
    let outside = outside_dir("msm-isolation-child-real");
    let real = outside.path().join(".leveler");
    std::fs::create_dir_all(&real).unwrap();
    for (key, value) in &mut real_leveler {
        if key == OsStr::new("LEVELER_HOME") {
            *value = real.clone().into_os_string();
        }
    }
    assert!(matches!(
        validate_child_environment(env.root(), &real_leveler, env.real_home()),
        Err(IsolationError::OutsideRoot { .. })
    ));
}

#[test]
fn parallel_test_roots_cannot_collide() {
    let first = IsolatedTestEnv::create("msm-isolation-parallel").unwrap();
    let second = IsolatedTestEnv::create("msm-isolation-parallel").unwrap();
    assert_ne!(first.root(), second.root());
    assert_ne!(first.leveler_home(), second.leveler_home());
    assert!(matches!(
        validate_target(
            first.root(),
            Some(first.home().as_os_str()),
            Some(first.leveler_home().as_os_str()),
            None,
            second.leveler_home()
        ),
        Err(IsolationError::OutsideRoot { .. })
    ));
    assert!(matches!(
        validate_target(
            second.root(),
            Some(second.home().as_os_str()),
            Some(second.leveler_home().as_os_str()),
            None,
            first.leveler_home()
        ),
        Err(IsolationError::OutsideRoot { .. })
    ));
}

#[test]
fn wrong_obsidian_vault_path_is_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-obsidian").unwrap();
    let outside = outside_dir("msm-isolation-obsidian-vault");
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        None,
        Path::new(&outside.path().join("real-vault")),
    );
    assert!(matches!(result, Err(IsolationError::OutsideRoot { .. })));
}

#[test]
fn inherited_config_and_existing_real_daemon_fail_closed() {
    let env = IsolatedTestEnv::create("msm-isolation-config").unwrap();
    let outside = outside_dir("msm-isolation-config-real");
    let real_home = outside.path();
    let real_leveler = real_home.join(".leveler");
    std::fs::create_dir_all(real_leveler.join("run")).unwrap();
    let config = real_leveler.join("config.toml");
    std::fs::write(&config, "[mindspace]\nvault_path = \"real\"\n").unwrap();
    let socket = real_leveler.join("run/runtime.sock");
    std::fs::write(&socket, b"").unwrap();
    let pid_file = real_leveler.join("run/runtime.pid");
    std::fs::write(&pid_file, b"4242").unwrap();

    // A config file or a live daemon owned by the real home must never be
    // adopted, even when it already exists on disk.
    for target in [&config, &socket, &pid_file] {
        let result = validate_target(
            env.root(),
            Some(env.home().as_os_str()),
            Some(env.leveler_home().as_os_str()),
            Some(real_home),
            target,
        );
        assert!(
            matches!(
                result,
                Err(IsolationError::OutsideRoot { .. })
                    | Err(IsolationError::OverlapsRealHome { .. })
            ),
            "{} -> {result:?}",
            target.display()
        );
    }

    // The isolated counterparts inside the test root are accepted.
    for target in [
        env.leveler_home().join("config.toml"),
        env.leveler_home().join("run/runtime.sock"),
        env.leveler_home().join("run/runtime.pid"),
    ] {
        assert!(
            validate_target(
                env.root(),
                Some(env.home().as_os_str()),
                Some(env.leveler_home().as_os_str()),
                Some(real_home),
                &target,
            )
            .is_ok()
        );
    }
}

#[test]
fn explicit_config_override_outside_root_is_rejected() {
    let env = IsolatedTestEnv::create("msm-isolation-config-escape").unwrap();
    let outside = outside_dir("msm-isolation-config-external");
    let external_config = outside.path().join("config.toml");
    std::fs::write(&external_config, "[mindspace]\nvault_path = \"x\"\n").unwrap();
    let result = validate_target(
        env.root(),
        Some(env.home().as_os_str()),
        Some(env.leveler_home().as_os_str()),
        Some(env.real_home().unwrap_or(env.home())),
        &external_config,
    );
    assert!(matches!(result, Err(IsolationError::OutsideRoot { .. })));
}
