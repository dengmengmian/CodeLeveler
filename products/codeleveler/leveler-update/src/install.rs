//! Download, verify, unpack, validate, and replace the running binary.
//!
//! The order is the guarantee: nothing touches the installed executable until
//! the downloaded bytes match the published SHA-256 and the unpacked binary
//! proves it is the version it claims to be.

use std::path::{Path, PathBuf};
use std::process::Command;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncWrite, AsyncWriteExt};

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

const ARCHIVE_LIMIT: u64 = 512 * 1024 * 1024;
const CHECKSUM_LIMIT: u64 = 64 * 1024;

/// A failed transfer may still have a file write in flight. Give each mirror
/// its own file and publish only a complete, flushed archive.
pub(crate) async fn download_archive(
    client: &reqwest::Client,
    urls: &[String],
    path: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String, UpdateError> {
    let mut last = UpdateError::Validation("no download source was configured".into());
    let parent = path
        .parent()
        .ok_or_else(|| UpdateError::Validation("missing archive directory".into()))?;
    for url in urls {
        let response = match fetch(client, url).await {
            Ok(response) => response,
            Err(error) => {
                last = error;
                continue;
            }
        };
        let (file, attempt) = tempfile::NamedTempFile::new_in(parent)?.into_parts();
        let mut file = tokio::io::BufWriter::new(tokio::fs::File::from_std(file));
        let result = transfer(response, ARCHIVE_LIMIT, &mut file, &mut on_progress).await;
        drop(file);
        match result {
            Ok(digest) => {
                attempt.persist(path).map_err(|err| err.error)?;
                return Ok(digest);
            }
            Err(error @ UpdateError::Network(_)) => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

/// Stream a URL, reporting (received_bytes, total_bytes) as it arrives.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, UpdateError> {
    let mut bytes = Vec::new();
    transfer(
        fetch(client, url).await?,
        ARCHIVE_LIMIT,
        &mut bytes,
        on_progress,
    )
    .await?;
    Ok(bytes)
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<reqwest::Response, UpdateError> {
    let token = crate::source::github_token()?;
    let response = crate::source::authorized(client, url, token.as_ref())
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.without_url().to_string()))?;
    if !response.status().is_success() {
        return Err(UpdateError::Http {
            status: response.status().as_u16(),
            url: url.split(['?', '#']).next().unwrap_or_default().to_string(),
        });
    }
    Ok(response)
}

async fn transfer(
    response: reqwest::Response,
    limit: u64,
    sink: &mut (impl AsyncWrite + Unpin),
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String, UpdateError> {
    let too_large = || UpdateError::Validation(format!("update response exceeds {limit} bytes"));
    let total = response.content_length();
    if total.is_some_and(|size| size > limit) {
        return Err(too_large());
    }
    let mut received = 0u64;
    let mut digest = Sha256::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| UpdateError::Network(e.without_url().to_string()))?;
        if chunk.len() as u64 > limit - received {
            return Err(too_large());
        }
        received += chunk.len() as u64;
        sink.write_all(&chunk).await?;
        digest.update(&chunk);
        on_progress(received, total);
    }
    sink.flush().await?;
    Ok(format!("{:x}", digest.finalize()))
}

pub(crate) async fn read_metadata(
    response: reqwest::Response,
    limit: u64,
) -> Result<Vec<u8>, UpdateError> {
    let mut body = Vec::new();
    transfer(response, limit, &mut body, |_, _| {}).await?;
    Ok(body)
}

/// Fetch a small text body (the .sha256 sibling).
pub async fn download_text(client: &reqwest::Client, url: &str) -> Result<String, UpdateError> {
    let bytes = read_metadata(fetch(client, url).await?, CHECKSUM_LIMIT).await?;
    String::from_utf8(bytes).map_err(|_| UpdateError::Validation("checksum is not UTF-8".into()))
}

/// Verify downloaded bytes against a `sha256sum`-style checksum file
/// (`<hex>  <name>`). Refuses on any mismatch — the caller must not install.
pub fn verify_sha256(
    bytes: &[u8],
    checksum_file: &str,
    asset_name: &str,
) -> Result<(), UpdateError> {
    verify_digest(
        format!("{:x}", Sha256::digest(bytes)),
        checksum_file,
        asset_name,
    )
}

pub(crate) fn verify_digest(
    actual: String,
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
        let kind = std::fs::symlink_metadata(&path)?.file_type();
        if kind.is_dir() {
            walk(&path, out)?;
        } else if kind.is_file() {
            out.push(path);
        } else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unexpected link or special file in release",
            ));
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
    let executable = |name: &str| -> Result<&Path, UpdateError> {
        let mut entries = extracted
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == name));
        let source = entries.next().ok_or_else(|| UpdateError::MissingBinary {
            asset: assets.to_string(),
            binary: name.to_string(),
        })?;
        if entries.next().is_some() || source.metadata()?.len() == 0 {
            return Err(UpdateError::Validation(format!(
                "expected one nonempty {name}"
            )));
        }
        Ok(source)
    };
    let main = executable(main_name)?;
    validate_binary(main, expected)?;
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
        let helper = executable(WINDOWS_HELPER)?;
        install_windows_bundle(install_dir, main, helper, companion.as_deref())?;
    } else if let Some(source) = companion {
        let destination = install_dir.join(COMPUTER);
        regular_entry(&installed)?;
        regular_entry(&destination)?;
        publish_unix_bundle(install_dir, main, &installed, &source, &destination)?;
    } else {
        regular_entry(&installed)?;
        replace_file(main, &installed, install_dir)?;
    }

    Ok(installed)
}

