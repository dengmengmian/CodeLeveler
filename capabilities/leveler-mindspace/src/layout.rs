//! Vault directory layout policy and legacy layout compatibility.
//!
//! Directory names are browsing conventions, not node identity. New Vaults use
//! the stable English system layout; existing Chinese-layout Vaults keep their
//! layout untouched until the user explicitly runs a dry-run/apply migration.
//! Organizer writes always target exactly one canonical layout (never both).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::markdown::{parse_document, parse_wikilinks};
use crate::model::{ProposalState, now_utc_rfc3339};
use crate::service::MindSpaceService;

pub const DEFAULT_VAULT_DIRS: &[&str] = &[
    "00-Inbox",
    "01-Projects",
    "02-Areas",
    "03-Knowledge",
    "04-Resources",
    "05-Navigation",
    "90-Templates",
];
pub const LEGACY_VAULT_DIRS: &[&str] = &[
    "00-收件箱",
    "01-项目",
    "02-领域",
    "03-知识",
    "04-资料",
    "05-导航",
    "90-模板",
];
pub const HOME_FILE_NAME: &str = "Home.md";
pub const LEGACY_HOME_FILE_NAME: &str = "首页.md";

/// Stable system directory roles. The role is independent of language; only
/// the on-disk name depends on the Vault's detected layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultSystemDir {
    Inbox,
    Projects,
    Areas,
    Knowledge,
    Resources,
    Navigation,
    Templates,
}

impl VaultSystemDir {
    pub const ALL: [Self; 7] = [
        Self::Inbox,
        Self::Projects,
        Self::Areas,
        Self::Knowledge,
        Self::Resources,
        Self::Navigation,
        Self::Templates,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Inbox => 0,
            Self::Projects => 1,
            Self::Areas => 2,
            Self::Knowledge => 3,
            Self::Resources => 4,
            Self::Navigation => 5,
            Self::Templates => 6,
        }
    }

    pub const fn english_name(self) -> &'static str {
        DEFAULT_VAULT_DIRS[self.index()]
    }

    pub const fn legacy_name(self) -> &'static str {
        LEGACY_VAULT_DIRS[self.index()]
    }

    pub fn dir_name(self, layout: VaultLayout) -> &'static str {
        match layout {
            VaultLayout::English => self.english_name(),
            VaultLayout::LegacyZh | VaultLayout::Mixed => self.legacy_name(),
        }
    }

    pub fn from_relative_top(segment: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|role| role.english_name() == segment || role.legacy_name() == segment)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultLayout {
    English,
    LegacyZh,
    Mixed,
}

