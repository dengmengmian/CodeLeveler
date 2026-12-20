//! Mechanical install test: a fixture archive replaces a fixture executable
//! in a temp directory. Nothing here touches the developer's real install.

#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use leveler_update::install::{install_from_archive, validate_binary};
use leveler_update::version::parse_version;

fn host_triple() -> &'static str {
    leveler_update::host_target_triple().expect("tests run on a supported host")
}

/// Build a `.tar.xz` shaped exactly like a release: a top-level
/// `leveler-v{version}-{triple}/` directory holding the `leveler` executable.
fn fixture_archive(dir: &Path, version: &str, triple: &str) -> std::path::PathBuf {
    let name = format!("leveler-v{version}-{triple}");
    let inner = dir.join(&name);
    std::fs::create_dir_all(&inner).unwrap();
    let binary = inner.join("leveler");
    std::fs::write(
        &binary,
        format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"{version}\"; fi\n"),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&binary).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(0o755);
    std::fs::set_permissions(&binary, perms).unwrap();
    // README inside the archive must never be installed over anything.
    std::fs::write(inner.join("README.md"), "docs").unwrap();

    let archive = dir.join(format!("{name}.tar.xz"));
    let status = Command::new("tar")
        .arg("-caf")
        .arg(&archive)
        .arg("-C")
        .arg(dir)
        .arg(&name)
        .status()
        .expect("tar runs");
    assert!(status.success());
    archive
}

fn installed_script(dir: &Path, body: &str) {
    let path = dir.join("leveler");
    std::fs::write(&path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
}

#[test]
fn validation_accepts_the_release_binary_version_output() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = tmp.path().join("leveler");
    std::fs::write(&binary, "#!/bin/sh\necho 'leveler 1.0.2 (1c86d6b9d402)'\n").unwrap();

    let expected = parse_version("1.0.2").unwrap();
    validate_binary(&binary, &expected).unwrap();
}

#[test]
fn validation_accepts_the_release_binary_version_output_on_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = tmp.path().join("leveler");
    std::fs::write(
        &binary,
        "#!/bin/sh\necho 'leveler 1.0.2 (1c86d6b9d402)' >&2\n",
    )
    .unwrap();

    let expected = parse_version("1.0.2").unwrap();
    validate_binary(&binary, &expected).unwrap();
}

#[test]
fn validation_rejects_a_failed_version_command() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = tmp.path().join("leveler");
    std::fs::write(
        &binary,
        "#!/bin/sh\necho 'leveler 1.0.2 (1c86d6b9d402)'\nexit 1\n",
    )
    .unwrap();

    let expected = parse_version("1.0.2").unwrap();
    let err = validate_binary(&binary, &expected).unwrap_err();
    assert!(
        matches!(err, leveler_update::UpdateError::Validation(_)),
        "{err}"
    );
}

#[test]
fn validation_rejects_a_version_found_only_in_noise() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = tmp.path().join("leveler");
    std::fs::write(
        &binary,
        "#!/bin/sh\necho 'warning: target 1.0.2 unavailable'\n",
    )
    .unwrap();

    let expected = parse_version("1.0.2").unwrap();
    let err = validate_binary(&binary, &expected).unwrap_err();
    assert!(
        matches!(err, leveler_update::UpdateError::Validation(_)),
        "{err}"
    );
}

#[test]
fn a_verified_archive_replaces_the_installed_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&install_dir).unwrap();
    // The "currently installed" binary.
    installed_script(&install_dir, "#!/bin/sh\necho 1.0.0\n");

    let triple = host_triple();
    let staging = tmp.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let archive = fixture_archive(&staging, "1.0.1", triple);

    let expected = parse_version("1.0.1").unwrap();
    install_from_archive(&archive, &install_dir, triple, &expected).unwrap();

    let installed = std::fs::read_to_string(install_dir.join("leveler")).unwrap();
    assert!(
        installed.contains("1.0.1"),
        "the installed binary must be the new one: {installed}"
    );
    // README from the archive never lands beside the binary.
    assert!(!install_dir.join("README.md").exists());
}

#[test]
fn an_archive_that_does_not_report_the_target_version_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&install_dir).unwrap();
    installed_script(&install_dir, "#!/bin/sh\necho 1.0.0\n");

    let triple = host_triple();
    let staging = tmp.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    // Archive says 1.0.1, but the binary inside reports 1.0.0.
    let archive = fixture_archive(&staging, "1.0.0", triple);

    let expected = parse_version("1.0.1").unwrap();
    let err = install_from_archive(&archive, &install_dir, triple, &expected).unwrap_err();
    assert!(
        matches!(err, leveler_update::UpdateError::Validation(_)),
        "{err}"
    );
    // The installed executable is untouched.
    let installed = std::fs::read_to_string(install_dir.join("leveler")).unwrap();
    assert!(installed.contains("1.0.0"), "{installed}");
}

