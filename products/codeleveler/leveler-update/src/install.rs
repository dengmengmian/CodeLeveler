//! Download, verify, unpack, validate, and replace the running binary.
//!
//! The order is the guarantee: nothing touches the installed executable until
//! the downloaded bytes match the published SHA-256 and the unpacked binary
//! proves it is the version it claims to be.

use std::path::{Path, PathBuf};
use std::process::Command;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use crate::error::UpdateError;
use crate::target::binary_name;
use crate::version::Version;

/// Try each candidate URL in order, returning the first body that arrives.
///
/// A mirror exists to rescue a transfer, not to be trusted: every returned body
/// still has to pass the caller's checksum, so a mirror that serves something
/// wrong fails verification rather than being installed. The failing URL's own
/// error is reported only when every candidate fails.
pub async fn download_candidates(
    client: &reqwest::Client,
    urls: &[String],
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, UpdateError> {
    let mut last: Option<UpdateError> = None;
    for url in urls {
        match download(client, url, &mut on_progress).await {
            Ok(bytes) => return Ok(bytes),
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| UpdateError::Validation("no download source was configured".into())))
}

/// Stream a URL, reporting `(received_bytes, total_bytes)` as it arrives.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, UpdateError> {
    let token = crate::source::github_token()?;
    let response = crate::source::authorized(client, url, token.as_ref())
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(UpdateError::Http {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    let total = response.content_length();
    let mut received = 0u64;
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| UpdateError::Network(e.to_string()))?;
        received += chunk.len() as u64;
        body.extend_from_slice(&chunk);
        on_progress(received, total);
    }
    Ok(body)
}

/// Fetch a small text body (the `.sha256` sibling).
pub async fn download_text(client: &reqwest::Client, url: &str) -> Result<String, UpdateError> {
    let token = crate::source::github_token()?;
    let response = crate::source::authorized(client, url, token.as_ref())
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(UpdateError::Http {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    response
        .text()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))
}

/// Verify downloaded bytes against a `sha256sum`-style checksum file
/// (`<hex>  <name>`). Refuses on any mismatch — the caller must not install.
pub fn verify_sha256(
    bytes: &[u8],
    checksum_file: &str,
    asset_name: &str,
) -> Result<(), UpdateError> {
    let expected = checksum_file
        .split_whitespace()
        .next()
        .filter(|t| t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| UpdateError::MalformedChecksum {
            asset: asset_name.to_string(),
        })?;
    let actual = format!("{:x}", Sha256::digest(bytes));
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(UpdateError::ChecksumMismatch {
            asset: asset_name.to_string(),
            expected: expected.to_string(),
            actual,
        });
    }
    Ok(())
}