impl VaultLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::English => "english",
            Self::LegacyZh => "legacy_zh",
            Self::Mixed => "mixed",
        }
    }

    pub fn dirs(self) -> &'static [&'static str] {
        match self {
            Self::English => DEFAULT_VAULT_DIRS,
            Self::LegacyZh | Self::Mixed => LEGACY_VAULT_DIRS,
        }
    }

    pub fn home_file(self) -> &'static str {
        match self {
            Self::English => HOME_FILE_NAME,
            Self::LegacyZh | Self::Mixed => LEGACY_HOME_FILE_NAME,
        }
    }

    /// Canonical layout used by Organizer for writes. A mixed Vault keeps the
    /// legacy canonical names and reports the conflict; it never writes into
    /// both layouts.
    pub fn canonical(self) -> Self {
        match self {
            Self::English => Self::English,
            Self::LegacyZh | Self::Mixed => Self::LegacyZh,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultLayoutDetection {
    pub layout: VaultLayout,
    pub has_legacy: bool,
    pub has_english: bool,
    pub existing_dirs: Vec<String>,
    pub existing_home: Option<String>,
    pub warnings: Vec<String>,
}

/// Detect the Vault layout without creating or modifying anything.
pub fn detect_layout(root: &Path) -> VaultLayoutDetection {
    let mut has_legacy = false;
    let mut has_english = false;
    let mut existing_dirs = Vec::new();
    for role in VaultSystemDir::ALL {
        if root.join(role.legacy_name()).is_dir() {
            has_legacy = true;
            existing_dirs.push(role.legacy_name().to_owned());
        }
        if root.join(role.english_name()).is_dir() {
            has_english = true;
            existing_dirs.push(role.english_name().to_owned());
        }
    }
    if root.join(LEGACY_HOME_FILE_NAME).is_file() {
        has_legacy = true;
    }
    if root.join(HOME_FILE_NAME).is_file() {
        has_english = true;
    }
    let existing_home = if root.join(LEGACY_HOME_FILE_NAME).is_file() {
        Some(LEGACY_HOME_FILE_NAME.to_owned())
    } else if root.join(HOME_FILE_NAME).is_file() {
        Some(HOME_FILE_NAME.to_owned())
    } else {
        None
    };
    let layout = match (has_legacy, has_english) {
        (false, false) | (false, true) => VaultLayout::English,
        (true, false) => VaultLayout::LegacyZh,
        (true, true) => VaultLayout::Mixed,
    };
    let mut warnings = Vec::new();
    if layout == VaultLayout::Mixed {
        warnings.push(
            "Vault contains both legacy Chinese and English system directories; Organizer uses the \
             legacy canonical layout until an explicit migration resolves the conflict"
                .to_owned(),
        );
    }
    VaultLayoutDetection {
        layout,
        has_legacy,
        has_english,
        existing_dirs,
        existing_home,
        warnings,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutRename {
    pub from: String,
    pub to: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutConflict {
    pub path: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutMigrationPlan {
    pub space_id: String,
    pub current_layout: String,
    pub target_layout: String,
    pub renames: Vec<LayoutRename>,
    pub conflicts: Vec<LayoutConflict>,
    pub warnings: Vec<String>,
    pub pending_proposals: usize,
    pub pending_intents: usize,
    pub pending_tombstones: usize,
    pub pending_adoptions: usize,
    pub identity_conflicts: usize,
    pub can_apply: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutMigrationOutcome {
    pub plan: LayoutMigrationPlan,
    pub applied: bool,
    pub nodes_updated: usize,
    pub index_rebuilt: bool,
}

fn legacy_top_level(segment: &str) -> Option<VaultSystemDir> {
    VaultSystemDir::ALL
        .into_iter()
        .find(|role| role.legacy_name() == segment)
}

fn normalized_relative(path: &str) -> String {
    path.nfc().collect::<String>().to_lowercase()
}

fn references_legacy_top(body: &str, old_top: &str) -> bool {
    for link in parse_wikilinks(body) {
        let target = link.target.trim();
        if target == old_top
            || target.starts_with(&format!("{old_top}/"))
            || target.starts_with(&format!("{old_top}\\"))
        {
            return true;
        }
    }
    let slash_marker = format!("]({old_top}/");
    let angle_marker = format!("](<{old_top}/");
    body.contains(&slash_marker) || body.contains(&angle_marker)
}

fn map_legacy_path(path: &str) -> String {
    let mut segments = path.splitn(2, '/');
    let Some(first) = segments.next() else {
        return path.to_owned();
    };
    if first == LEGACY_HOME_FILE_NAME {
        return HOME_FILE_NAME.to_owned();
    }
    let Some(role) = legacy_top_level(first) else {
        return path.to_owned();
    };
    match segments.next() {
        Some(rest) => format!("{}/{rest}", role.english_name()),
        None => role.english_name().to_owned(),
    }
}

/// Preflight a user-authorized migration from the legacy Chinese layout to the
/// English layout. Never modifies files or state.
pub fn plan_layout_migration(service: &MindSpaceService) -> MindSpaceResult<LayoutMigrationPlan> {
    let root = service.vault().root();
    let detection = detect_layout(root);
    let space_id = service.space().space_id.clone();
    let mut renames = Vec::new();
    let mut conflicts = Vec::new();
    let mut warnings = detection.warnings.clone();

    if detection.layout == VaultLayout::Mixed {
        conflicts.push(LayoutConflict {
            path: ".".to_owned(),
            kind: "mixed_layout".to_owned(),
            detail: "both legacy Chinese and English system layout paths exist; resolve conflicts \
                     manually before migration"
                .to_owned(),
        });
    }
    if detection.layout == VaultLayout::English {
        warnings.push("Vault already uses the English layout; nothing to migrate".to_owned());
    }
    if detection.layout != VaultLayout::English {
        for role in VaultSystemDir::ALL {
            let from = root.join(role.legacy_name());
            let to = root.join(role.english_name());
            if from.exists() && to.exists() {
                conflicts.push(LayoutConflict {
                    path: role.english_name().to_owned(),
                    kind: "target_exists".to_owned(),
                    detail: format!(
                        "both {} and {} exist; refusing to overwrite",
                        role.legacy_name(),
                        role.english_name()
                    ),
                });
            } else if from.exists() {
                renames.push(LayoutRename {
                    from: role.legacy_name().to_owned(),
                    to: role.english_name().to_owned(),
                    kind: "directory".to_owned(),
                });
            }
        }
        let legacy_home = root.join(LEGACY_HOME_FILE_NAME);
        let target_home = root.join(HOME_FILE_NAME);
        if legacy_home.exists() && target_home.exists() {
            conflicts.push(LayoutConflict {
                path: HOME_FILE_NAME.to_owned(),
                kind: "target_exists".to_owned(),
                detail: "both 首页.md and Home.md exist; refusing to overwrite".to_owned(),
            });
        } else if legacy_home.exists() {
            renames.push(LayoutRename {
                from: LEGACY_HOME_FILE_NAME.to_owned(),
                to: HOME_FILE_NAME.to_owned(),
                kind: "home".to_owned(),
            });
        }
    }

    let state = service.state();
    let proposals = state.list_proposals(&space_id, None)?;
    let pending_proposals = proposals
        .iter()
        .filter(|proposal| {
            !matches!(
                proposal.state,
                ProposalState::Applied
                    | ProposalState::Rejected
                    | ProposalState::Conflicted
                    | ProposalState::Superseded
            )
        })
        .count();
    if pending_proposals > 0 {
        conflicts.push(LayoutConflict {
            path: "proposals".to_owned(),
            kind: "pending_proposals".to_owned(),
            detail: format!(
                "{pending_proposals} proposal(s) are pending/approved/deferred; resolve them before migrating"
            ),
        });
    }
    let pending_intents = state
        .list_commit_intents(&space_id, &["prepared", "exchanged", "critical"])?
        .len();
    if pending_intents > 0 {
        conflicts.push(LayoutConflict {
            path: "commit_intents".to_owned(),
            kind: "pending_intents".to_owned(),
            detail: format!("{pending_intents} commit intent(s) are unresolved"),
        });
    }
    let pending_tombstones = state.list_pending_tombstones(&space_id)?.len();
    if pending_tombstones > 0 {
        conflicts.push(LayoutConflict {
            path: "tombstones".to_owned(),
            kind: "pending_tombstones".to_owned(),
            detail: format!("{pending_tombstones} tombstone(s) are still pending"),
        });
    }
    let pending_adoptions = state.list_pending_adoptions(&space_id)?.len();
    if pending_adoptions > 0 {
        conflicts.push(LayoutConflict {
            path: "pending_adoptions".to_owned(),
            kind: "pending_adoptions".to_owned(),
            detail: format!("{pending_adoptions} pending adoption(s) must be resolved first"),
        });
    }
    let identity_conflicts = state.list_identity_conflicts(&space_id)?.len();
    if identity_conflicts > 0 {
        conflicts.push(LayoutConflict {
            path: "identity_conflicts".to_owned(),
            kind: "identity_conflicts".to_owned(),
            detail: format!("{identity_conflicts} identity conflict(s) must be resolved first"),
        });
    }

    // Scan Markdown for path-qualified links to legacy top-level directories
    // and case/Unicode-normalization path collisions. Bare Wikilinks by
    // basename remain valid because migration keeps every file basename.
    if detection.layout != VaultLayout::English {
        let scan = service.vault().scan_markdown()?;
        let legacy_tops: Vec<&str> = VaultSystemDir::ALL
            .into_iter()
            .map(VaultSystemDir::legacy_name)
            .collect();
        let mut normalized_paths: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for file in &scan.files {
            let key = normalized_relative(&file.path);
            if let Some(previous) = normalized_paths.insert(key, file.path.clone())
                && previous != file.path
            {
                conflicts.push(LayoutConflict {
                    path: file.path.clone(),
                    kind: "duplicate_path".to_owned(),
                    detail: format!(
                        "path collides after Unicode/case normalization with {previous}"
                    ),
                });
            }
            let crate::vault::ScannedContent::Read { bytes, .. } = &file.content else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(bytes) else {
                continue;
            };
            let Ok(document) = parse_document(text) else {
                continue;
            };
            if legacy_tops
                .iter()
                .any(|top| references_legacy_top(&document.body, top))
            {
                conflicts.push(LayoutConflict {
                    path: file.path.clone(),
                    kind: "path_qualified_link".to_owned(),
                    detail: "body contains a path-qualified link to a legacy top-level directory; \
                             migration cannot rewrite user link text safely"
                        .to_owned(),
                });
            }
        }
    }
    // Path mapping collision detection over state nodes, including target
    // names that already exist in the Vault.
    let mut mapped_paths: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for node in state.list_nodes(&space_id, true)? {
        let mapped = map_legacy_path(&node.path);
        if mapped != node.path {
            let key = normalized_relative(&mapped);
            if let Some(previous) = mapped_paths.insert(key, node.node_id.clone())
                && previous != node.node_id
            {
                conflicts.push(LayoutConflict {
                    path: mapped.clone(),
                    kind: "duplicate_path".to_owned(),
                    detail: format!(
                        "migration maps two nodes ({previous} and {}) to the same normalized path",
                        node.node_id
                    ),
                });
            }
            let top = mapped.split('/').next().unwrap_or_default();
            if !DEFAULT_VAULT_DIRS.contains(&top) && mapped != HOME_FILE_NAME {
                warnings.push(format!(
                    "node {} path {} is outside the system directories and will not be renamed",
                    node.node_id, node.path
                ));
            }
        }
    }

    let can_apply =
        conflicts.is_empty() && (detection.layout != VaultLayout::English || renames.is_empty());
    Ok(LayoutMigrationPlan {
        space_id,
        current_layout: detection.layout.as_str().to_owned(),
        target_layout: VaultLayout::English.as_str().to_owned(),
        renames,
        conflicts,
        warnings,
        pending_proposals,
        pending_intents,
        pending_tombstones,
        pending_adoptions,
        identity_conflicts,
        can_apply,
    })
}

fn reverse_renames(root: &Path, done: &[LayoutRename]) -> Vec<String> {
    let mut failures = Vec::new();
    for rename in done.iter().rev() {
        if let Err(error) = std::fs::rename(root.join(&rename.to), root.join(&rename.from)) {
            failures.push(format!("{} -> {}: {error}", rename.to, rename.from));
        }
    }
    failures
}

fn sync_parent(root: &Path, rel: &str) {
    let _ = crate::memory_engine::path_safety::sync_parent_dir(&root.join(rel));
}

/// Apply or dry-run the layout migration. `apply == false` returns the plan
/// without modifying files or state. On any failure before completion, file
/// renames and state path updates are rolled back.
pub fn migrate_layout(
    service: &MindSpaceService,
    apply: bool,
) -> MindSpaceResult<LayoutMigrationOutcome> {
    let plan = plan_layout_migration(service)?;
    if !apply {
        return Ok(LayoutMigrationOutcome {
            plan,
            applied: false,
            nodes_updated: 0,
            index_rebuilt: false,
        });
    }
    if !plan.can_apply {
        return Err(MindSpaceError::Conflict(format!(
            "layout migration is blocked by {} conflict(s): {}",
            plan.conflicts.len(),
            plan.conflicts
                .iter()
                .map(|conflict| format!("{} ({})", conflict.path, conflict.kind))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    if plan.renames.is_empty() {
        return Ok(LayoutMigrationOutcome {
            plan,
            applied: true,
            nodes_updated: 0,
            index_rebuilt: false,
        });
    }
    let root: PathBuf = service.vault().root().to_path_buf();
    let state = service.state();
    let space_id = service.space().space_id.clone();
    let now_unix = chrono::Utc::now().timestamp();
    let owner = format!("migrate-{}-{}", std::process::id(), now_utc_rfc3339());
    let lease = state.acquire_scope_lease(
        &crate::proposal::scope_key(&space_id),
        &owner,
        now_unix,
        Duration::from_secs(service.config().commit_lease_secs.max(1) as u64 + 60),
    )?;
    let result = apply_migration_inner(service, &plan, &root, &space_id);
    let _ = state.release_scope_lease(
        &crate::proposal::scope_key(&space_id),
        &owner,
        lease.generation,
    );
    result
}

fn apply_migration_inner(
    service: &MindSpaceService,
    plan: &LayoutMigrationPlan,
    root: &Path,
    space_id: &str,
) -> MindSpaceResult<LayoutMigrationOutcome> {
    let mut done: Vec<LayoutRename> = Vec::with_capacity(plan.renames.len());
    for rename in &plan.renames {
        if let Err(source) = std::fs::rename(root.join(&rename.from), root.join(&rename.to)) {
            let rollback_failures = reverse_renames(root, &done);
            return Err(MindSpaceError::Config(format!(
                "layout migration failed renaming {} -> {}: {source}; rolled back {} rename(s){}",
                rename.from,
                rename.to,
                done.len(),
                if rollback_failures.is_empty() {
                    String::new()
                } else {
                    format!("; rollback failures: {}", rollback_failures.join("; "))
                }
            )));
        }
        done.push(rename.clone());
        sync_parent(root, &rename.to);
    }
    let mappings: Vec<(String, String)> = plan
        .renames
        .iter()
        .map(|rename| (rename.from.clone(), rename.to.clone()))
        .collect();
    let state = service.state();
    let now = now_utc_rfc3339();
    let updated = match state.rename_top_level_paths(space_id, &mappings, &now) {
        Ok(updated) => updated,
        Err(error) => {
            let rollback_failures = reverse_renames(root, &done);
            return Err(MindSpaceError::Config(format!(
                "layout migration could not update state node paths: {error}; rolled back {} \
                 rename(s){}",
                done.len(),
                if rollback_failures.is_empty() {
                    String::new()
                } else {
                    format!("; rollback failures: {}", rollback_failures.join("; "))
                }
            )));
        }
    };
    let rebuilt = service.rebuild_index();
    if let Err(error) = rebuilt {
        // Roll back both state paths and filesystem renames so callers observe
        // the pre-migration Vault and state.
        let reverse: Vec<(String, String)> = mappings
            .iter()
            .map(|(old, new)| (new.clone(), old.clone()))
            .collect();
        let state_rollback = state.rename_top_level_paths(space_id, &reverse, &now);
        let rollback_failures = reverse_renames(root, &done);
        return Err(MindSpaceError::Config(format!(
            "layout migration index rebuild failed: {error}; state rollback: {}; file rollback \
             failures: {}",
            state_rollback
                .map(|_| "ok".to_owned())
                .unwrap_or_else(|error| format!("failed ({error})")),
            if rollback_failures.is_empty() {
                "none".to_owned()
            } else {
                rollback_failures.join("; ")
            }
        )));
    }
    let _ = state.record_audit(
        Some(space_id),
        Some("user"),
        "vault_layout_migrated",
        Some("space"),
        Some(space_id),
        Some(&serde_json::json!({
            "from": plan.current_layout,
            "to": plan.target_layout,
            "renames": plan.renames,
            "nodes_updated": updated,
            "content_hash": hash_bytes(serde_json::to_string(&plan.renames)?.as_bytes()),
        })),
        &now,
    );
    Ok(LayoutMigrationOutcome {
        plan: plan.clone(),
        applied: true,
        nodes_updated: updated,
        index_rebuilt: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MindSpaceConfig;
    use crate::model::SpaceKind;
    use crate::service::init_space;

    #[test]
    fn new_empty_root_detects_english() {
        let dir = tempfile::tempdir().unwrap();
        let detection = detect_layout(dir.path());
        assert_eq!(detection.layout, VaultLayout::English);
        assert!(!detection.has_legacy);
        assert!(!detection.has_english);
        assert!(detection.warnings.is_empty());
    }

    #[test]
    fn legacy_markers_detect_legacy_and_mixed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("03-知识")).unwrap();
        let detection = detect_layout(dir.path());
        assert_eq!(detection.layout, VaultLayout::LegacyZh);
        assert!(detection.has_legacy);

        std::fs::create_dir_all(dir.path().join("03-Knowledge")).unwrap();
        let mixed = detect_layout(dir.path());
        assert_eq!(mixed.layout, VaultLayout::Mixed);
        assert!(!mixed.warnings.is_empty());
        assert_eq!(mixed.layout.canonical(), VaultLayout::LegacyZh);
    }

    #[test]
    fn legacy_path_mapping_rewrites_only_top_level_system_dirs() {
        assert_eq!(
            map_legacy_path("03-知识/rust-async.md"),
            "03-Knowledge/rust-async.md"
        );
        assert_eq!(map_legacy_path("首页.md"), "Home.md");
        assert_eq!(
            map_legacy_path("custom/03-知识/x.md"),
            "custom/03-知识/x.md"
        );
    }

    #[test]
    fn failed_rename_rolls_back_earlier_renames_without_state_change() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        std::fs::create_dir_all(vault.join("03-知识")).unwrap();
        std::fs::create_dir_all(vault.join("04-资料")).unwrap();
        std::fs::write(vault.join("03-知识/a.md"), "# A\n").unwrap();
        std::fs::write(vault.join("04-资料/b.md"), "# B\n").unwrap();
        let config = MindSpaceConfig::for_paths(vault.clone(), dir.path().join("state"));
        let space = init_space(&config, "rollback", SpaceKind::Personal).unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        // Force the second rename to fail by populating its target.
        std::fs::create_dir_all(vault.join("04-Resources")).unwrap();
        std::fs::write(vault.join("04-Resources/occupied.md"), "keep").unwrap();
        let plan = LayoutMigrationPlan {
            space_id: space.space_id.clone(),
            current_layout: "legacy_zh".into(),
            target_layout: "english".into(),
            renames: vec![
                LayoutRename {
                    from: "03-知识".into(),
                    to: "03-Knowledge".into(),
                    kind: "directory".into(),
                },
                LayoutRename {
                    from: "04-资料".into(),
                    to: "04-Resources".into(),
                    kind: "directory".into(),
                },
            ],
            conflicts: vec![],
            warnings: vec![],
            pending_proposals: 0,
            pending_intents: 0,
            pending_tombstones: 0,
            pending_adoptions: 0,
            identity_conflicts: 0,
            can_apply: true,
        };
        let error = apply_migration_inner(&service, &plan, &vault, &space.space_id).unwrap_err();
        assert!(error.to_string().contains("rolled back"), "{error}");
        assert!(vault.join("03-知识/a.md").is_file());
        assert!(!vault.join("03-Knowledge").exists());
        assert!(vault.join("04-资料/b.md").is_file());
        assert_eq!(
            std::fs::read_to_string(vault.join("04-Resources/occupied.md")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn detects_path_qualified_links_but_allows_bare_wikilinks() {
        let dir = tempfile::tempdir().unwrap();
        assert!(references_legacy_top("[[03-知识/a]]", "03-知识"));
        assert!(references_legacy_top("[x](03-知识/a.md)", "03-知识"));
        assert!(!references_legacy_top("[[a]]", "03-知识"));
        // Sanity: parse_document is only needed by the scanner, not this helper.
        drop(dir);
    }
}
