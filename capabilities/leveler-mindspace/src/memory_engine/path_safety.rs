//! Reusable filesystem containment, bounded reads and atomic writes.
//!
//! These helpers encode the security rules shared by the legacy memory access
//! policy and MindSpace's Vault store: paths are absolute or Vault-relative with
//! no traversal, symbolic links never redirect a read or write outside the
//! configured root, reads are bounded, and replacements are written through a
//! synced temporary file in the destination directory.

use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum PathSafetyError {
    #[error("path must be absolute: {0}")]
    RelativePath(PathBuf),
    #[error("path contains traversal components: {0}")]
    Traversal(PathBuf),
    #[error("path escapes its configured root: {0}")]
    EscapesScope(PathBuf),
    #[error("symbolic links are not allowed in managed paths: {0}")]
    Symlink(PathBuf),
    #[error("path is not a regular file: {0}")]
    NotRegularFile(PathBuf),
    #[error("file is too large to read safely (limit: {limit_bytes} bytes): {path}")]
    TooLarge { path: PathBuf, limit_bytes: u64 },
    #[error("failed to inspect path {path}: {source}")]
    Inspect {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to access path {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

pub type PathSafetyResult<T> = Result<T, PathSafetyError>;

/// Lexically normalize `.` and `..` components, rejecting a `..` that would
/// escape above the first component.
pub fn normalize_path(candidate: &Path, original: &Path) -> PathSafetyResult<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(PathSafetyError::Traversal(original.to_path_buf()));
                }
            }
        }
    }
    Ok(normalized)
}

/// Canonicalize the nearest existing ancestor of `path` and reattach the
/// remaining components, so a path that does not exist yet can still be
/// resolved against the real filesystem.
pub fn resolve_nearest_existing(path: &Path) -> PathSafetyResult<PathBuf> {
    for ancestor in path.ancestors() {
        match dunce::canonicalize(ancestor) {
            Ok(canonical_ancestor) => {
                let relative = path
                    .strip_prefix(ancestor)
                    .map_err(|_| PathSafetyError::EscapesScope(path.to_path_buf()))?;
                return normalize_path(&canonical_ancestor.join(relative), path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(PathSafetyError::Inspect {
                    path: ancestor.to_path_buf(),
                    source,
                });
            }
        }
    }
    Err(PathSafetyError::EscapesScope(path.to_path_buf()))
}

/// Reject any symbolic link between `root` (inclusive) and `path`.
pub fn reject_symlink_components(root: &Path, path: &Path) -> PathSafetyResult<()> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| PathSafetyError::EscapesScope(path.to_path_buf()))?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(PathSafetyError::Symlink(current));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(source) => {
                return Err(PathSafetyError::Inspect {
                    path: current,
                    source,
                });
            }
        }
    }
    Ok(())
}

/// Resolve and prove that `path` stays inside `root` without crossing a
/// symbolic link.
pub fn ensure_contained(root: &Path, path: &Path) -> PathSafetyResult<PathBuf> {
    if !path.is_absolute() {
        return Err(PathSafetyError::RelativePath(path.to_path_buf()));
    }
    let canonical_root = dunce::canonicalize(root).map_err(|source| PathSafetyError::Inspect {
        path: root.to_path_buf(),
        source,
    })?;
    let resolved = resolve_nearest_existing(path)?;
    if !resolved.starts_with(&canonical_root) {
        return Err(PathSafetyError::EscapesScope(path.to_path_buf()));
    }
    reject_symlink_components(&canonical_root, &resolved)?;
    Ok(resolved)
}

/// Validate a Vault-relative path: `/` separators, no absolute prefix, no
/// empty/`.`/`..` component and no backslash separator ambiguity.
pub fn validate_relative_path(relative: &str) -> PathSafetyResult<PathBuf> {
    if relative.is_empty() {
        return Err(PathSafetyError::Traversal(PathBuf::from(relative)));
    }
    if relative.starts_with('/') || relative.contains('\\') {
        return Err(PathSafetyError::Traversal(PathBuf::from(relative)));
    }
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(PathSafetyError::RelativePath(path.to_path_buf()));
    }
    let mut normalized = PathBuf::new();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PathSafetyError::Traversal(path.to_path_buf()));
        }
        normalized.push(segment);
    }
    Ok(normalized)
}