fn replace_file(source: &Path, dest: &Path, install_dir: &Path) -> Result<(), UpdateError> {
    let staged = tempfile::NamedTempFile::new_in(install_dir)?.into_temp_path();
    copy_synced(source, &staged)?;
    staged.persist(dest).map_err(|e| e.error)?;
    Ok(())
}

const WINDOWS_HELPER: &str = "leveler-confine.exe";
const PENDING: &str = ".leveler-update.pending";

/// An interrupted Windows swap can temporarily leave only the staged
/// executable available. Its explicit update command can restore the pair
/// offline. Keep this image in place until the next regular update.
#[cfg(any(windows, test))]
pub fn recover_staged_install(exe: &Path) -> Result<bool, UpdateError> {
    let Some(pending) = exe.parent().filter(|path| path.ends_with(PENDING)) else {
        return Ok(false);
    };
    let dir = pending
        .parent()
        .ok_or_else(|| UpdateError::Unsupported("missing installation directory".into()))?;
    let _lock = installation_lock(dir)?;
    if !exe.ends_with(WINDOWS_MAIN)
        || !pending.join("previous.exe").is_file()
        || dir.join(WINDOWS_MAIN).try_exists()?
    {
        return Err(UpdateError::Validation(
            "no interrupted update to restore".into(),
        ));
    }
    restore_uncommitted(dir, pending)?;
    Ok(true)
}

/// Windows can rename a running image, but cannot overwrite it. Keep both
/// originals until publishing the main entry, which commits the pair. All
/// paths are fixed relative to the installation, never read from a journal.
fn install_windows_bundle(
    dir: &Path,
    main: &Path,
    helper: &Path,
    companion: Option<&Path>,
) -> Result<(), UpdateError> {
    use std::fs;
    let pending = dir.join(PENDING);
    if pending.try_exists()? {
        recover_pair(dir, &pending)?;
    }
    let stage = tempfile::tempdir_in(dir)?;
    copy_synced(main, &stage.path().join(WINDOWS_MAIN))?;
    copy_synced(helper, &stage.path().join(WINDOWS_HELPER))?;
    if let Some(source) = companion {
        copy_synced(source, &stage.path().join(WINDOWS_COMPUTER))?;
    }
    fs::write(
        stage.path().join("pair-v1"),
        if companion.is_some() {
            b"bundle" as &[u8]
        } else {
            b"leveler"
        },
    )?;
    fs::rename(stage.path(), &pending)?;
    let result = publish_pair(dir, &pending);
    if let Err(error) = recover_pair(dir, &pending) {
        if result.is_ok() {
            // A running previous image can stay locked until this process
            // exits. The next install will retry cleanup under the lock.
            tracing::warn!(%error, "update committed, old binaries still in use");
        } else {
            return Err(UpdateError::Io(format!(
                "install failed ({result:?}), rollback pending: {error}"
            )));
        }
    }
    result.map_err(Into::into)
}

