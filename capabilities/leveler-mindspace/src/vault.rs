//! Vault layout, bounded scanning and safe path resolution.
//!
//! The Vault is the human-owned Markdown tree. Directory names are browsing
//! conventions, not identity. Dot directories (`.obsidian`, `.git`, `.trash`,
//! `.mindspace`) and configured ignore entries are never scanned.

use std::path::{Path, PathBuf};

use crate::memory_engine::path_safety::{
    PathSafetyError, read_regular_nofollow, reject_symlink_components, resolve_nearest_existing,
    validate_relative_path,
};

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::model::{is_ignored_relative_path, validate_markdown_path};

pub use crate::layout::{
    DEFAULT_VAULT_DIRS, HOME_FILE_NAME, LEGACY_HOME_FILE_NAME, LEGACY_VAULT_DIRS, VaultLayout,
    VaultLayoutDetection, detect_layout,
};
pub const SPACE_HELPER_DIR: &str = ".mindspace";
pub const SPACE_HELPER_FILE: &str = ".mindspace/space.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanIssueKind {
    TooLarge,
    ReadError,
    SymlinkIgnored,
    NonRegular,
    ScanLimit,
}

impl ScanIssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::ReadError => "read_error",
            Self::SymlinkIgnored => "symlink_ignored",
            Self::NonRegular => "non_regular",
            Self::ScanLimit => "scan_limit",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanIssue {
    pub path: String,
    pub kind: ScanIssueKind,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub enum ScannedContent {
    Read { bytes: Vec<u8>, hash: String },
    Error { kind: ScanIssueKind, detail: String },
}

#[derive(Debug, Clone)]
pub struct ScannedFile {
    pub path: String,
    pub content: ScannedContent,
}

#[derive(Debug, Clone)]
pub struct ScanReport {
    pub files: Vec<ScannedFile>,
    pub issues: Vec<ScanIssue>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct Vault {
    root: PathBuf,
    max_markdown_bytes: u64,
    max_scan_files: usize,
    max_scan_entries: usize,
    ignore_dirs: Vec<String>,
}

impl Vault {
    pub fn new(
        root: PathBuf,
        max_markdown_bytes: u64,
        max_scan_files: usize,
        max_scan_entries: usize,
        ignore_dirs: Vec<String>,
    ) -> Self {
        Self {
            root,
            max_markdown_bytes,
            max_scan_files,
            max_scan_entries,
            ignore_dirs,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn max_markdown_bytes(&self) -> u64 {
        self.max_markdown_bytes
    }

    pub fn canonical_root(&self) -> MindSpaceResult<PathBuf> {
        dunce::canonicalize(&self.root).map_err(|source| MindSpaceError::Io {
            path: self.root.clone(),
            source,
        })
    }

    pub fn exists(&self) -> bool {
        self.root.is_dir()
    }

    /// Create the default Vault structure on an explicit init command only.
    ///
    /// New Vaults use the English system layout. An existing legacy Chinese
    /// Vault keeps its layout and home file untouched; a mixed layout is
    /// refused instead of creating yet another parallel directory set.
    pub fn init_layout(&self) -> MindSpaceResult<()> {
        if self.root.exists() && !self.root.is_dir() {
            return Err(MindSpaceError::Config(format!(
                "vault_path exists and is not a directory: {}",
                self.root.display()
            )));
        }
        let detection = self.detect_layout();
        if detection.layout == VaultLayout::Mixed {
            return Err(MindSpaceError::Config(format!(
                "vault {} contains both legacy Chinese and English system directories; resolve the                  layout conflict or run an explicit layout migration before initializing",
                self.root.display()
            )));
        }
        let layout = detection.layout.canonical();
        std::fs::create_dir_all(&self.root).map_err(|source| MindSpaceError::Io {
            path: self.root.clone(),
            source,
        })?;
        for dir in layout.dirs() {
            let path = self.root.join(dir);
            if !path.exists() {
                std::fs::create_dir_all(&path)
                    .map_err(|source| MindSpaceError::Io { path, source })?;
            }
        }
        let home = self.root.join(layout.home_file());
        if !home.exists() {
            let content = match layout {
                VaultLayout::English => "# Home\n\nMindSpace knowledge space home.\n",
                VaultLayout::LegacyZh | VaultLayout::Mixed => {
                    "# 首页\n\nMindSpace 知识空间首页。\n"
                }
            };
            crate::memory_engine::path_safety::persist_atomically(&home, content.as_bytes(), true)
                .map_err(|source| MindSpaceError::Io { path: home, source })?;
        }
        Ok(())
    }

    /// Detect this Vault's directory layout without changing anything.
    pub fn detect_layout(&self) -> VaultLayoutDetection {
        detect_layout(&self.root)
    }

    /// Canonical layout used for writes; a mixed Vault resolves to legacy
    /// until an explicit migration resolves the conflict.
    pub fn layout(&self) -> VaultLayout {
        self.detect_layout().layout.canonical()
    }

    pub fn write_space_helper(
        &self,
        space_id: &str,
        name: &str,
        kind: &str,
    ) -> MindSpaceResult<()> {
        let helper_dir = self.root.join(SPACE_HELPER_DIR);
        std::fs::create_dir_all(&helper_dir).map_err(|source| MindSpaceError::Io {
            path: helper_dir.clone(),
            source,
        })?;
        let path = self.root.join(SPACE_HELPER_FILE);
        let json = serde_json::json!({
            "space_id": space_id,
            "name": name,
            "kind": kind,
            "mkp_version": 1,
        });
        let bytes = serde_json::to_vec_pretty(&json)?;
        crate::memory_engine::path_safety::persist_atomically(&path, &bytes, false)
            .map_err(|source| MindSpaceError::Io { path, source })
    }

    pub fn absolute_for_relative(&self, rel: &str) -> MindSpaceResult<PathBuf> {
        let normalized = validate_relative_path(rel).map_err(MindSpaceError::from)?;
        let root = if self.root.exists() {
            self.canonical_root()?
        } else {
            resolve_nearest_existing(&self.root).map_err(MindSpaceError::from)?
        };
        let absolute = root.join(&normalized);
        if !absolute.starts_with(&root) {
            return Err(MindSpaceError::Path(PathSafetyError::EscapesScope(
                absolute,
            )));
        }
        reject_symlink_components(&root, &absolute).map_err(MindSpaceError::from)?;
        Ok(absolute)
    }

    pub fn absolute_for_node_path(&self, rel: &str) -> MindSpaceResult<PathBuf> {
        let normalized = validate_markdown_path(rel)?;
        self.absolute_for_relative(&normalized)
    }

    /// Create missing parent directories inside the Vault one component at a
    /// time, refusing any symbolic link along the way.
    pub fn ensure_parent_dirs(&self, absolute: &Path) -> MindSpaceResult<()> {
        let root = self.canonical_root()?;
        reject_symlink_components(
            &root,
            &root.join(absolute.strip_prefix(&root).map_err(|_| {
                MindSpaceError::Path(PathSafetyError::EscapesScope(absolute.to_path_buf()))
            })?),
        )
        .map_err(MindSpaceError::from)?;
        let Some(parent) = absolute.parent() else {
            return Ok(());
        };
        let relative = parent.strip_prefix(&root).map_err(|_| {
            MindSpaceError::Path(PathSafetyError::EscapesScope(parent.to_path_buf()))
        })?;
        let mut current = root;
        for component in relative.components() {
            current.push(component);
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        return Err(MindSpaceError::Path(PathSafetyError::Symlink(current)));
                    }
                    if !metadata.is_dir() {
                        return Err(MindSpaceError::Config(format!(
                            "path component is not a directory: {}",
                            current.display()
                        )));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&current).map_err(|source| MindSpaceError::Io {
                        path: current.clone(),
                        source,
                    })?;
                }
                Err(source) => {
                    return Err(MindSpaceError::Io {
                        path: current,
                        source,
                    });
                }
            }
        }
        Ok(())
    }

    pub fn read_node_file(&self, rel: &str) -> MindSpaceResult<(Vec<u8>, String)> {
        let absolute = self.absolute_for_node_path(rel)?;
        let bytes = read_regular_nofollow(&absolute, self.max_markdown_bytes)
            .map_err(MindSpaceError::from)?;
        let hash = hash_bytes(&bytes);
        Ok((bytes, hash))
    }

    pub fn file_hash(&self, rel: &str) -> MindSpaceResult<Option<String>> {
        let absolute = self.absolute_for_node_path(rel)?;
        match std::fs::symlink_metadata(&absolute) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(MindSpaceError::Io {
                path: absolute,
                source,
            }),
            Ok(_) => {
                let bytes = read_regular_nofollow(&absolute, self.max_markdown_bytes)
                    .map_err(MindSpaceError::from)?;
                Ok(Some(hash_bytes(&bytes)))
            }
        }
    }

    pub fn remove_node_file(
        &self,
        rel: &str,
        expected_hash: &str,
    ) -> MindSpaceResult<RemoveOutcome> {
        let absolute = self.absolute_for_node_path(rel)?;
        match std::fs::symlink_metadata(&absolute) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(RemoveOutcome::AlreadyMissing);
            }
            Err(source) => {
                return Err(MindSpaceError::Io {
                    path: absolute,
                    source,
                });
            }
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Ok(RemoveOutcome::Quarantined {
                        observed_hash: None,
                        detail: "refusing to unlink symbolic link".to_owned(),
                    });
                }
                if !metadata.is_file() {
                    return Ok(RemoveOutcome::Quarantined {
                        observed_hash: None,
                        detail: "refusing to unlink non-regular file".to_owned(),
                    });
                }
            }
        }
        let bytes = match read_regular_nofollow(&absolute, self.max_markdown_bytes) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Ok(RemoveOutcome::Quarantined {
                    observed_hash: None,
                    detail: format!("failed to read target before forget: {error}"),
                });
            }
        };
        let observed_hash = hash_bytes(&bytes);
        if observed_hash != expected_hash {
            return Ok(RemoveOutcome::Quarantined {
                observed_hash: Some(observed_hash),
                detail: "file bytes changed since forget was requested".to_owned(),
            });
        }
        std::fs::remove_file(&absolute).map_err(|source| MindSpaceError::Io {
            path: absolute.clone(),
            source,
        })?;
        let _ = crate::memory_engine::path_safety::sync_parent_dir(&absolute);
        Ok(RemoveOutcome::Removed)
    }

    /// Bounded listing of real Vault directories for navigation. Hidden and
    /// ignored directories (including `.mindspace` trash and `.obsidian`) are
    /// never returned. Directory names are browsing paths, not node identity.
    pub fn list_directories(&self) -> MindSpaceResult<Vec<String>> {
        let root = self.canonical_root()?;
        let mut directories = Vec::new();
        let mut stack: Vec<(PathBuf, String)> = vec![(root.clone(), String::new())];
        let mut visited = 0usize;
        while let Some((directory, relative)) = stack.pop() {
            if visited > 2000 || directories.len() >= 400 {
                break;
            }
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                visited += 1;
                if visited > 2000 || directories.len() >= 400 {
                    break;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || self.ignore_dirs.iter().any(|ignored| ignored == &name)
                {
                    continue;
                }
                let metadata = match std::fs::symlink_metadata(entry.path()) {
                    Ok(metadata) => metadata,
                    Err(_) => continue,
                };
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    continue;
                }
                let next_relative = if relative.is_empty() {
                    name
                } else {
                    format!("{relative}/{name}")
                };
                if next_relative.len() > 512 || next_relative.split('/').count() > 8 {
                    continue;
                }
                directories.push(next_relative.clone());
                stack.push((entry.path(), next_relative));
            }
        }
        directories.sort();
        Ok(directories)
    }

    /// Bounded, deterministic scan of every Markdown file in the Vault.
    pub fn scan_markdown(&self) -> MindSpaceResult<ScanReport> {
        let root = self.canonical_root()?;
        let mut report = ScanReport {
            files: Vec::new(),
            issues: Vec::new(),
            truncated: false,
        };
        let mut stack = vec![root.clone()];
        let mut entries_seen = 0usize;
        let mut file_count = 0usize;

        while let Some(directory) = stack.pop() {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(source) => {
                    report.issues.push(ScanIssue {
                        path: relative_string(&root, &directory),
                        kind: ScanIssueKind::ReadError,
                        detail: source.to_string(),
                    });
                    continue;
                }
            };
            let mut names: Vec<(String, PathBuf)> = Vec::new();
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(source) => {
                        report.issues.push(ScanIssue {
                            path: relative_string(&root, &directory),
                            kind: ScanIssueKind::ReadError,
                            detail: source.to_string(),
                        });
                        continue;
                    }
                };
                entries_seen += 1;
                if entries_seen > self.max_scan_entries {
                    report.truncated = true;
                    report.issues.push(ScanIssue {
                        path: relative_string(&root, &directory),
                        kind: ScanIssueKind::ScanLimit,
                        detail: format!("directory entry limit {} reached", self.max_scan_entries),
                    });
                    break;
                }
                names.push((
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                ));
            }
            if report.truncated {
                break;
            }
            names.sort_by(|left, right| left.0.cmp(&right.0));

            for (name, path) in names {
                if name.starts_with('.') {
                    continue;
                }
                let rel = relative_string(&root, &path);
                let metadata = match std::fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(source) => {
                        report.issues.push(ScanIssue {
                            path: rel,
                            kind: ScanIssueKind::ReadError,
                            detail: source.to_string(),
                        });
                        continue;
                    }
                };
                if metadata.file_type().is_symlink() {
                    report.issues.push(ScanIssue {
                        path: rel,
                        kind: ScanIssueKind::SymlinkIgnored,
                        detail: "symbolic link is not followed".to_owned(),
                    });
                    continue;
                }
                if metadata.is_dir() {
                    if self.ignore_dirs.iter().any(|ignored| ignored == &name)
                        || is_ignored_relative_path(
                            &format!("{rel}/placeholder"),
                            &self.ignore_dirs,
                        )
                    {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if !metadata.is_file() {
                    report.issues.push(ScanIssue {
                        path: rel,
                        kind: ScanIssueKind::NonRegular,
                        detail: "not a regular file".to_owned(),
                    });
                    continue;
                }
                if !name.to_ascii_lowercase().ends_with(".md") {
                    continue;
                }
                if is_ignored_relative_path(&rel, &self.ignore_dirs) {
                    continue;
                }
                if file_count >= self.max_scan_files {
                    report.truncated = true;
                    report.issues.push(ScanIssue {
                        path: rel,
                        kind: ScanIssueKind::ScanLimit,
                        detail: format!("file limit {} reached", self.max_scan_files),
                    });
                    break;
                }
                file_count += 1;
                match read_regular_nofollow(&path, self.max_markdown_bytes) {
                    Ok(bytes) => {
                        let hash = hash_bytes(&bytes);
                        report.files.push(ScannedFile {
                            path: rel,
                            content: ScannedContent::Read { bytes, hash },
                        });
                    }
                    Err(PathSafetyError::TooLarge { limit_bytes, .. }) => {
                        let detail = format!(
                            "markdown file exceeds {} bytes (limit {limit_bytes})",
                            metadata.len()
                        );
                        report.issues.push(ScanIssue {
                            path: rel.clone(),
                            kind: ScanIssueKind::TooLarge,
                            detail: detail.clone(),
                        });
                        report.files.push(ScannedFile {
                            path: rel,
                            content: ScannedContent::Error {
                                kind: ScanIssueKind::TooLarge,
                                detail,
                            },
                        });
                    }
                    Err(error) => {
                        let detail = error.to_string();
                        report.issues.push(ScanIssue {
                            path: rel.clone(),
                            kind: ScanIssueKind::ReadError,
                            detail: detail.clone(),
                        });
                        report.files.push(ScannedFile {
                            path: rel,
                            content: ScannedContent::Error {
                                kind: ScanIssueKind::ReadError,
                                detail,
                            },
                        });
                    }
                }
            }
            if report.truncated {
                break;
            }
        }
        report
            .files
            .sort_by(|left, right| left.path.cmp(&right.path));
        Ok(report)
    }

    pub fn max_scan_files(&self) -> usize {
        self.max_scan_files
    }

    /// Enumerate every Markdown path without reading file contents, in
    /// deterministic path order. `complete` is false when any directory could
    /// not be listed or the directory-entry bound stopped the walk, so callers
    /// must not infer external deletion from an incomplete listing.
    pub fn list_markdown_paths(&self) -> MindSpaceResult<ScanListing> {
        let root = self.canonical_root()?;
        let mut paths = Vec::new();
        let mut issues = Vec::new();
        let mut complete = true;
        let mut stack = vec![root.clone()];
        let mut entries_seen = 0usize;
        let mut limit_reached = false;

        while let Some(directory) = stack.pop() {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(source) => {
                    complete = false;
                    issues.push(ScanIssue {
                        path: relative_string(&root, &directory),
                        kind: ScanIssueKind::ReadError,
                        detail: source.to_string(),
                    });
                    continue;
                }
            };
            let mut names: Vec<(String, PathBuf)> = Vec::new();
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(source) => {
                        complete = false;
                        issues.push(ScanIssue {
                            path: relative_string(&root, &directory),
                            kind: ScanIssueKind::ReadError,
                            detail: source.to_string(),
                        });
                        continue;
                    }
                };
                entries_seen += 1;
                if entries_seen > self.max_scan_entries {
                    complete = false;
                    limit_reached = true;
                    issues.push(ScanIssue {
                        path: relative_string(&root, &directory),
                        kind: ScanIssueKind::ScanLimit,
                        detail: format!(
                            "directory entry limit {} reached while listing",
                            self.max_scan_entries
                        ),
                    });
                    break;
                }
                names.push((
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                ));
            }
            if limit_reached {
                break;
            }
            names.sort_by(|left, right| left.0.cmp(&right.0));
            for (name, path) in names {
                if name.starts_with('.') {
                    continue;
                }
                let rel = relative_string(&root, &path);
                let metadata = match std::fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(source) => {
                        complete = false;
                        issues.push(ScanIssue {
                            path: rel,
                            kind: ScanIssueKind::ReadError,
                            detail: source.to_string(),
                        });
                        continue;
                    }
                };
                if metadata.file_type().is_symlink() {
                    issues.push(ScanIssue {
                        path: rel,
                        kind: ScanIssueKind::SymlinkIgnored,
                        detail: "symbolic link is not followed".to_owned(),
                    });
                    continue;
                }
                if metadata.is_dir() {
                    if self.ignore_dirs.iter().any(|ignored| ignored == &name)
                        || is_ignored_relative_path(
                            &format!("{rel}/placeholder"),
                            &self.ignore_dirs,
                        )
                    {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if !metadata.is_file() {
                    issues.push(ScanIssue {
                        path: rel,
                        kind: ScanIssueKind::NonRegular,
                        detail: "not a regular file".to_owned(),
                    });
                    continue;
                }
                if !name.to_ascii_lowercase().ends_with(".md") {
                    continue;
                }
                if is_ignored_relative_path(&rel, &self.ignore_dirs) {
                    continue;
                }
                paths.push(rel);
            }
        }
        paths.sort();
        paths.dedup();
        Ok(ScanListing {
            paths,
            issues,
            complete,
        })
    }

    /// Read one bounded page of Markdown files in deterministic path order,
    /// resuming after `cursor`. The file count is a per-page budget, never a
    /// total document cap: repeated calls with the returned cursor cover the
    /// complete Vault. `listing_complete` still guards deletion inference.
    pub fn scan_markdown_page(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> MindSpaceResult<ScanPage> {
        let limit = limit.max(1);
        let root = self.canonical_root()?;
        let listing = self.list_markdown_paths()?;
        let start = after.map_or(0, |cursor| {
            listing
                .paths
                .partition_point(|path| path.as_str() <= cursor)
        });
        let total_remaining = listing.paths.len().saturating_sub(start);
        let selected = &listing.paths[start..start + total_remaining.min(limit)];
        let mut files = Vec::with_capacity(selected.len());
        let mut issues = listing.issues.clone();
        for rel in selected {
            let path = root.join(rel);
            match read_regular_nofollow(&path, self.max_markdown_bytes) {
                Ok(bytes) => {
                    let hash = hash_bytes(&bytes);
                    files.push(ScannedFile {
                        path: rel.clone(),
                        content: ScannedContent::Read { bytes, hash },
                    });
                }
                Err(PathSafetyError::TooLarge { limit_bytes, .. }) => {
                    let length = std::fs::symlink_metadata(&path)
                        .map(|metadata| metadata.len())
                        .unwrap_or(0);
                    let detail =
                        format!("markdown file exceeds {length} bytes (limit {limit_bytes})");
                    issues.push(ScanIssue {
                        path: rel.clone(),
                        kind: ScanIssueKind::TooLarge,
                        detail: detail.clone(),
                    });
                    files.push(ScannedFile {
                        path: rel.clone(),
                        content: ScannedContent::Error {
                            kind: ScanIssueKind::TooLarge,
                            detail,
                        },
                    });
                }
                Err(error) => {
                    let detail = error.to_string();
                    issues.push(ScanIssue {
                        path: rel.clone(),
                        kind: ScanIssueKind::ReadError,
                        detail: detail.clone(),
                    });
                    files.push(ScannedFile {
                        path: rel.clone(),
                        content: ScannedContent::Error {
                            kind: ScanIssueKind::ReadError,
                            detail,
                        },
                    });
                }
            }
        }
        let remaining = total_remaining.saturating_sub(selected.len());
        let next_cursor = if remaining > 0 {
            selected.last().cloned()
        } else {
            None
        };
        Ok(ScanPage {
            files,
            issues,
            listing_paths: listing.paths,
            listing_complete: listing.complete,
            remaining,
            next_cursor,
            truncated: !listing.complete || remaining > 0,
        })
    }
}

