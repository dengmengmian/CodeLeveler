//! Explicit directory layout for shared and local memory.

use std::path::{Path, PathBuf};

use crate::memory_engine::scope::{self, MemoryScope, MemoryScopeError, ensure_scope_initialized};

/// Root-relative directory layout for one workspace's memory.
#[derive(Debug, Clone)]
pub struct MemoryStorage {
    /// `<root>/global/`
    global_dir: PathBuf,
    /// `<root>/workspaces/{slug}-{hash8}/`
    workspace_dir: PathBuf,
    /// The original workspace path (diagnostics and display).
    workspace_path: PathBuf,
    /// When true, workspace writes are skipped (temporary working directories).
    ephemeral: bool,
}

impl MemoryStorage {
    /// Isolate both shared and local notes by a domain-supplied identity.
    /// Identity bytes are never interpreted as a path or a Git checkout.
    pub fn for_namespace(root: &Path, namespace: &str) -> Self {
        let base = root
            .join("namespaces")
            .join(blake3::hash(namespace.as_bytes()).to_hex().as_str());
        Self::scoped(&base, base.join("local"), &base, false)
    }

    /// Domain-selected local directory and retention policy under a shared root.
    pub fn scoped(root: &Path, local_dir: PathBuf, source: &Path, ephemeral: bool) -> Self {
        Self {
            global_dir: root.join("global"),
            workspace_dir: local_dir,
            workspace_path: source.to_path_buf(),
            ephemeral,
        }
    }

    /// A flat root where the global and workspace scopes are the same directory.
    ///
    /// The memory stores use this when they already hold an explicit scope
    /// directory and only need the index's storage handle.
    pub fn new_flat(cwd: &Path, root: &Path) -> Self {
        Self {
            global_dir: root.to_path_buf(),
            workspace_dir: root.to_path_buf(),
            workspace_path: cwd.to_path_buf(),
            ephemeral: false,
        }
    }

    pub fn global_dir(&self) -> &Path {
        &self.global_dir
    }

    pub fn workspace_dir(&self) -> &Path {
        &self.workspace_dir
    }

    pub fn workspace_path(&self) -> &Path {
        &self.workspace_path
    }

    pub fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }

    /// Storage root that contains the scope directories.
    fn storage_root(&self) -> &Path {
        self.global_dir.parent().unwrap_or(&self.global_dir)
    }

    /// Initialize both scopes and their generated manifests.
    ///
    /// Ephemeral workspaces keep their memory in the global scope only, so
    /// temporary directories never accumulate workspace state.
    pub fn ensure_initialized(&self) -> Result<(), MemoryScopeError> {
        ensure_scope_initialized(self.storage_root(), &self.global_dir, MemoryScope::Global)?;
        if !self.ephemeral {
            ensure_scope_initialized(
                self.storage_root(),
                &self.workspace_dir,
                MemoryScope::Workspace,
            )?;
        } else {
            // No memory belongs to a temporary working directory, but the
            // scope root is still passed to MemoryAccessPolicy, which
            // canonicalizes both roots. Create only the empty directory so
            // that a global-scope read or maintenance open does not fail on
            // a root the policy is told to guard.
            std::fs::create_dir_all(&self.workspace_dir).map_err(|source| {
                MemoryScopeError::Io {
                    operation: "create ephemeral memory workspace directory",
                    path: self.workspace_dir.clone(),
                    source,
                }
            })?;
        }
        Ok(())
    }

    /// Publish a user-authored note into the global observation inbox.
    ///
    /// The note is normalized into Markdown (a short first line becomes the
    /// observation heading), initialized lazily so `/remember` works in a fresh
    /// installation, and rejected before any write when it exceeds the limit.
    pub fn save_remember_note(&self, content: &str) -> Result<Option<PathBuf>, MemoryScopeError> {
        self.save_remember_note_in(MemoryScope::Global, content)
    }

    /// Publish a user-authored explicit remember note into the named scope.
    ///
    /// Global notes are shared across workspaces; workspace notes belong to
    /// this project. A temporary working directory never receives workspace
    /// memory, so asking for the workspace scope there is refused explicitly.
    pub fn save_remember_note_in(
        &self,
        scope: MemoryScope,
        content: &str,
    ) -> Result<Option<PathBuf>, MemoryScopeError> {
        if scope == MemoryScope::Workspace && self.ephemeral {
            return Err(MemoryScopeError::Io {
                operation: "save workspace memory note",
                path: self.workspace_dir.clone(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "this temporary working directory stores no workspace memory",
                ),
            });
        }
        let normalized = normalize_memory_content(content);
        if normalized.is_empty() {
            return Ok(None);
        }
        if normalized.len() > crate::memory_engine::scope::MAX_MANUAL_OBSERVATION_BYTES {
            return Err(MemoryScopeError::ObservationTooLarge {
                actual_bytes: normalized.len(),
                limit_bytes: crate::memory_engine::scope::MAX_MANUAL_OBSERVATION_BYTES,
            });
        }
        // Initialize both scopes, matching the read path: the access policy
        // canonicalizes both roots, so a later maintenance open (forget) must
        // not fail because the other scope directory was never created.
        self.ensure_initialized()?;
        let scope_dir = match scope {
            MemoryScope::Global => &self.global_dir,
            MemoryScope::Workspace => &self.workspace_dir,
        };
        scope::persist_observation(scope_dir, &normalized).map(Some)
    }

    pub fn global_memory_file(&self) -> PathBuf {
        self.global_dir.join("MEMORY.md")
    }

    pub fn workspace_memory_file(&self) -> PathBuf {
        self.workspace_dir.join("MEMORY.md")
    }

    /// Files the Memory UI may browse, in manifest order with per-scope caps.
    pub fn list_memory_files(&self) -> std::io::Result<Vec<PathBuf>> {
        crate::memory_engine::browse::list_memory_files(&self.global_dir, &self.workspace_dir)
    }
}

/// Normalize a `/remember` note into Markdown: keep existing headings, promote
/// a short first line to an `##` heading, and wrap long first lines as a body.
pub fn normalize_memory_content(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('#') {
        return trimmed.to_string();
    }
    match trimmed.find('\n') {
        None => format!("## {trimmed}"),
        Some(position) => {
            let first_line = trimmed.get(..position).unwrap_or("").trim();
            let rest = trimmed.get(position..).unwrap_or("").trim();
            if first_line.len() <= 80 {
                format!("## {first_line}\n\n{rest}")
            } else {
                format!("## Note\n\n{trimmed}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remember_notes_are_normalized_to_markdown() {
        assert_eq!(normalize_memory_content("  "), "");
        assert_eq!(
            normalize_memory_content("Prefer concise answers"),
            "## Prefer concise answers"
        );
        assert_eq!(
            normalize_memory_content("Deployments\nRequire the staging flag"),
            "## Deployments\n\nRequire the staging flag"
        );
        assert_eq!(
            normalize_memory_content("## Existing\n\nBody"),
            "## Existing\n\nBody"
        );
        let long_first_line = "x".repeat(81);
        assert_eq!(
            normalize_memory_content(&format!("{long_first_line}\nbody")),
            format!("## Note\n\n{long_first_line}\nbody")
        );
    }
}
