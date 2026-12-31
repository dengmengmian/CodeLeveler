//! Markdown-only recovery of a Space when the state database is absent.
//!
//! The state database is rebuildable derived/operational state except for the
//! trusted governance records (tombstones, suppression fingerprints, ACLs and
//! durable task/lease state). This module reconstructs a fresh Space from the
//! existing Vault Markdown alone and re-adopts the notes whose identity is
//! persisted in their MKP frontmatter. It never invents content, never calls a
//! model and never widens scope: project/Bot paths stay scoped to their paths.
//!
//! Trusted governance state is intentionally *not* restored. Once tombstones
//! and suppression fingerprints are gone, a forgotten note that later re-enters
//! the Vault through external sync cannot be distinguished from a legitimate
//! note; the recovery report marks that limitation and lists automatically
//! learned notes for user re-confirmation.

use std::collections::BTreeSet;

use crate::config::MindSpaceConfig;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::ids::new_id;
use crate::markdown::parse_document;
use crate::memory::classify_memory_path;
use crate::model::{AccessPolicy, NodeTrust, Space, SpaceKind, SpaceStatus, now_utc_rfc3339};
use crate::reconcile::ReconcileReport;
use crate::service::MindSpaceService;
use crate::state::StateStore;
use crate::vault::{ScannedContent, Vault};

/// Outcome of a Markdown-only recovery.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MarkdownRecoveryReport {
    pub space_id: String,
    /// True when the Space id was recovered from `mkp_space` frontmatter
    /// instead of generating a new one.
    pub reused_space_id: bool,
    /// Number of Markdown files scanned from the Vault.
    pub scanned_files: usize,
    /// Number of memory notes recovered under `06-Memory/`.
    pub memory_notes: usize,
    /// Memory notes with non-user-authored trust (automatic capture/Dream);
    /// listed so a fresh environment can surface them for re-confirmation.
    pub automatic_notes: Vec<String>,
    /// Scope directories found under `06-Memory/` (e.g. `global`,
    /// `project:<key>`, `bot:<id>`). They keep their path-derived scope; no
    /// identity is granted.
    pub recovered_scopes: Vec<String>,
    pub reconcile: ReconcileReport,
    /// Trusted governance state (tombstones, suppression fingerprints, ACLs,
    /// leases) cannot be reconstructed from Markdown; callers must disclose
    /// that externally re-appearing forgotten content is not detectable here.
    pub governance_state_restored: bool,
}

/// Rebuild a Space's state and index from Vault Markdown alone.
///
/// Fails closed when a state database already exists (use `reconcile` on the
/// existing Space instead), when the Vault directory is missing, or when the
/// Vault contains notes from more than one Space id.
pub fn recover_markdown_only(
    config: &MindSpaceConfig,
    name: &str,
    kind: SpaceKind,
) -> MindSpaceResult<MarkdownRecoveryReport> {
    config.validate()?;
    if name.trim().is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "space name must not be empty".to_owned(),
        ));
    }
    if config.state_db_path().exists() {
        return Err(MindSpaceError::Conflict(format!(
            "MindSpace state already exists at {}; use reconcile on the existing Space instead",
            config.state_path.display()
        )));
    }
    if !config.vault_path.is_dir() {
        return Err(MindSpaceError::NotInitialized(format!(
            "MindSpace Vault is missing at {}; nothing to recover",
            config.vault_path.display()
        )));
    }

    // Scan the Markdown first: the Space identity lives in `mkp_space`, and a
    // Vault mixing two Space ids must fail closed before any state is created.
    let vault = Vault::new(
        config.vault_path.clone(),
        config.max_markdown_bytes,
        config.max_scan_files,
        config.max_scan_entries,
        config.ignore_dirs.clone(),
    );
    let scan = vault.scan_markdown()?;
    let mut space_ids: BTreeSet<String> = BTreeSet::new();
    for file in &scan.files {
        let ScannedContent::Read { bytes, .. } = &file.content else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            continue;
        };
        let Ok(document) = parse_document(text) else {
            continue;
        };
        let Ok(mkp) = document.parse_mkp() else {
            continue;
        };
        if let Some(space_id) = mkp.space_id {
            space_ids.insert(space_id);
        }
    }
    if space_ids.len() > 1 {
        let ids: Vec<&str> = space_ids.iter().map(String::as_str).collect();
        return Err(MindSpaceError::Conflict(format!(
            "Vault Markdown belongs to multiple Spaces ({}); recovery refuses to merge them",
            ids.join(", ")
        )));
    }
    let reused_space_id = space_ids.len() == 1;
    let space_id = match space_ids.into_iter().next() {
        Some(id) => id,
        None => new_id("sp")?,
    };

    let now = now_utc_rfc3339();
    let state = StateStore::open_or_create(&config.state_db_path())?;
    let policy_id = new_id("pol")?;
    let vault_path = vault.canonical_root()?.to_string_lossy().into_owned();
    let space = Space {
        schema_version: 1,
        space_id: space_id.clone(),
        tenant_id: "local".to_owned(),
        principal_id: "usr_local".to_owned(),
        owner_id: Some("usr_local".to_owned()),
        project_id: None,
        name: name.to_owned(),
        kind,
        vault_path,
        status: SpaceStatus::Active,
        default_policy_id: Some(policy_id.clone()),
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let policy = AccessPolicy {
        schema_version: 1,
        policy_id,
        space_id: space_id.clone(),
        tenant_id: "local".to_owned(),
        owner_principal_id: "usr_local".to_owned(),
        visibility: "private".to_owned(),
        rules: Vec::new(),
        require_auth: true,
        default_effect: "deny".to_owned(),
    };
    let tx = state.begin_immediate()?;
    state.insert_space(&space)?;
    state.insert_access_policy(&now, &policy)?;
    state.record_audit(
        Some(&space_id),
        Some("user"),
        "markdown_recovery",
        Some("space"),
        Some(&space_id),
        Some(&serde_json::json!({
            "name": name,
            "kind": kind.as_str(),
            "reused_space_id": reused_space_id,
            "scanned_files": scan.files.len(),
        })),
        &now,
    )?;
    tx.commit()?;
    vault.write_space_helper(&space_id, name, kind.as_str())?;

    let service = MindSpaceService::open_existing(config, Some(&space_id))?;
    let report = service.reconcile()?;

    let mut memory_notes = 0usize;
    let mut automatic_notes = Vec::new();
    let mut recovered_scopes = BTreeSet::new();
    for node in service.list_nodes(true)? {
        let Some(info) = classify_memory_path(&node.path) else {
            continue;
        };
        memory_notes += 1;
        if node.trust != NodeTrust::UserAuthored {
            automatic_notes.push(node.path.clone());
        }
        let scope = match &info.scope {
            crate::memory::MemoryScope::Global => "global".to_owned(),
            crate::memory::MemoryScope::Project { project_key } => {
                format!("project:{project_key}")
            }
            crate::memory::MemoryScope::Bot { bot_id } => format!("bot:{bot_id}"),
            crate::memory::MemoryScope::BotProject {
                bot_id,
                project_key,
            } => format!("bot:{bot_id}/project:{project_key}"),
        };
        recovered_scopes.insert(scope);
    }

    Ok(MarkdownRecoveryReport {
        space_id,
        reused_space_id,
        scanned_files: scan.files.len(),
        memory_notes,
        automatic_notes,
        recovered_scopes: recovered_scopes.into_iter().collect(),
        reconcile: report,
        governance_state_restored: false,
    })
}