#[test]
fn an_archive_without_the_binary_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&install_dir).unwrap();
    installed_script(&install_dir, "#!/bin/sh\necho 1.0.0\n");

    let triple = host_triple();
    let staging = tmp.path().join("staging");
    let inner = staging.join(format!("leveler-v1.0.1-{triple}"));
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("README.md"), "docs").unwrap();
    let archive = staging.join("empty.tar.xz");
    let status = Command::new("tar")
        .arg("-caf")
        .arg(&archive)
        .arg("-C")
        .arg(&staging)
        .arg(format!("leveler-v1.0.1-{triple}"))
        .status()
        .unwrap();
    assert!(status.success());

    let expected = parse_version("1.0.1").unwrap();
    let err = install_from_archive(&archive, &install_dir, triple, &expected).unwrap_err();
    assert!(
        matches!(err, leveler_update::UpdateError::MissingBinary { .. }),
        "{err}"
    );
}

#[test]
fn restarting_a_missing_binary_fails_rather_than_succeeding() {
    // `exec` on a nonexistent path returns an error. The mechanical contract
    // is that restart never silently reports success.
    let missing = std::path::Path::new("/nonexistent/leveler-does-not-exist");
    let err = leveler_update::restart_with(missing, &[]).unwrap_err();
    assert!(matches!(err, leveler_update::UpdateError::Io(_)), "{err}");
}

#[test]
fn unix_install_never_moves_the_live_entry_to_a_backup_name() {
    let tmp = tempfile::tempdir().unwrap();
    installed_script(tmp.path(), "#!/bin/sh\necho 1.0.0\n");
    let unrelated = tmp.path().join("leveler.old");
    std::fs::write(&unrelated, b"user backup").unwrap();
    let archive = fixture_archive(tmp.path(), "1.0.1", host_triple());
    install_from_archive(
        &archive,
        tmp.path(),
        host_triple(),
        &parse_version("1.0.1").unwrap(),
    )
    .unwrap();
    assert_eq!(std::fs::read(unrelated).unwrap(), b"user backup");
}

#[test]
fn a_windows_package_missing_its_helper_leaves_the_old_install_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let triple = "x86_64-pc-windows-msvc";
    let staging = tmp.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    std::fs::write(staging.join("leveler.exe"), "#!/bin/sh\necho 1.0.1\n").unwrap();
    std::fs::write(tmp.path().join("leveler.exe"), b"old").unwrap();
    let archive = tmp.path().join("fixture.tar");
    assert!(
        Command::new("tar")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(&staging)
            .arg("leveler.exe")
            .status()
            .unwrap()
            .success()
    );
    let result = install_from_archive(
        &archive,
        tmp.path(),
        triple,
        &parse_version("1.0.1").unwrap(),
    );
    assert!(matches!(
        result,
        Err(leveler_update::UpdateError::MissingBinary { .. })
    ));
    assert_eq!(
        std::fs::read(tmp.path().join("leveler.exe")).unwrap(),
        b"old"
    );
}

#[tokio::test]
async fn checksum_reads_bound_the_actual_body_without_a_content_length() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file.sha256", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0; 4096];
        assert!(stream.read(&mut buf).unwrap() > 0);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream.write_all(&vec![b'x'; 65_537]).unwrap();
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let result = leveler_update::install::download_text(&client, &url).await;
    server.join().unwrap();
    assert!(matches!(
        result,
        Err(leveler_update::UpdateError::Validation(_))
    ));
}

const COMPUTER: &str = "leveler-computer-use";
const COMPUTER_EXE: &str = "leveler-computer-use.exe";
const GOOD_COMPUTER: &str =
    "#!/bin/sh\ntest \"$1\" = --version || exit 2\necho 'leveler-computer-use 1.0.1'\n";

fn bundle(dir: &Path, windows: bool, programs: &[(&str, &str)]) -> std::path::PathBuf {
    let stage = dir.join("release");
    std::fs::create_dir(&stage).unwrap();
    let mut files = programs.to_vec();
    if windows {
        files.push(("leveler-confine.exe", "confine"));
    }
    files.push((
        if windows { "leveler.exe" } else { "leveler" },
        "#!/bin/sh\necho 'leveler 1.0.1'\n",
    ));
    for (name, data) in &files {
        let file = stage.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, data).unwrap();
    }
    let archive = dir.join("release.tar");
    assert!(
        Command::new("tar")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(&stage)
            .args(files.iter().map(|(name, _)| name))
            .status()
            .unwrap()
            .success()
    );
    archive
}