/// Read a regular file without following a final symbolic link, bounded to
/// `max_bytes`. A larger file returns `TooLarge` instead of being truncated.
pub fn read_regular_nofollow(path: &Path, max_bytes: u64) -> PathSafetyResult<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path).map_err(|source| PathSafetyError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(PathSafetyError::Symlink(path.to_path_buf()));
    }
    if !metadata.is_file() {
        return Err(PathSafetyError::NotRegularFile(path.to_path_buf()));
    }
    if metadata.len() > max_bytes {
        return Err(PathSafetyError::TooLarge {
            path: path.to_path_buf(),
            limit_bytes: max_bytes,
        });
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|source| PathSafetyError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let opened = file.metadata().map_err(|source| PathSafetyError::Inspect {
        path: path.to_path_buf(),
        source,
    })?;
    if !opened.is_file() {
        return Err(PathSafetyError::NotRegularFile(path.to_path_buf()));
    }
    if opened.len() > max_bytes {
        return Err(PathSafetyError::TooLarge {
            path: path.to_path_buf(),
            limit_bytes: max_bytes,
        });
    }

    let mut bytes = Vec::with_capacity(opened.len().min(max_bytes) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|source| PathSafetyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(PathSafetyError::TooLarge {
            path: path.to_path_buf(),
            limit_bytes: max_bytes,
        });
    }
    Ok(bytes)
}

/// Flush a directory entry update to durable storage after an atomic rename.
pub fn sync_parent_dir(path: &Path) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    #[cfg(unix)]
    {
        let directory = std::fs::File::open(parent)?;
        directory.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
    }
    Ok(())
}

/// Write `contents` to a synced temporary file in the destination directory
/// and atomically publish it at `path`. With `is_new`, publishing uses
/// no-clobber semantics so an existing target is never replaced.
pub fn persist_atomically(path: &Path, contents: &[u8], is_new: bool) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
    })?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents)?;
    temporary.as_file().sync_all()?;
    if is_new {
        return temporary
            .persist_noclobber(path)
            .map(|_| ())
            .map_err(|error| error.error);
    }
    let temporary = temporary.into_temp_path();
    std::fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_reject_traversal_and_absolute() {
        assert!(validate_relative_path("03-知识/rust.md").is_ok());
        for bad in [
            "",
            "/abs.md",
            "../escape.md",
            "a/../b.md",
            "a/./b.md",
            "a\\b.md",
            "..",
            ".",
        ] {
            assert!(
                validate_relative_path(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn symlink_escape_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let outside = tempfile::tempdir().unwrap();
        let target = root.path().join("inside.md");
        std::fs::write(&target, b"inside").unwrap();
        #[cfg(unix)]
        {
            let link = root.path().join("link.md");
            std::os::unix::fs::symlink(outside.path().join("outside.md"), &link).unwrap();
            assert!(matches!(
                ensure_contained(root.path(), &link),
                Err(PathSafetyError::Symlink(_))
            ));
            assert!(matches!(
                read_regular_nofollow(&link, 1024),
                Err(PathSafetyError::Symlink(_))
            ));
        }
        let contained = ensure_contained(root.path(), &target).unwrap();
        assert_eq!(contained, dunce::canonicalize(&target).unwrap());
    }

    #[test]
    fn read_is_bounded_and_regular_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.md");
        std::fs::write(&file, b"0123456789").unwrap();
        assert!(matches!(
            read_regular_nofollow(&file, 5),
            Err(PathSafetyError::TooLarge { .. })
        ));
        std::fs::create_dir(dir.path().join("dir")).unwrap();
        assert!(matches!(
            read_regular_nofollow(&dir.path().join("dir"), 100),
            Err(PathSafetyError::NotRegularFile(_))
        ));
    }

    #[test]
    fn atomic_new_does_not_clobber_existing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.md");
        persist_atomically(&file, b"first", true).unwrap();
        assert!(persist_atomically(&file, b"second", true).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"first");
        persist_atomically(&file, b"second", false).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
    }
}