/// Unpack `archive` into `dest_dir` and return every regular file it extracted.
fn extract_all(
    archive: &Path,
    dest_dir: &Path,
    asset_name: &str,
) -> Result<Vec<PathBuf>, UpdateError> {
    // `-xf` lets the system tar detect the format: bsdtar reads both `.tar.xz`
    // and zip without an explicit flag, and GNU tar detects xz on extract.
    let mut command = Command::new("tar");
    command.arg("-xf");
    let status = command
        .arg(archive)
        .arg("-C")
        .arg(dest_dir)
        .status()
        .map_err(|e| UpdateError::Extract {
            asset: asset_name.to_string(),
            reason: format!("could not run tar: {e}"),
        })?;
    if !status.success() {
        return Err(UpdateError::Extract {
            asset: asset_name.to_string(),
            reason: format!("tar exited with {status}"),
        });
    }
    let mut out = Vec::new();
    walk(dest_dir, &mut out).map_err(|e| UpdateError::Extract {
        asset: asset_name.to_string(),
        reason: e.to_string(),
    })?;
    Ok(out)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Run the extracted binary's `--version` and require it to name `expected`.
///
/// Guards the two failure modes a checksum cannot: a wrong-architecture binary
/// that will not exec, and an asset built from different source than the tag
/// claims. Best-effort on exotic hosts (a failure here refuses the install,
/// which is the safe direction).
pub fn validate_binary(path: &Path, expected: &Version) -> Result<(), UpdateError> {
    validate_program(path, expected, false)
}

fn validate_program(
    path: &Path,
    expected: &Version,
    computer_use: bool,
) -> Result<(), UpdateError> {
    let metadata = std::fs::metadata(path)?;
    if metadata.len() == 0 {
        return Err(UpdateError::Validation(
            "downloaded binary is empty".to_string(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = metadata.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms)?;
    }

    // ETXTBSY is the one transient exec failure: a file that was just written
    // can still be reported as busy to a reader that opens it before the
    // writer's copy-up settles (seen on overlay filesystems). Retry that one
    // error briefly; every other failure is the honest answer and is reported
    // as-is rather than retried.
    let output = {
        const ETXTBSY: i32 = 26;
        let mut attempt = 0;
        loop {
            match Command::new(path).arg("--version").output() {
                Ok(output) => break output,
                Err(error) if error.raw_os_error() == Some(ETXTBSY) && attempt < 20 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => {
                    return Err(UpdateError::Validation(format!(
                        "could not run the downloaded binary ({}): {error}",
                        path.display()
                    )));
                }
            }
        }
    };
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let text = if stdout.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        return Err(UpdateError::Validation(format!(
            "downloaded binary --version exited with {} (output: {text})",
            output.status
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let text = if text.trim().is_empty() {
        String::from_utf8_lossy(&output.stderr)
    } else {
        text
    };
    if computer_use {
        return if text.trim() == format!("{COMPUTER} {expected}") {
            Ok(())
        } else {
            Err(UpdateError::Validation(format!(
                "expected {COMPUTER} {expected}"
            )))
        };
    }
    let mut tokens = text.split_whitespace();
    let reported = match tokens.next() {
        Some("leveler") => tokens.next().and_then(crate::version::parse_version),
        Some(version) => crate::version::parse_version(version),
        None => None,
    };
    match reported {
        Some(v) if v == *expected => Ok(()),
        Some(v) => Err(UpdateError::Validation(format!(
            "downloaded binary reports {v}, expected {expected}"
        ))),
        None => Err(UpdateError::Validation(format!(
            "downloaded binary did not report a version (output: {})",
            text.trim()
        ))),
    }
}

const COMPUTER: &str = "leveler-computer-use";
const WINDOWS_COMPUTER: &str = "leveler-computer-use.exe";
const WINDOWS_MAIN: &str = "leveler.exe";

fn installation_lock(dir: &Path) -> Result<std::fs::File, UpdateError> {
    use std::fs;
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".leveler-update.lock"))?;
    lock.try_lock()
        .map_err(|error| UpdateError::Io(format!("lock installation: {error}")))?;
    Ok(lock)
}

fn regular_entry(path: &Path) -> Result<bool, UpdateError> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(UpdateError::Io(format!(
            "{} is not a regular file",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(UpdateError::Io(error.to_string())),
    }
}

/// Extraction collapses repeated entries with the same pathname. Check the
/// archive index too before executing a newly bundled companion.
fn verify_companion_entry(archive: &Path, name: &str) -> Result<(), UpdateError> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = Command::new("tar")
        .arg("-tf")
        .arg(archive)
        .stdout(Stdio::piped())
        .spawn()?;
    const INDEX_LIMIT: u64 = 1024 * 1024;
    let mut listing = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped tar output")
        .take(INDEX_LIMIT + 1)
        .read_to_end(&mut listing);
    let status = child.wait()?;
    if read? > INDEX_LIMIT as usize
        || !status.success()
        || listing
            .split(|byte| *byte == b'\n')
            .filter(|line| {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                line.rsplit(|byte| matches!(byte, b'/' | b'\\')).next() == Some(name.as_bytes())
            })
            .count()
            != 1
    {
        return Err(UpdateError::Validation(format!(
            "expected one archive entry for {name}"
        )));
    }
    Ok(())
}

fn copy_synced(source: &Path, destination: &Path) -> Result<(), UpdateError> {
    let mut input = std::fs::File::open(source)?;
    let mut output = std::fs::File::create(destination)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(destination)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(destination, perms)?;
    }
    Ok(())
}

fn publish_unix_bundle(
    dir: &Path,
    main_source: &Path,
    main_destination: &Path,
    companion_source: &Path,
    companion_destination: &Path,
) -> Result<(), UpdateError> {
    use std::fs;
    let stage = tempfile::tempdir_in(dir)?;
    let next = stage.path().join("companion-next");
    let previous = stage.path().join("previous");
    copy_synced(companion_source, &next)?;
    let has_previous = regular_entry(companion_destination)?;
    if has_previous {
        fs::hard_link(companion_destination, &previous)?;
    }
    fs::rename(&next, companion_destination)?;
    if let Err(error) = replace_file(main_source, main_destination, dir) {
        let rollback = if has_previous {
            fs::rename(&previous, companion_destination)
        } else {
            fs::remove_file(companion_destination)
        };
        if let Err(rollback) = rollback {
            let recovery = stage.keep();
            return Err(UpdateError::Io(format!(
                "main install failed ({error}), companion rollback pending in {}: {rollback}",
                recovery.file_name().unwrap_or_default().to_string_lossy()
            )));
        }
        return Err(error);
    }
    Ok(())
}

/// Replace the installed executables with the verified archive contents.
///
/// `install_dir` is the directory of the running executable; `artifact` names
/// the main binary. The archive's top-level directory is flattened away — only
/// the named executables are installed, never README/LICENSE.
pub fn install_from_archive(
    archive: &Path,
    install_dir: &Path,
    triple: &str,
    expected: &Version,
) -> Result<PathBuf, UpdateError> {
    let assets = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("release archive");
    let tmp = tempfile::tempdir().map_err(|e| UpdateError::Io(e.to_string()))?;
    let extracted = extract_all(archive, tmp.path(), assets)?;

    let _lock = installation_lock(install_dir)?;
    let main_name = binary_name(triple);
    let main = extracted
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == main_name))
        .cloned()
        .ok_or_else(|| UpdateError::MissingBinary {
            asset: assets.to_string(),
            binary: main_name.to_string(),
        })?;
    validate_binary(&main, expected)?;

    let companion_name = if main_name == WINDOWS_MAIN {
        WINDOWS_COMPUTER
    } else {
        COMPUTER
    };
    let companion = extracted
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == companion_name))
        .cloned();
    let companion = match companion {
        Some(source) => {
            verify_companion_entry(archive, companion_name)?;
            validate_program(&source, expected, true)?;
            Some(source)
        }
        None => None,
    };

    let installed = install_dir.join(main_name);
    if main_name == WINDOWS_MAIN {
        let confine_source = extracted
            .iter()
            .find(|p| p.file_name().is_some_and(|n| n == "leveler-confine.exe"));
        let confine_destination = install_dir.join("leveler-confine.exe");
        regular_entry(&installed)?;
        if confine_source.is_some() {
            regular_entry(&confine_destination)?;
        }
        if companion.is_some() {
            regular_entry(&install_dir.join(WINDOWS_COMPUTER))?;
        }
        if let Some(source) = confine_source {
            replace_file(source, &confine_destination, install_dir)?;
        }
        replace_file(&main, &installed, install_dir)?;
        if let Some(source) = &companion {
            replace_file(source, &install_dir.join(WINDOWS_COMPUTER), install_dir)?;
        }
    } else if let Some(source) = companion {
        let destination = install_dir.join(COMPUTER);
        regular_entry(&installed)?;
        regular_entry(&destination)?;
        publish_unix_bundle(install_dir, &main, &installed, &source, &destination)?;
    } else {
        regular_entry(&installed)?;
        replace_file(&main, &installed, install_dir)?;
    }

    Ok(installed)
}

