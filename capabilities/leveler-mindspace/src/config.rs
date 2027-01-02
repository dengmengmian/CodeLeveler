//! MindSpace configuration value types.
//!
//! These are resolved leaf values; TOML parsing belongs to the product config
//! layer. The defaults keep MindSpace disabled and never touch a user's Vault
//! until an explicit initialization command runs.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::local_embedding::{DEFAULT_EMBEDDING_MODEL_ID, RetrievalMode};

pub const DEFAULT_MAX_MARKDOWN_BYTES: u64 = 256 * 1024;
pub const DEFAULT_MAX_OBSERVATION_BYTES: u64 = 16 * 1024;
pub const DEFAULT_MAX_SCAN_FILES: usize = 10_000;
pub const DEFAULT_MAX_SCAN_ENTRIES: usize = 100_000;
pub const DEFAULT_COMMIT_LEASE_SECS: i64 = 30;
pub const DEFAULT_MAX_GRAPH_DEPTH: u32 = 4;
pub const DEFAULT_MAX_GRAPH_NODES: usize = 500;

pub const DEFAULT_IGNORED_DIRS: &[&str] = &[".obsidian", ".git", ".trash", ".mindspace"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MindSpaceConfig {
    /// MindSpace is off by default; ordinary startup never creates or scans a
    /// Vault while this is false.
    pub enabled: bool,
    pub vault_path: PathBuf,
    pub state_path: PathBuf,
    pub max_markdown_bytes: u64,
    pub max_observation_bytes: u64,
    /// Per-reconcile scan page budget, not a total document cap: large Vaults
    /// resume from a persisted cursor across reconciles until every file is
    /// indexed (reported via `ReconcileReport::scan_complete`).
    pub max_scan_files: usize,
    pub max_scan_entries: usize,
    pub ignore_dirs: Vec<String>,
    pub commit_lease_secs: i64,
    pub max_graph_depth: u32,
    pub max_graph_nodes: usize,
    /// Retrieval mode: `Lexical` (FTS5 only, zero model load), `Auto` (hybrid when
    /// a verified local embedding model is present, otherwise lexical), `Hybrid`
    /// (require local embedding model + RRF fusion, falling back gracefully if absent).
    pub retrieval_mode: RetrievalMode,
    /// Canonical local embedding model identifier (e.g. `paraphrase-multilingual-MiniLM-L12-v2`).
    pub embedding_model_id: String,
    /// Optional explicit directory containing `config.json`, `tokenizer.json`,
    /// and `model.safetensors`. When `None`, looks under `<state_path>/models/<embedding_model_id>`.
    pub embedding_model_dir: Option<PathBuf>,
}

impl Default for MindSpaceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            vault_path: default_vault_path(),
            state_path: default_state_path(),
            max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            max_observation_bytes: DEFAULT_MAX_OBSERVATION_BYTES,
            max_scan_files: DEFAULT_MAX_SCAN_FILES,
            max_scan_entries: DEFAULT_MAX_SCAN_ENTRIES,
            ignore_dirs: DEFAULT_IGNORED_DIRS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            commit_lease_secs: DEFAULT_COMMIT_LEASE_SECS,
            max_graph_depth: DEFAULT_MAX_GRAPH_DEPTH,
            max_graph_nodes: DEFAULT_MAX_GRAPH_NODES,
            retrieval_mode: RetrievalMode::Auto,
            embedding_model_id: DEFAULT_EMBEDDING_MODEL_ID.to_owned(),
            embedding_model_dir: None,
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_vault_path() -> PathBuf {
    home_dir().join("Documents").join("leveler-mindspace")
}

pub fn default_state_path() -> PathBuf {
    home_dir().join(".leveler").join("mindspace")
}

impl MindSpaceConfig {
    /// Build an explicit configuration for commands that name their paths.
    pub fn for_paths(vault_path: PathBuf, state_path: PathBuf) -> Self {
        Self {
            vault_path,
            state_path,
            ..Self::default()
        }
    }

    pub fn state_db_path(&self) -> PathBuf {
        self.state_path.join("state.sqlite")
    }

    pub fn index_db_path(&self) -> PathBuf {
        self.state_path.join("index.sqlite")
    }

    pub fn semantic_db_path(&self) -> PathBuf {
        self.state_path.join("semantic.sqlite")
    }

    /// Resolve the local embedding model directory if retrieval mode permits hybrid
    /// retrieval. Returns `None` immediately when `retrieval_mode == RetrievalMode::Lexical`
    /// so lexical-only sessions never probe or load model weights.
    pub fn effective_embedding_model_dir(&self) -> Option<PathBuf> {
        if self.retrieval_mode == RetrievalMode::Lexical {
            return None;
        }
        if let Some(dir) = &self.embedding_model_dir {
            return Some(dir.clone());
        }
        if let Some(env_dir) = std::env::var_os("LEVELER_MINDSPACE_EMBEDDING_MODEL_DIR") {
            let p = PathBuf::from(env_dir);
            if p.is_dir() {
                return Some(p);
            }
        }
        let default_dir = self
            .state_path
            .join("models")
            .join(&self.embedding_model_id);
        if default_dir.is_dir() {
            Some(default_dir)
        } else {
            None
        }
    }

    pub fn revisions_dir(&self) -> PathBuf {
        self.state_path.join("revisions")
    }

    pub fn conflicts_dir(&self) -> PathBuf {
        self.state_path.join("conflicts")
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.state_path.join("backups")
    }

    /// Validate the path relationship before any directory is created.
    pub fn validate(&self) -> MindSpaceResult<()> {
        if !self.vault_path.is_absolute() {
            return Err(MindSpaceError::Config(format!(
                "vault_path must be absolute: {}",
                self.vault_path.display()
            )));
        }
        if !self.state_path.is_absolute() {
            return Err(MindSpaceError::Config(format!(
                "state_path must be absolute: {}",
                self.state_path.display()
            )));
        }
        if self.max_markdown_bytes == 0 || self.max_scan_files == 0 || self.max_scan_entries == 0 {
            return Err(MindSpaceError::Config(
                "limits must be greater than zero".to_owned(),
            ));
        }

        let vault_norm = lexical_normalize(&self.vault_path);
        let state_norm = lexical_normalize(&self.state_path);
        let vault_canon = resolve_loose(&vault_norm);
        let state_canon = resolve_loose(&state_norm);
        if state_canon.starts_with(&vault_canon)
            || state_norm.starts_with(&vault_norm)
            || vault_canon.starts_with(&state_canon)
        {
            return Err(MindSpaceError::Config(format!(
                "state_path {} must be physically separate from vault_path {}",
                self.state_path.display(),
                self.vault_path.display()
            )));
        }
        if contains_sync_directory(&state_norm) {
            return Err(MindSpaceError::Config(format!(
                "state_path {} is inside a known file-sync directory; local SQLite coordination is unsafe there",
                self.state_path.display()
            )));
        }
        Ok(())
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn resolve_loose(path: &Path) -> PathBuf {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return canonical;
    }
    let mut ancestor = path;
    while let Some(parent) = ancestor.parent() {
        if let Ok(canonical) = dunce::canonicalize(parent) {
            let relative = path.strip_prefix(parent).unwrap_or(path);
            return canonical.join(relative);
        }
        ancestor = parent;
    }
    path.to_path_buf()
}

fn contains_sync_directory(path: &Path) -> bool {
    const SYNC_NAMES: &[&str] = &[
        "icloud drive",
        "dropbox",
        "onedrive",
        "google drive",
        "googledrive",
        "nutstore",
        "nextcloud",
        "owncloud",
        "sync",
    ];
    for component in path.components() {
        let Some(name) = component.as_os_str().to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if SYNC_NAMES.iter().any(|marker| lower.contains(marker)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_disabled_and_explicit() {
        let config = MindSpaceConfig::default();
        assert!(!config.enabled);
        assert!(config.vault_path.ends_with("Documents/leveler-mindspace"));
        assert!(config.state_path.ends_with(".leveler/mindspace"));
        assert!(config.ignore_dirs.iter().any(|dir| dir == ".obsidian"));
    }

    #[test]
    fn state_path_must_not_be_inside_vault_or_sync_dir() {
        let base = tempfile::tempdir().unwrap();
        let vault = base.path().join("vault");
        let state_inside = vault.join("state");
        let config = MindSpaceConfig::for_paths(vault.clone(), state_inside);
        assert!(config.validate().is_err());

        let state = base.path().join("state");
        let sync_state = base.path().join("Dropbox").join("state");
        assert!(
            MindSpaceConfig::for_paths(vault.clone(), state)
                .validate()
                .is_ok()
        );
        assert!(
            MindSpaceConfig::for_paths(vault, sync_state)
                .validate()
                .is_err()
        );
    }

    #[test]
    fn relative_paths_are_rejected() {
        let config = MindSpaceConfig::for_paths(
            PathBuf::from("relative/vault"),
            PathBuf::from("relative/state"),
        );
        assert!(config.validate().is_err());
    }
}