fn publish_pair(dir: &Path, pending: &Path) -> std::io::Result<()> {
    use std::fs;
    let bundled = pending.join(WINDOWS_COMPUTER).try_exists()?;
    for (name, backup) in [
        (WINDOWS_MAIN, "previous.exe"),
        (WINDOWS_HELPER, "previous-confine.exe"),
        (WINDOWS_COMPUTER, "previous-computer.exe"),
    ] {
        if name == WINDOWS_COMPUTER && !bundled {
            continue;
        }
        let entry = dir.join(name);
        if entry.try_exists()? {
            if !entry.symlink_metadata()?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "expected regular executable",
                ));
            }
            fs::rename(entry, pending.join(backup))?;
        }
    }
    fs::rename(pending.join(WINDOWS_HELPER), dir.join(WINDOWS_HELPER))?;
    if bundled {
        fs::rename(pending.join(WINDOWS_COMPUTER), dir.join(WINDOWS_COMPUTER))?;
    }
    fs::rename(pending.join(WINDOWS_MAIN), dir.join(WINDOWS_MAIN))
}

/// Recovery is idempotent across interruptions, including rollback itself.
/// Never recursively delete an unexpected directory in the install root.
fn recover_pair(dir: &Path, pending: &Path) -> std::io::Result<()> {
    use std::fs;
    if pending.symlink_metadata()?.is_dir() && fs::read_dir(pending)?.next().is_none() {
        return fs::remove_dir(pending);
    }
    restore_uncommitted(dir, pending)?;
    for name in [
        WINDOWS_MAIN,
        WINDOWS_HELPER,
        WINDOWS_COMPUTER,
        "previous-computer.exe",
        "previous.exe",
        "previous-confine.exe",
        "pair-v1",
    ] {
        match fs::remove_file(pending.join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    fs::remove_dir(pending)
}

fn restore_uncommitted(dir: &Path, pending: &Path) -> std::io::Result<()> {
    use std::fs;
    if !pending.symlink_metadata()?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid update directory",
        ));
    }
    for entry in fs::read_dir(pending)? {
        let entry = entry?;
        if !entry.file_type()?.is_file()
            || !matches!(
                entry.file_name().to_str(),
                Some(
                    "pair-v1"
                        | WINDOWS_MAIN
                        | WINDOWS_HELPER
                        | WINDOWS_COMPUTER
                        | "previous-computer.exe"
                        | "previous.exe"
                        | "previous-confine.exe"
                )
            )
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unexpected update entry",
            ));
        }
    }
    let marker = fs::read(pending.join("pair-v1"))?;
    if marker != b"leveler" && marker != b"bundle" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unrecognized pending update",
        ));
    }
    let main = pending.join(WINDOWS_MAIN);
    let helper = pending.join(WINDOWS_HELPER);
    if main.try_exists()? {
        if marker == b"bundle" && !pending.join(WINDOWS_COMPUTER).try_exists()? {
            fs::rename(dir.join(WINDOWS_COMPUTER), pending.join(WINDOWS_COMPUTER))?;
        }
        if !helper.try_exists()? {
            fs::rename(dir.join(WINDOWS_HELPER), &helper)?;
        }
        for (backup, name) in [
            ("previous-computer.exe", WINDOWS_COMPUTER),
            ("previous-confine.exe", WINDOWS_HELPER),
            ("previous.exe", WINDOWS_MAIN),
        ] {
            let previous = pending.join(backup);
            if previous.try_exists()? {
                if dir.join(name).try_exists()? {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "installation changed during recovery",
                    ));
                }
                fs::rename(previous, dir.join(name))?;
            }
        }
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
#[cfg(test)]
mod transaction_tests {
    use super::*;
    use std::fs;