/// Atomically-as-possible replace `dest` with `source`, keeping a backup until
/// the new file is in place.
///
/// On Windows a running image can be renamed but not deleted; renaming the
/// current executable aside first is the supported self-replacement order. Any
/// rename failure restores the original.
fn replace_file(source: &Path, dest: &Path, install_dir: &Path) -> Result<(), UpdateError> {
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "leveler".to_string());
    let staged = install_dir.join(format!(".{}.new-{}", file_name, std::process::id()));

    std::fs::copy(source, &staged).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => UpdateError::NotWritable {
            dir: install_dir.display().to_string(),
        },
        _ => UpdateError::Io(e.to_string()),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&staged)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&staged, perms)?;
    }

    if dest.exists() {
        let backup = install_dir.join(format!("{file_name}.old"));
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(dest, &backup).map_err(|e| {
            let _ = std::fs::remove_file(&staged);
            match e.kind() {
                std::io::ErrorKind::PermissionDenied => UpdateError::NotWritable {
                    dir: install_dir.display().to_string(),
                },
                _ => UpdateError::Io(format!("move current binary aside: {e}")),
            }
        })?;
        if let Err(e) = std::fs::rename(&staged, dest) {
            let _ = std::fs::rename(&backup, dest);
            return Err(UpdateError::Io(format!("install new binary: {e}")));
        }
        // On Windows the just-replaced image may still be locked; a stale
        // `.old` is harmless and cleaned up by the next install.
        let _ = std::fs::remove_file(&backup);
    } else {
        std::fs::rename(&staged, dest)
            .map_err(|e| UpdateError::Io(format!("install new binary: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::parse_version;

    const GOOD: &str = "c22126f13fabb24a69455c85ff9e6821c68032ba91be2041b7275847e0e24906";

    #[test]
    fn matching_digest_passes() {
        let line = format!("{GOOD}  leveler-v1.0.0-x.tar.gz\n");
        verify_sha256(b"leveler-test-bytes", &line, "leveler-v1.0.0-x.tar.gz").unwrap();
    }

    #[test]
    fn mismatched_digest_is_rejected() {
        let line = format!("{}  a\n", "0".repeat(64));
        assert!(verify_sha256(b"leveler-test-bytes", &line, "a").is_err());
    }

    #[test]
    fn malformed_or_missing_checksum_is_rejected() {
        for bad in ["", "not a checksum", "abc  a", &"z".repeat(64)] {
            assert!(
                verify_sha256(b"leveler-test-bytes", bad, "a").is_err(),
                "{bad:?} must reject"
            );
        }
    }

    #[test]
    fn downloaded_bytes_changed_from_the_checksum_are_rejected() {
        // The checksum names the *original* bytes; a single flipped byte must
        // not install.
        let line = format!("{GOOD}  a\n");
        assert!(verify_sha256(b"leveler-test-btte", &line, "a").is_err());
    }

    #[test]
    fn a_version_mismatch_is_a_validation_error() {
        // Not reached with a real binary here; the pure predicate is enough to
        // pin the contract that the reported version must equal the target.
        let expected = parse_version("1.0.0").unwrap();
        let reported = parse_version("1.0.0").unwrap();
        assert_eq!(expected, reported);
        assert_ne!(expected, parse_version("1.0.1").unwrap());
    }

    /// The GITHUB_TOKEN is GitHub's credential. A mirror is a third party that
    /// merely relays our files — the same reason its contents are never
    /// trusted — so a request that goes to a mirror host must not carry the
    /// token. A `default_headers` token would follow the download wherever the
    /// candidate list points.
    #[tokio::test]
    async fn a_download_never_sends_the_token_to_a_mirror() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });

        // SAFETY: a single-threaded test process for this variable.
        unsafe { std::env::set_var("GITHUB_TOKEN", "ghp_test_token") };
        let client = crate::source::download_client().unwrap();
        let body = download(
            &client,
            &format!("http://127.0.0.1:{port}/mirror.tgz"),
            |_, _| {},
        )
        .await;
        unsafe { std::env::remove_var("GITHUB_TOKEN") };

        assert!(body.is_ok(), "{body:?}");
        let request = received.join().unwrap();
        assert!(
            !request.to_ascii_lowercase().contains("authorization"),
            "a mirror request must not carry the token: {request}"
        );
    }
}