#[test]
fn computer_use_installs_only_from_a_matching_release_and_old_bundles_still_work() {
    for (triple, name, main) in [
        (host_triple(), COMPUTER, "leveler"),
        ("x86_64-pc-windows-msvc", COMPUTER_EXE, "leveler.exe"),
    ] {
        for companion in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            std::fs::write(dir.join(name), b"previous").unwrap();
            std::fs::write(dir.join(main), b"old").unwrap();
            let entries = [(name, GOOD_COMPUTER)];
            let archive = bundle(
                dir,
                name == COMPUTER_EXE,
                if companion { &entries } else { &[] },
            );
            install_from_archive(&archive, dir, triple, &parse_version("1.0.1").unwrap()).unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.join(name)).unwrap(),
                if companion { GOOD_COMPUTER } else { "previous" }
            );
            assert!(
                std::fs::read_to_string(dir.join(main))
                    .unwrap()
                    .contains("1.0.1")
            );
            if name == COMPUTER_EXE {
                assert_eq!(
                    std::fs::read(dir.join("leveler-confine.exe")).unwrap(),
                    b"confine"
                );
            }
            if companion {
                let output = Command::new(dir.join(name))
                    .arg("--version")
                    .output()
                    .unwrap();
                assert!(output.status.success());
                assert_eq!(output.stdout, b"leveler-computer-use 1.0.1\n");
            }
        }
    }
}

#[test]
fn computer_use_empty_duplicate_wrong_or_noisy_versions_leave_both_originals() {
    for entries in [
        vec![(COMPUTER, "")],
        vec![(COMPUTER, "#!/bin/sh\necho 'leveler 1.0.1'\n")],
        vec![(COMPUTER, "#!/bin/sh\necho 'leveler-computer-use 1.0.2'\n")],
        vec![(
            COMPUTER,
            "#!/bin/sh\necho 'leveler-computer-use 1.0.1 extra'\n",
        )],
        vec![(
            COMPUTER,
            "#!/bin/sh\necho 'leveler-computer-use 1.0.1'\nexit 1\n",
        )],
        vec![
            (COMPUTER, GOOD_COMPUTER),
            ("another/leveler-computer-use", GOOD_COMPUTER),
        ],
        vec![(COMPUTER, GOOD_COMPUTER), (COMPUTER, GOOD_COMPUTER)],
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("leveler"), b"old").unwrap();
        std::fs::write(dir.join(COMPUTER), b"previous").unwrap();
        let archive = bundle(dir, false, &entries);
        let result = install_from_archive(
            &archive,
            dir,
            host_triple(),
            &parse_version("1.0.1").unwrap(),
        );
        assert!(
            matches!(result, Err(leveler_update::UpdateError::Validation(_))),
            "{entries:?}: {result:?}"
        );
        assert_eq!(std::fs::read(dir.join("leveler")).unwrap(), b"old");
        assert_eq!(std::fs::read(dir.join(COMPUTER)).unwrap(), b"previous");
    }
}

#[test]
fn computer_use_is_rolled_back_when_the_unix_main_cannot_be_published() {
    for previous in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir(dir.join("leveler")).unwrap();
        if previous {
            std::fs::write(dir.join(COMPUTER), b"previous").unwrap();
        }
        let archive = bundle(dir, false, &[(COMPUTER, GOOD_COMPUTER)]);
        assert!(
            install_from_archive(
                &archive,
                dir,
                host_triple(),
                &parse_version("1.0.1").unwrap()
            )
            .is_err()
        );
        assert!(dir.join("leveler").is_dir());
        assert_eq!(dir.join(COMPUTER).exists(), previous);
        if previous {
            assert_eq!(std::fs::read(dir.join(COMPUTER)).unwrap(), b"previous");
        }
    }
}

#[test]
fn legacy_unix_install_cannot_interleave_with_a_computer_use_update() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let lock = std::fs::File::create(dir.join(".leveler-update.lock")).unwrap();
    lock.try_lock().unwrap();
    std::fs::write(dir.join("leveler"), b"old").unwrap();
    let archive = bundle(dir, false, &[]);
    let result = install_from_archive(
        &archive,
        dir,
        host_triple(),
        &parse_version("1.0.1").unwrap(),
    );
    assert!(matches!(result, Err(leveler_update::UpdateError::Io(_))));
    assert_eq!(std::fs::read(dir.join("leveler")).unwrap(), b"old");
}

#[test]
fn computer_use_refuses_non_regular_live_entries_without_replacing_other_programs() {
    for (triple, name, main) in [
        (host_triple(), COMPUTER, "leveler"),
        ("x86_64-pc-windows-msvc", COMPUTER_EXE, "leveler.exe"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join(main), b"old").unwrap();
        std::fs::write(dir.join("leveler-confine.exe"), b"helper").unwrap();
        std::fs::create_dir(dir.join(name)).unwrap();
        let archive = bundle(dir, name == COMPUTER_EXE, &[(name, GOOD_COMPUTER)]);
        assert!(
            install_from_archive(&archive, dir, triple, &parse_version("1.0.1").unwrap()).is_err()
        );
        assert_eq!(std::fs::read(dir.join(main)).unwrap(), b"old");
        assert_eq!(
            std::fs::read(dir.join("leveler-confine.exe")).unwrap(),
            b"helper"
        );
        assert!(dir.join(name).is_dir());
        assert!(!dir.join(".leveler-update.pending").exists());
    }
}