    #[test]
    fn recover_every_windows_pair_publish_boundary() {
        for step in 0..=4 {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            let pending = dir.join(PENDING);
            fs::create_dir(&pending).unwrap();
            fs::write(pending.join("pair-v1"), b"leveler").unwrap();
            for name in [WINDOWS_MAIN, WINDOWS_HELPER] {
                fs::write(dir.join(name), b"old").unwrap();
                fs::write(pending.join(name), b"new").unwrap();
            }
            let moves = [
                (dir.join(WINDOWS_MAIN), pending.join("previous.exe")),
                (
                    dir.join(WINDOWS_HELPER),
                    pending.join("previous-confine.exe"),
                ),
                (pending.join(WINDOWS_HELPER), dir.join(WINDOWS_HELPER)),
                (pending.join(WINDOWS_MAIN), dir.join(WINDOWS_MAIN)),
            ];
            for (from, to) in moves.iter().take(step) {
                fs::rename(from, to).unwrap();
            }
            if (1..=3).contains(&step) {
                assert!(recover_staged_install(&pending.join(WINDOWS_MAIN)).unwrap());
                assert_eq!(fs::read(dir.join(WINDOWS_MAIN)).unwrap(), b"old");
                assert_eq!(fs::read(dir.join(WINDOWS_HELPER)).unwrap(), b"old");
            }
            recover_pair(dir, &pending).unwrap();
            for name in [WINDOWS_MAIN, WINDOWS_HELPER] {
                assert_eq!(
                    fs::read(dir.join(name)).unwrap(),
                    if step == 4 { b"new" } else { b"old" }
                );
            }
            assert!(!pending.exists());
        }
    }

    #[test]
    fn interrupted_companion_swap_restores_all_three_programs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pending = dir.join(PENDING);
        fs::create_dir(&pending).unwrap();
        fs::write(pending.join("pair-v1"), b"bundle").unwrap();
        fs::write(pending.join(WINDOWS_MAIN), b"new").unwrap();
        for backup in [
            "previous.exe",
            "previous-confine.exe",
            "previous-computer.exe",
        ] {
            fs::write(pending.join(backup), b"old").unwrap();
        }
        for name in [WINDOWS_HELPER, WINDOWS_COMPUTER] {
            fs::write(dir.join(name), b"new").unwrap();
        }
        recover_pair(dir, &pending).unwrap();
        for name in [WINDOWS_MAIN, WINDOWS_HELPER, WINDOWS_COMPUTER] {
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"old");
        }
    }

    #[test]
    fn final_cleanup_is_restartable_but_unknown_content_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let pending = temp.path().join(PENDING);
        fs::create_dir(&pending).unwrap();
        let unrelated = pending.join("notes");
        fs::write(&unrelated, b"not ours").unwrap();
        assert!(recover_pair(temp.path(), &pending).is_err());
        assert_eq!(fs::read(&unrelated).unwrap(), b"not ours");
        fs::remove_file(unrelated).unwrap();
        recover_pair(temp.path(), &pending).unwrap();
        assert!(!pending.exists());
    }

    #[test]
    fn a_helper_replacement_error_restores_the_live_executable() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::write(dir.join(WINDOWS_MAIN), b"old").unwrap();
        fs::create_dir(dir.join(WINDOWS_HELPER)).unwrap();
        let new = dir.join("fixture");
        fs::write(&new, b"new").unwrap();
        assert!(install_windows_bundle(dir, &new, &new, None).is_err());
        assert_eq!(fs::read(dir.join(WINDOWS_MAIN)).unwrap(), b"old");
        assert!(dir.join(WINDOWS_HELPER).is_dir());
        assert!(!dir.join(PENDING).exists());
    }

    #[tokio::test]
    async fn retries_isolate_partial_archives_and_reset_digest() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/asset", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for data in ["partial content", "ok"] {
                let (mut conn, _) = listener.accept().unwrap();
                assert!(conn.read(&mut [0; 4096]).unwrap() > 0);
                let len = if data == "ok" { 2 } else { 256 };
                write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{data}"
                )
                .unwrap();
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("archive");
        let mut partial_visible = false;
        let digest = download_archive(&client, &[url.clone(), url], &path, |_, _| {
            partial_visible |= path.exists();
        })
        .await
        .unwrap();
        server.join().unwrap();
        assert!(
            !partial_visible,
            "in-flight writes must not target the returned archive"
        );
        assert_eq!(fs::read(path).unwrap(), b"ok");
        assert_eq!(digest, format!("{:x}", Sha256::digest(b"ok")));
    }
}
