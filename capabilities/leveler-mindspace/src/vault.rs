//! Vault layout, bounded scanning and safe path resolution.
//!
//! The Vault is the human-owned Markdown tree. Directory names are browsing
//! conventions, not identity. Dot directories (`.obsidian`, `.git`, `.trash`,
//! `.mindspace`) and configured ignore entries are never scanned.

use std::path::{Path, PathBuf};

use leveler_memory::path_safety::{
    PathSafetyError, read_regular_nofollow, reject_symlink_components, resolve_nearest_existing,
    validate_relative_path,
};

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::model::{is_ignored_relative_path, validate_markdown_path};

pub const DEFAULT_VAULT_DIRS: &[&str] = &[
    "00-收件箱",
    "01-项目",
    "02-领域",
    "03-知识",
    "04-资料",
    "05-导航",
    "90-模板",
];
pub const HOME_FILE_NAME: &str = "首页.md";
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
    pub fn init_layout(&self) -> MindSpaceResult<()> {
        if self.root.exists() && !self.root.is_dir() {
            return Err(MindSpaceError::Config(format!(
                "vault_path exists and is not a directory: {}",
                self.root.display()
            )));
        }
        std::fs::create_dir_all(&self.root).map_err(|source| MindSpaceError::Io {
            path: self.root.clone(),
            source,
        })?;
        for dir in DEFAULT_VAULT_DIRS {
            let path = self.root.join(dir);
            if !path.exists() {
                std::fs::create_dir_all(&path)
                    .map_err(|source| MindSpaceError::Io { path, source })?;
            }
        }
        let home = self.root.join(HOME_FILE_NAME);
        if !home.exists() {
            leveler_memory::path_safety::persist_atomically(
                &home,
                "# 首页\n\nMindSpace 知识空间首页。\n".as_bytes(),
                true,
            )
            .map_err(|source| MindSpaceError::Io { path: home, source })?;
        }
        Ok(())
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
        leveler_memory::path_safety::persist_atomically(&path, &bytes, false)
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
        let _ = leveler_memory::path_safety::sync_parent_dir(&absolute);
        Ok(RemoveOutcome::Removed)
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
        assert_eq!(paths, vec!["a.md", HOME_FILE_NAME]);
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.kind == ScanIssueKind::SymlinkIgnored)
        );
        assert!(!report.truncated);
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