/// Complete deterministic path listing used for scan progress and safe
/// external-deletion inference.
#[derive(Debug, Clone)]
pub struct ScanListing {
    pub paths: Vec<String>,
    pub issues: Vec<ScanIssue>,
    pub complete: bool,
}

/// One bounded page of a resumable Markdown scan.
#[derive(Debug, Clone)]
pub struct ScanPage {
    pub files: Vec<ScannedFile>,
    pub issues: Vec<ScanIssue>,
    pub listing_paths: Vec<String>,
    pub listing_complete: bool,
    pub remaining: usize,
    pub next_cursor: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveOutcome {
    Removed,
    AlreadyMissing,
    Quarantined {
        observed_hash: Option<String>,
        detail: String,
    },
}

fn relative_string(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut text = relative.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_creates_layout_and_preserves_existing_home() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().join("vault"), 256 * 1024, 100, 1000, vec![]);
        vault.init_layout().unwrap();
        for name in DEFAULT_VAULT_DIRS {
            assert!(vault.root().join(name).is_dir());
        }
        assert!(vault.root().join(HOME_FILE_NAME).is_file());

        std::fs::write(vault.root().join(HOME_FILE_NAME), "user bytes").unwrap();
        std::fs::create_dir_all(vault.root().join("custom")).unwrap();
        vault.init_layout().unwrap();
        assert_eq!(
            std::fs::read_to_string(vault.root().join(HOME_FILE_NAME)).unwrap(),
            "user bytes"
        );
        assert!(vault.root().join("custom").is_dir());
    }

    #[test]
    fn scan_ignores_dotdirs_and_symlinks_and_reports_limits() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().to_path_buf(), 1024 * 1024, 100, 1000, vec![]);
        vault.init_layout().unwrap();
        std::fs::write(vault.root().join("a.md"), "# A\n").unwrap();
        std::fs::create_dir_all(vault.root().join(".obsidian")).unwrap();
        std::fs::write(vault.root().join(".obsidian/x.md"), "hidden").unwrap();
        std::fs::write(vault.root().join("note.txt"), "ignored").unwrap();
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("escape.md"), "escape").unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("escape.md"),
                vault.root().join("link.md"),
            )
            .unwrap();
        }
        let report = vault.scan_markdown().unwrap();
        let paths: Vec<&str> = report.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec![HOME_FILE_NAME, "a.md"]);
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.kind == ScanIssueKind::SymlinkIgnored)
        );
        assert!(!report.truncated);
    }

    #[test]
    fn legacy_layout_is_preserved_by_init_and_mixed_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("legacy-vault");
        std::fs::create_dir_all(root.join("03-知识")).unwrap();
        std::fs::write(root.join("首页.md"), "user home").unwrap();
        let vault = Vault::new(root.clone(), 4096, 10, 100, vec![]);
        vault.init_layout().unwrap();
        assert!(root.join("03-知识").is_dir());
        assert!(root.join("首页.md").is_file());
        assert!(!root.join("03-Knowledge").exists());
        assert!(!root.join("Home.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("首页.md")).unwrap(),
            "user home"
        );
        assert!(root.join("00-收件箱").is_dir());
        assert!(!root.join(".obsidian").exists());

        std::fs::create_dir_all(root.join("00-Inbox")).unwrap();
        assert!(vault.init_layout().is_err());
    }

    #[test]
    fn new_vault_uses_english_directories_and_no_obsidian_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        let vault = Vault::new(root.clone(), 4096, 10, 100, vec![]);
        vault.init_layout().unwrap();
        for name in DEFAULT_VAULT_DIRS {
            assert!(root.join(name).is_dir(), "missing {name}");
        }
        assert!(root.join(HOME_FILE_NAME).is_file());
        assert!(!root.join(".obsidian").exists());
        assert_eq!(vault.layout(), VaultLayout::English);
    }

    #[test]
    fn rejects_escaping_and_symlinked_node_paths() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().to_path_buf(), 4096, 10, 100, vec![]);
        vault.init_layout().unwrap();
        assert!(vault.absolute_for_node_path("../escape.md").is_err());
        assert!(vault.absolute_for_node_path("notes.txt").is_err());
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), vault.root().join("linked")).unwrap();
            assert!(vault.absolute_for_node_path("linked/a.md").is_err());
        }
    }
}
