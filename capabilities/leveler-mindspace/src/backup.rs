//! Consistent, manifest-verified MindSpace backups and guarded restores.
//!
//! A backup is one generation under `<state>/backups/<backup_id>/`:
//! `manifest.json` plus immutable copied payloads for the Vault tree and the
//! state tree. SQLite files are snapshotted through SQLite's online backup
//! API rather than copied byte-wise, so a WAL-mode writer cannot leave a torn
//! database in the backup. The derived index is deliberately excluded: it is
//! rebuilt from authoritative state + Vault, never a truth source.
//!
//! The space commit lease is held while the snapshot is captured, so blocks
//! from proposal commits, imports, forget and reconcile cannot cross the
//! snapshot boundary. External-reference assets are not copied; the manifest
//! records their identity and availability at capture time.
//!
//! Restore is staged beside the target, verified against the manifest hashes,
//! and swapped with displacement protection (existing target data is renamed
//! aside, never deleted). Older backups are refused by default when the
//! target's own tombstones/suppressions would be revived; an explicit override
//! is required and reported. An empty/offline target cannot know about
//! deletions performed after the backup was taken, which the preflight states.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use blake3::Hasher;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::MindSpaceService;
use crate::asset::AssetStorageKind;
use crate::config::MindSpaceConfig;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::ids::new_id;
use crate::model::{NodeStatus, ProposalState};
use crate::proposal::scope_key;
use crate::state::{STATE_SCHEMA_VERSION, StateStore};
use crate::visual::VisualAnalysisStatus;

pub const BACKUP_FORMAT: &str = "mindspace-backup";
pub const BACKUP_FORMAT_VERSION: u32 = 1;
const RESTORE_JOURNAL_SCHEMA: &str = "mindspace-restore-journal-v1";
const RESTORE_PHASE_STAGING: &str = "staging";
const RESTORE_PHASE_SWAPPING: &str = "swapping";
const RESTORE_PHASE_APPLIED: &str = "applied";
const BACKUP_ID_MAX_BYTES: usize = 96;
const MANIFEST_FILE: &str = "manifest.json";
const PAYLOAD_DIR: &str = "payload";
const COPY_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFileEntry {
    /// `vault` or `state`.
    pub area: String,
    /// Relative path inside the area (never absolute, never `..`).
    pub path: String,
    pub size_bytes: u64,
    pub content_hash: String,
    /// `copy` or `sqlite_snapshot`.
    pub capture: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupExcludedEntry {
    pub area: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalReferenceEntry {
    pub asset_id: String,
    pub content_hash: String,
    pub availability: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupStateSummary {
    pub nodes_active: usize,
    pub relations: usize,
    pub revisions: usize,
    pub sources: usize,
    pub observations: usize,
    pub proposals_total: usize,
    pub proposals_pending: usize,
    pub tombstones: usize,
    pub suppressed_fingerprints: usize,
    pub commit_intents: usize,
    pub open_knowledge_issues: usize,
    pub assets_active: usize,
    pub asset_chunks: usize,
    pub asset_imports: usize,
    pub visual_analyses: usize,
    pub visual_unknown_remote_result: usize,
    pub visual_in_flight: usize,
    pub active_scope_leases: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSnapshotInfo {
    pub captured_at_unix: i64,
    pub lease_generation: u64,
    pub capture_scope: String,
    pub vault_layout: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format: String,
    pub format_version: u32,
    pub backup_id: String,
    pub space_id: String,
    pub created_at: String,
    pub code_version: String,
    pub state_schema_version: u32,
    pub snapshot: BackupSnapshotInfo,
    pub files: Vec<BackupFileEntry>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub excluded: Vec<BackupExcludedEntry>,
    pub external_references: Vec<ExternalReferenceEntry>,
    pub state_summary: BackupStateSummary,
    pub manifest_checksum: String,
}

impl BackupManifest {
    pub fn compute_checksum(&self) -> String {
        let mut copy = self.clone();
        copy.manifest_checksum.clear();
        serde_json::to_vec(&copy)
            .map(|bytes| hash_bytes(&bytes))
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupCreateOutcome {
    pub backup_id: String,
    pub backup_path: String,
    pub manifest: BackupManifest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupSummary {
    pub backup_id: String,
    pub space_id: String,
    pub created_at: String,
    pub format_version: u32,
    pub state_schema_version: u32,
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupVerifyReport {
    pub backup_id: String,
    pub valid: bool,
    pub manifest_present: bool,
    pub checksum_ok: bool,
    pub format_supported: bool,
    pub schema_supported: bool,
    pub declared_files: usize,
    pub verified_files: usize,
    pub total_bytes: u64,
    pub state_db_ok: bool,
    pub state_space_present: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetRevivalRisk {
    pub tombstone_id: String,
    pub target_kind: String,
    pub target_id: String,
    pub target_path: Option<String>,
    pub matched_by: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOptions {
    pub replace_existing: bool,
    pub allow_forget_revival: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestorePreflight {
    pub ok: bool,
    pub backup_id: String,
    pub space_id: String,
    pub target_vault_path: String,
    pub target_state_path: String,
    pub required_bytes: u64,
    pub available_bytes: Option<u64>,
    pub target_vault_nonempty: bool,
    pub target_state_present: bool,
    pub replace_existing: bool,
    pub forget_revival_risks: Vec<ForgetRevivalRisk>,
    pub post_backup_forget_unknown: bool,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOutcome {
    pub backup_id: String,
    pub space_id: String,
    pub restored_files: usize,
    pub restored_bytes: u64,
    pub state_space_present: bool,
    pub state_db_ok: bool,
    pub displaced_vault: Option<String>,
    pub displaced_state: Option<String>,
    pub forget_revival_overridden: bool,
    pub warnings: Vec<String>,
}

/// Result of finishing a crashed restore attempt found on the next open or
/// restore. `outcome` is `rolled_back` (target returned to its pre-restore
/// state) or `finalized` (the restore had already passed validation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreRecovery {
    pub attempt: String,
    pub backup_id: String,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreJournal {
    schema: String,
    attempt: String,
    backup_id: String,
    space_id: String,
    phase: String,
    vault_path: String,
    state_path: String,
    stage_vault: String,
    stage_state: String,
    displaced_vault: String,
    displaced_state: String,
    #[serde(default)]
    lease_scope: Option<String>,
    #[serde(default)]
    lease_owner: Option<String>,
    #[serde(default)]
    lease_generation: Option<u64>,
}

fn parse_backup_id(backup_id: &str) -> MindSpaceResult<()> {
    if backup_id.is_empty()
        || backup_id.len() > BACKUP_ID_MAX_BYTES
        || backup_id.starts_with('.')
        || !backup_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(MindSpaceError::Config(format!(
            "invalid backup id: {backup_id}"
        )));
    }
    Ok(())
}

fn backup_path(backup_root: &Path, backup_id: &str) -> MindSpaceResult<PathBuf> {
    parse_backup_id(backup_id)?;
    Ok(backup_root.join(backup_id))
}

fn read_manifest(backup_root: &Path, backup_id: &str) -> MindSpaceResult<BackupManifest> {
    let path = backup_path(backup_root, backup_id)?.join(MANIFEST_FILE);
    let bytes = std::fs::read(&path).map_err(|source| MindSpaceError::Io {
        path: path.clone(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        MindSpaceError::BackupInvalid(format!("manifest {} is invalid: {error}", path.display()))
    })
}

fn relative_path_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn validate_manifest_relative(rel: &str) -> MindSpaceResult<PathBuf> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(MindSpaceError::BackupInvalid(
            "empty or NUL manifest path".to_owned(),
        ));
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(MindSpaceError::BackupInvalid(format!(
            "absolute manifest path: {rel}"
        )));
    }
    for component in path.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(MindSpaceError::BackupInvalid(format!(
                "unsafe manifest path component in {rel}"
            )));
        }
    }
    Ok(path.to_path_buf())
}

/// Private permissions for backup payloads and restored staging trees: only
/// the owner may traverse directories or read knowledge/asset bytes.
fn harden_tree_permissions(root: &Path) -> MindSpaceResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fn visit(path: &Path) -> MindSpaceResult<()> {
            let metadata =
                std::fs::symlink_metadata(path).map_err(|source| MindSpaceError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
            if metadata.file_type().is_symlink() {
                return Ok(());
            }
            if metadata.is_dir() {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(
                    |source| MindSpaceError::Io {
                        path: path.to_path_buf(),
                        source,
                    },
                )?;
                for entry in std::fs::read_dir(path).map_err(|source| MindSpaceError::Io {
                    path: path.to_path_buf(),
                    source,
                })? {
                    let entry = entry.map_err(|source| MindSpaceError::Io {
                        path: path.to_path_buf(),
                        source,
                    })?;
                    visit(&entry.path())?;
                }
            } else if metadata.is_file() {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
                    |source| MindSpaceError::Io {
                        path: path.to_path_buf(),
                        source,
                    },
                )?;
            }
            Ok(())
        }
        visit(root)?;
    }
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

#[cfg(unix)]
fn set_private_file_permissions(path: &Path) -> MindSpaceResult<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|source| {
        MindSpaceError::Io {
            path: path.to_path_buf(),
            source,
        }
    })
}

#[cfg(not(unix))]
fn set_private_file_permissions(_path: &Path) -> MindSpaceResult<()> {
    Ok(())
}

/// Stream one regular file into the destination, hashing as it copies. Never
/// follows symlinks at the source.
fn copy_file_hashed(src: &Path, dst: &Path) -> MindSpaceResult<(u64, String)> {
    let metadata = std::fs::symlink_metadata(src).map_err(|source| MindSpaceError::Io {
        path: src.to_path_buf(),
        source,
    })?;
    if !metadata.file_type().is_file() {
        return Err(MindSpaceError::BackupInvalid(format!(
            "source is not a regular file: {}",
            src.display()
        )));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut reader = std::fs::File::open(src).map_err(|source| MindSpaceError::Io {
        path: src.to_path_buf(),
        source,
    })?;
    let mut writer = std::fs::File::create(dst).map_err(|source| MindSpaceError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    let mut hasher = Hasher::new();
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    let mut size = 0u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|source| MindSpaceError::Io {
                path: src.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|source| MindSpaceError::Io {
                path: dst.to_path_buf(),
                source,
            })?;
        size = size.saturating_add(read as u64);
    }
    writer.sync_all().map_err(|source| MindSpaceError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    drop(writer);
    set_private_file_permissions(dst)?;
    Ok((size, hasher.finalize().to_hex().to_string()))
}

fn is_sqlite_file(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 16];
    match file.read_exact(&mut magic) {
        Ok(()) => &magic == b"SQLite format 3\0",
        Err(_) => false,
    }
}

/// Snapshot a live SQLite database with the SQLite Online Backup API. The
/// destination is a fresh standalone database (rollback journal mode, no WAL
/// sidecars) that has passed `PRAGMA integrity_check`.
fn snapshot_sqlite(src: &Path, dst: &Path) -> MindSpaceResult<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    if dst.exists() {
        std::fs::remove_file(dst).map_err(|source| MindSpaceError::Io {
            path: dst.to_path_buf(),
            source,
        })?;
    }
    let source = Connection::open_with_flags(
        src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| MindSpaceError::BackupInvalid(format!("open {}: {error}", src.display())))?;
    source
        .busy_timeout(Duration::from_secs(10))
        .map_err(|error| MindSpaceError::BackupInvalid(format!("busy timeout: {error}")))?;
    let mut destination = Connection::open(dst)
        .map_err(|error| MindSpaceError::BackupInvalid(format!("create snapshot: {error}")))?;
    {
        let backup = rusqlite::backup::Backup::new(&source, &mut destination)
            .map_err(|error| MindSpaceError::BackupInvalid(format!("backup init: {error}")))?;
        backup
            .run_to_completion(256, Duration::from_millis(5), None)
            .map_err(|error| MindSpaceError::BackupInvalid(format!("backup copy: {error}")))?;
    }
    destination
        .execute_batch("PRAGMA journal_mode = DELETE;")
        .map_err(|error| {
            MindSpaceError::BackupInvalid(format!("snapshot journal mode: {error}"))
        })?;
    let integrity: String = destination
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| MindSpaceError::BackupInvalid(format!("snapshot integrity: {error}")))?;
    if integrity != "ok" {
        return Err(MindSpaceError::BackupInvalid(format!(
            "SQLite snapshot failed integrity_check: {integrity}"
        )));
    }
    drop(destination);
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", dst.display()));
        if sidecar.exists() {
            let _ = std::fs::remove_file(sidecar);
        }
    }
    set_private_file_permissions(dst)?;
    Ok(())
}

struct WalkCollector {
    root: PathBuf,
    area: &'static str,
    entries: Vec<(String, PathBuf)>,
    excluded: Vec<BackupExcludedEntry>,
}

impl WalkCollector {
    fn new(root: PathBuf, area: &'static str) -> Self {
        Self {
            root,
            area,
            entries: Vec::new(),
            excluded: Vec::new(),
        }
    }

    fn walk(
        &mut self,
        dir: &Path,
        filter: &dyn Fn(&str, &Path) -> Option<String>,
    ) -> MindSpaceResult<()> {
        let read_dir = match std::fs::read_dir(dir) {
            Ok(read_dir) => read_dir,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(MindSpaceError::Io {
                    path: dir.to_path_buf(),
                    source,
                });
            }
        };
        let mut children: Vec<(String, PathBuf)> = Vec::new();
        for entry in read_dir {
            let entry = entry.map_err(|source| MindSpaceError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
            children.push((
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            ));
        }
        children.sort_by(|left, right| left.0.cmp(&right.0));
        for (_name, path) in children {
            let rel = relative_path_string(&self.root, &path);
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                // An editor temp file can disappear between read_dir and
                // metadata (its rename lands on the real note). Vault entries
                // that vanish during the snapshot are recorded as excluded;
                // state files stay fail-closed.
                Err(source)
                    if self.area == "vault" && source.kind() == std::io::ErrorKind::NotFound =>
                {
                    self.excluded.push(BackupExcludedEntry {
                        area: self.area.to_owned(),
                        path: rel,
                        reason: "vanished_during_backup".to_owned(),
                    });
                    continue;
                }
                Err(source) => {
                    return Err(MindSpaceError::Io { path, source });
                }
            };
            if metadata.file_type().is_symlink() {
                self.excluded.push(BackupExcludedEntry {
                    area: self.area.to_owned(),
                    path: rel,
                    reason: "symlink_not_followed".to_owned(),
                });
                continue;
            }
            if let Some(reason) = filter(&rel, &path) {
                self.excluded.push(BackupExcludedEntry {
                    area: self.area.to_owned(),
                    path: rel,
                    reason,
                });
                continue;
            }
            if metadata.is_dir() {
                self.walk(&path, filter)?;
            } else if metadata.is_file() {
                self.entries.push((rel, path));
            } else {
                self.excluded.push(BackupExcludedEntry {
                    area: self.area.to_owned(),
                    path: rel,
                    reason: "non_regular".to_owned(),
                });
            }
        }
        Ok(())
    }
}

fn state_exclusion(rel: &str) -> Option<String> {
    let first = rel.split('/').next().unwrap_or("");
    if first == "backups" {
        return Some("backup_store".to_owned());
    }
    if first.starts_with(".restore-") || first.starts_with(".r5-") {
        return Some("restore_staging".to_owned());
    }
    if rel == "index.sqlite"
        || rel.starts_with("index.sqlite-")
        || rel.ends_with(".sqlite-wal")
        || rel.ends_with(".sqlite-shm")
        || rel.ends_with(".sqlite-journal")
    {
        return Some(if rel.starts_with("index.sqlite") {
            "derived_index_excluded".to_owned()
        } else {
            "sqlite_sidecar_in_snapshot".to_owned()
        });
    }
    None
}

fn state_summary(service: &MindSpaceService, now_unix: i64) -> MindSpaceResult<BackupStateSummary> {
    let state = service.state();
    let space_id = &service.space().space_id;
    let nodes = state.list_nodes(space_id, true)?;
    let nodes_active = nodes
        .iter()
        .filter(|node| node.status != NodeStatus::Deleted)
        .count();
    let relations = state.list_relations(space_id)?.len();
    let revisions = state.count_revisions(space_id)?;
    let sources = state.count_sources(space_id)?;
    let observations = state.list_observations(space_id, None)?.len();
    let proposals = state.list_proposals(space_id, None)?;
    let proposals_pending = proposals
        .iter()
        .filter(|proposal| proposal.state == ProposalState::Pending)
        .count();
    let tombstones = state.list_tombstones(space_id)?.len();
    let suppressed_fingerprints = state.count_suppressed_fingerprints(space_id)?;
    let commit_intents = state.list_commit_intents(space_id, &[])?.len();
    let open_knowledge_issues = state
        .list_knowledge_issues(space_id, None, None)?
        .into_iter()
        .filter(|issue| issue.status.is_open_work())
        .count();
    let assets = state.list_assets(space_id, false)?;
    let mut asset_chunks = 0usize;
    for asset in &assets {
        asset_chunks =
            asset_chunks.saturating_add(state.list_asset_chunks(space_id, &asset.asset_id)?.len());
    }
    let asset_imports = state.list_asset_imports(space_id, &[])?.len();
    let visual = state.list_all_visual_analyses(space_id)?;
    let visual_unknown_remote_result = visual
        .iter()
        .filter(|analysis| analysis.status == VisualAnalysisStatus::UnknownRemoteResult)
        .count();
    let visual_in_flight = visual
        .iter()
        .filter(|analysis| {
            matches!(
                analysis.status,
                VisualAnalysisStatus::Pending
                    | VisualAnalysisStatus::WaitingForConsent
                    | VisualAnalysisStatus::Running
            )
        })
        .count();
    let active_scope_leases = state.list_active_scope_leases(now_unix)?.len();
    Ok(BackupStateSummary {
        nodes_active,
        relations,
        revisions,
        sources,
        observations,
        proposals_total: proposals.len(),
        proposals_pending,
        tombstones,
        suppressed_fingerprints,
        commit_intents,
        open_knowledge_issues,
        assets_active: assets.len(),
        asset_chunks,
        asset_imports,
        visual_analyses: visual.len(),
        visual_unknown_remote_result,
        visual_in_flight,
        active_scope_leases,
    })
}

fn external_references(service: &MindSpaceService) -> MindSpaceResult<Vec<ExternalReferenceEntry>> {
    let mut out = Vec::new();
    for asset in service
        .state()
        .list_assets(&service.space().space_id, false)?
    {
        if asset.storage_kind != AssetStorageKind::External {
            continue;
        }
        let path = asset
            .source_locator
            .get("path")
            .and_then(serde_json::Value::as_str);
        let availability = match path {
            Some(path) if Path::new(path).is_file() => "available_not_copied",
            Some(_) => "missing_not_copied",
            None => "unknown_not_copied",
        };
        out.push(ExternalReferenceEntry {
            asset_id: asset.asset_id,
            content_hash: asset.content_hash,
            availability: availability.to_owned(),
        });
    }
    Ok(out)
}

/// Create one manifest-verified backup of the active Space under
/// `<state>/backups/<backup_id>/`. Fails closed when the Space commit lease is
/// busy (an in-flight commit/import/forget/reconcile is crossing the snapshot
/// boundary).
pub fn create_backup(
    config: &MindSpaceConfig,
    space_id: Option<&str>,
) -> MindSpaceResult<BackupCreateOutcome> {
    config.validate()?;
    let service = MindSpaceService::open_existing(config, space_id)?;
    let space = service.space().space_id.clone();
    let now_unix = chrono::Utc::now().timestamp();
    let lease_owner = format!("{}-backup-{}", std::process::id(), new_id("op")?);
    let scope = scope_key(&space);
    let lease_seconds = config.commit_lease_secs.max(30) as u64 + 270;
    let lease = service.state().acquire_scope_lease(
        &scope,
        &lease_owner,
        now_unix,
        Duration::from_secs(lease_seconds),
    )?;
    let result = create_backup_with_lease(config, &service, &lease);
    let _ = service
        .state()
        .release_scope_lease(&scope, &lease_owner, lease.generation);
    result
}

fn create_backup_with_lease(
    config: &MindSpaceConfig,
    service: &MindSpaceService,
    lease: &crate::state::ScopeLease,
) -> MindSpaceResult<BackupCreateOutcome> {
    let started = Instant::now();
    let now_unix = chrono::Utc::now().timestamp();
    let created_at = crate::model::now_utc_rfc3339();
    let backup_id = format!(
        "bk_{}_{}",
        now_unix,
        &hash_bytes(format!("{}-{}", lease.generation, started.elapsed().as_nanos()).as_bytes())
            [..12]
    );
    let backup_root = config.backup_dir();
    let backup_dir = backup_path(&backup_root, &backup_id)?;
    std::fs::create_dir_all(&backup_root).map_err(|source| MindSpaceError::Io {
        path: backup_root.clone(),
        source,
    })?;
    // Create the generation directory, fail if it already exists.
    std::fs::create_dir(&backup_dir).map_err(|source| MindSpaceError::Io {
        path: backup_dir.clone(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&backup_dir, std::fs::Permissions::from_mode(0o700));
    }
    let payload = backup_dir.join(PAYLOAD_DIR);
    let result = (|| {
        let mut files: Vec<BackupFileEntry> = Vec::new();
        let mut excluded: Vec<BackupExcludedEntry> = Vec::new();

        let mut vault_walk = WalkCollector::new(config.vault_path.clone(), "vault");
        let ignored = config.ignore_dirs.clone();
        vault_walk.walk(&config.vault_path, &|_rel, path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with('.') && path.is_dir() {
                return Some("dot_directory_excluded".to_owned());
            }
            if ignored.iter().any(|dir| dir == &name) {
                return Some("configured_ignore_dir".to_owned());
            }
            None
        })?;
        excluded.extend(vault_walk.excluded);

        let mut state_walk = WalkCollector::new(config.state_path.clone(), "state");
        state_walk.walk(&config.state_path, &|rel, _path| state_exclusion(rel))?;
        excluded.extend(state_walk.excluded);

        let mut total_bytes = 0u64;
        for (area, entries) in [("vault", vault_walk.entries), ("state", state_walk.entries)] {
            for (rel, absolute) in entries {
                let relative = validate_manifest_relative(&rel)?;
                let destination = payload.join(area).join(&relative);
                let captured = if area == "state" && is_sqlite_file(&absolute) {
                    snapshot_sqlite(&absolute, &destination)?;
                    let (size, hash) = hash_regular_file(&destination)?;
                    Some((size, hash, "sqlite_snapshot".to_owned()))
                } else {
                    match copy_file_hashed(&absolute, &destination) {
                        Ok((size, hash)) => Some((size, hash, "copy".to_owned())),
                        // External editors may replace or remove Vault files
                        // while the snapshot runs. A file that vanished before
                        // its copy began is recorded as excluded instead of
                        // failing the whole backup; state files stay fail-closed.
                        Err(MindSpaceError::Io { source, .. })
                            if area == "vault" && source.kind() == std::io::ErrorKind::NotFound =>
                        {
                            excluded.push(BackupExcludedEntry {
                                area: area.to_owned(),
                                path: rel.clone(),
                                reason: "vanished_during_backup".to_owned(),
                            });
                            let _ = std::fs::remove_file(&destination);
                            None
                        }
                        Err(error) => return Err(error),
                    }
                };
                let Some((size_bytes, content_hash, capture)) = captured else {
                    continue;
                };
                total_bytes = total_bytes.saturating_add(size_bytes);
                files.push(BackupFileEntry {
                    area: area.to_owned(),
                    path: rel,
                    size_bytes,
                    content_hash,
                    capture,
                });
            }
        }
        files.sort_by(|left, right| left.area.cmp(&right.area).then(left.path.cmp(&right.path)));

        // External references and summary are read under the same lease.
        let external_references = external_references(service)?;
        let summary = state_summary(service, now_unix)?;
        let vault_layout = service.layout().canonical().as_str().to_owned();
        let mut manifest = BackupManifest {
            format: BACKUP_FORMAT.to_owned(),
            format_version: BACKUP_FORMAT_VERSION,
            backup_id: backup_id.clone(),
            space_id: service.space().space_id.clone(),
            created_at,
            code_version: env!("CARGO_PKG_VERSION").to_owned(),
            state_schema_version: STATE_SCHEMA_VERSION,
            snapshot: BackupSnapshotInfo {
                captured_at_unix: now_unix,
                lease_generation: lease.generation,
                capture_scope: scope_key(&service.space().space_id),
                vault_layout,
            },
            files,
            file_count: 0,
            total_bytes,
            excluded,
            external_references,
            state_summary: summary,
            manifest_checksum: String::new(),
        };
        manifest.file_count = manifest.files.len();
        manifest.manifest_checksum = manifest.compute_checksum();
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        let manifest_path = backup_dir.join(MANIFEST_FILE);
        crate::memory_engine::path_safety::persist_atomically(
            &manifest_path,
            &manifest_bytes,
            false,
        )
        .map_err(|source| MindSpaceError::Io {
            path: manifest_path,
            source,
        })?;
        harden_tree_permissions(&backup_dir)?;
        Ok(BackupCreateOutcome {
            backup_id: backup_id.clone(),
            backup_path: backup_dir.to_string_lossy().into_owned(),
            manifest,
        })
    })();
    if result.is_err() {
        // A failed backup generation is removed only if we created it; it is
        // never a verified backup.
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    result
}

fn hash_regular_file(path: &Path) -> MindSpaceResult<(u64, String)> {
    let mut file = std::fs::File::open(path).map_err(|source| MindSpaceError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Hasher::new();
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    let mut size = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| MindSpaceError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size = size.saturating_add(read as u64);
    }
    Ok((size, hasher.finalize().to_hex().to_string()))
}

pub fn list_backups(backup_root: &Path) -> MindSpaceResult<Vec<BackupSummary>> {
    let mut summaries = Vec::new();
    let read_dir = match std::fs::read_dir(backup_root) {
        Ok(read_dir) => read_dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(summaries),
        Err(source) => {
            return Err(MindSpaceError::Io {
                path: backup_root.to_path_buf(),
                source,
            });
        }
    };
    for entry in read_dir {
        let entry = entry.map_err(|source| MindSpaceError::Io {
            path: backup_root.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if parse_backup_id(name).is_err() {
            continue;
        }
        let manifest_path = path.join(MANIFEST_FILE);
        if !manifest_path.is_file() {
            continue;
        }
        let Ok(manifest) = read_manifest(backup_root, name) else {
            continue;
        };
        summaries.push(BackupSummary {
            backup_id: manifest.backup_id,
            space_id: manifest.space_id,
            created_at: manifest.created_at,
            format_version: manifest.format_version,
            state_schema_version: manifest.state_schema_version,
            file_count: manifest.file_count,
            total_bytes: manifest.total_bytes,
        });
    }
    summaries.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then(left.backup_id.cmp(&right.backup_id))
    });
    Ok(summaries)
}

pub fn verify_backup(backup_root: &Path, backup_id: &str) -> MindSpaceResult<BackupVerifyReport> {
    let dir = backup_path(backup_root, backup_id)?;
    let mut report = BackupVerifyReport {
        backup_id: backup_id.to_owned(),
        valid: false,
        manifest_present: false,
        checksum_ok: false,
        format_supported: false,
        schema_supported: false,
        declared_files: 0,
        verified_files: 0,
        total_bytes: 0,
        state_db_ok: false,
        state_space_present: false,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    let manifest_path = dir.join(MANIFEST_FILE);
    let manifest = match std::fs::read(&manifest_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<BackupManifest>(&bytes).ok())
    {
        Some(manifest) => manifest,
        None => {
            report.errors.push("manifest missing or invalid".to_owned());
            return Ok(report);
        }
    };
    report.manifest_present = true;
    report.declared_files = manifest.files.len();
    report.total_bytes = manifest.files.iter().map(|entry| entry.size_bytes).sum();
    report.format_supported =
        manifest.format == BACKUP_FORMAT && manifest.format_version == BACKUP_FORMAT_VERSION;
    if !report.format_supported {
        report.errors.push(format!(
            "unsupported backup format {}/{}",
            manifest.format, manifest.format_version
        ));
    }
    report.schema_supported = manifest.state_schema_version == STATE_SCHEMA_VERSION;
    if !report.schema_supported {
        report.errors.push(format!(
            "unsupported state schema {} (this build supports {})",
            manifest.state_schema_version, STATE_SCHEMA_VERSION
        ));
    }
    report.checksum_ok = manifest.manifest_checksum == manifest.compute_checksum();
    if !report.checksum_ok {
        report
            .errors
            .push("manifest checksum mismatch (manifest was modified)".to_owned());
    }
    if manifest.backup_id != backup_id {
        report
            .errors
            .push("manifest backup_id does not match its directory".to_owned());
    }
    if manifest.file_count != manifest.files.len() {
        report
            .errors
            .push("manifest file_count does not match entries".to_owned());
    }
    let payload = dir.join(PAYLOAD_DIR);
    let mut declared: BTreeMap<(String, String), &BackupFileEntry> = BTreeMap::new();
    for entry in &manifest.files {
        if !matches!(entry.area.as_str(), "vault" | "state") {
            report
                .errors
                .push(format!("unknown backup area: {}", entry.area));
            continue;
        }
        if validate_manifest_relative(&entry.path).is_err() {
            report
                .errors
                .push(format!("unsafe manifest path: {}", entry.path));
            continue;
        }
        let path = payload.join(&entry.area).join(&entry.path);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                let (size, hash) = hash_regular_file(&path)?;
                if size != entry.size_bytes || hash != entry.content_hash {
                    report.errors.push(format!(
                        "payload hash/size mismatch: {}/{}",
                        entry.area, entry.path
                    ));
                    continue;
                }
                report.verified_files += 1;
            }
            Ok(_) => {
                report.errors.push(format!(
                    "payload is not a regular file: {}/{}",
                    entry.area, entry.path
                ));
                continue;
            }
            Err(_) => {
                report.errors.push(format!(
                    "payload file missing: {}/{}",
                    entry.area, entry.path
                ));
                continue;
            }
        }
        declared.insert((entry.area.clone(), entry.path.clone()), entry);
    }
    // Report unexpected payload files so a tampered tree is not silently valid.
    for area in ["vault", "state"] {
        let root = payload.join(area);
        if !root.is_dir() {
            continue;
        }
        let mut walk = WalkCollector::new(root.clone(), "payload");
        if walk.walk(&root, &|_, _| None).is_ok() {
            for (rel, _) in walk.entries {
                if !declared.contains_key(&(area.to_owned(), rel.clone())) {
                    report
                        .errors
                        .push(format!("unexpected payload file: {area}/{rel}"));
                }
            }
        }
        for item in walk.excluded {
            if item.reason == "symlink_not_followed" {
                report.errors.push(format!(
                    "unexpected symlink in payload: {area}/{}",
                    item.path
                ));
            }
        }
    }
    let state_copy = payload.join("state").join("state.sqlite");
    if state_copy.is_file() {
        match Connection::open_with_flags(&state_copy, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            Ok(conn) => {
                let integrity: Result<String, _> =
                    conn.query_row("PRAGMA integrity_check", [], |row| row.get(0));
                report.state_db_ok = integrity.as_deref().ok() == Some("ok");
                if !report.state_db_ok {
                    report
                        .errors
                        .push("backup state.sqlite integrity_check failed".to_owned());
                }
                let meta_schema: Result<Option<String>, _> = conn
                    .query_row(
                        "SELECT value FROM meta WHERE key = 'schema_version'",
                        [],
                        |row| row.get(0),
                    )
                    .optional();
                match meta_schema {
                    Ok(Some(raw)) => match raw.parse::<u32>() {
                        Ok(version) if version == STATE_SCHEMA_VERSION => {}
                        _ => report
                            .errors
                            .push(format!("state schema {raw:?} != {STATE_SCHEMA_VERSION}")),
                    },
                    Ok(None) => report
                        .errors
                        .push("state schema_version metadata is missing".to_owned()),
                    Err(error) => report
                        .errors
                        .push(format!("state schema_version unreadable: {error}")),
                }
                let space_present: Result<i64, _> = conn.query_row(
                    "SELECT COUNT(*) FROM spaces WHERE space_id = ?1",
                    params![manifest.space_id],
                    |row| row.get(0),
                );
                report.state_space_present = space_present.unwrap_or(0) > 0;
                if !report.state_space_present {
                    report.errors.push(format!(
                        "space {} missing from backup state",
                        manifest.space_id
                    ));
                }
            }
            Err(error) => {
                report
                    .errors
                    .push(format!("backup state.sqlite unreadable: {error}"));
            }
        }
    } else {
        report
            .errors
            .push("backup is missing state/state.sqlite".to_owned());
    }
    report.valid = report.errors.is_empty();
    Ok(report)
}

fn validate_target_config(config: &MindSpaceConfig) -> MindSpaceResult<()> {
    config.validate()
}

fn dir_is_nonempty(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

fn state_dir_counts_as_existing(path: &Path) -> bool {
    let Ok(read_dir) = std::fs::read_dir(path) else {
        return false;
    };
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "backups" {
            continue;
        }
        return true;
    }
    false
}

fn available_bytes(path: &Path) -> Option<u64> {
    let mut probe = path;
    loop {
        if probe.exists() {
            break;
        }
        probe = probe.parent()?;
    }
    #[cfg(windows)]
    {
        fs2::available_space(probe).ok()
    }
    #[cfg(not(windows))]
    {
        let stats = rustix::fs::statvfs(probe).ok()?;
        Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
    }
}

/// Inspect target's current tombstones against the backup's payload/state.
/// Any overlap means restoring this older backup would re-expose content the
/// current target has explicitly forgotten.
fn forget_revival_risks(
    target_config: &MindSpaceConfig,
    backup_root: &Path,
    backup_id: &str,
    manifest: &BackupManifest,
) -> MindSpaceResult<Vec<ForgetRevivalRisk>> {
    let mut risks = Vec::new();
    let target_db = target_config.state_db_path();
    if !target_db.is_file() {
        return Ok(risks);
    }
    let state = StateStore::open_existing(&target_db)?;
    let tombstones = state.list_tombstones(&manifest.space_id)?;
    if tombstones.is_empty() {
        return Ok(risks);
    }
    let backup_state = backup_root
        .join(backup_id)
        .join(PAYLOAD_DIR)
        .join("state")
        .join("state.sqlite");
    let conn = if backup_state.is_file() {
        Some(
            Connection::open_with_flags(&backup_state, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
                |error| {
                    MindSpaceError::BackupInvalid(format!(
                        "backup state unreadable for forget revival check: {error}"
                    ))
                },
            )?,
        )
    } else {
        None
    };
    let mut vault_hashes: BTreeMap<String, String> = BTreeMap::new();
    for entry in &manifest.files {
        if entry.area == "vault" {
            vault_hashes.insert(entry.path.clone(), entry.content_hash.clone());
        }
    }
    let count_in_backup = |table: &str, column: &str, value: &str| -> MindSpaceResult<i64> {
        let Some(conn) = &conn else {
            return Ok(0);
        };
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE space_id = ?1 AND {column} = ?2");
        conn.query_row(&sql, params![manifest.space_id, value], |row| row.get(0))
            .map_err(|error| {
                MindSpaceError::BackupInvalid(format!(
                    "backup state revive query failed for {table}.{column}: {error}"
                ))
            })
    };
    for tombstone in tombstones {
        let mut matched_by: Option<&str> = None;
        if let Some(path) = tombstone.target_path.as_deref()
            && vault_hashes.contains_key(path)
        {
            matched_by = Some("vault_path_in_backup");
        }
        if matched_by.is_none()
            && vault_hashes
                .values()
                .any(|hash| hash == &tombstone.content_hash)
        {
            matched_by = Some("vault_hash_in_backup");
        }
        if matched_by.is_none() {
            let checks: [(&str, &str, &str, &str); 11] = [
                (
                    "nodes",
                    "node_id",
                    &tombstone.target_id,
                    "state_node_id_in_backup",
                ),
                (
                    "nodes",
                    "content_hash",
                    &tombstone.content_hash,
                    "state_node_hash_in_backup",
                ),
                (
                    "sources",
                    "source_id",
                    &tombstone.target_id,
                    "state_source_id_in_backup",
                ),
                (
                    "sources",
                    "content_hash",
                    &tombstone.content_hash,
                    "state_source_hash_in_backup",
                ),
                (
                    "assets",
                    "asset_id",
                    &tombstone.target_id,
                    "state_asset_id_in_backup",
                ),
                (
                    "assets",
                    "content_hash",
                    &tombstone.content_hash,
                    "state_asset_hash_in_backup",
                ),
                (
                    "revisions",
                    "revision_id",
                    &tombstone.target_id,
                    "state_revision_id_in_backup",
                ),
                (
                    "revisions",
                    "content_hash",
                    &tombstone.content_hash,
                    "state_revision_hash_in_backup",
                ),
                (
                    "asset_visual_analyses",
                    "asset_id",
                    &tombstone.target_id,
                    "state_visual_asset_in_backup",
                ),
                (
                    "asset_visual_analyses",
                    "asset_content_hash",
                    &tombstone.content_hash,
                    "state_visual_asset_hash_in_backup",
                ),
                (
                    "asset_chunks",
                    "source_id",
                    &tombstone.target_id,
                    "state_chunk_source_in_backup",
                ),
            ];
            for (table, column, value, label) in checks {
                if count_in_backup(table, column, value)? > 0 {
                    matched_by = Some(label);
                    break;
                }
            }
        }
        if matched_by.is_none()
            && let Some(path) = tombstone.target_path.as_deref()
        {
            if count_in_backup("nodes", "path", path)? > 0 {
                matched_by = Some("state_node_path_in_backup");
            } else if count_in_backup("assets", "storage_path", path)? > 0 {
                matched_by = Some("state_asset_path_in_backup");
            }
        }
        if matched_by.is_none()
            && let Some(source_id) = tombstone
                .detail
                .as_ref()
                .and_then(|detail| detail.get("source_ids"))
                .and_then(serde_json::Value::as_array)
                .and_then(|ids| ids.iter().filter_map(|id| id.as_str()).next())
        {
            // An asset tombstone also suppresses its derived chunk sources.
            if count_in_backup("sources", "source_id", source_id)? > 0
                || count_in_backup("asset_chunks", "source_id", source_id)? > 0
            {
                matched_by = Some("state_asset_source_in_backup");
            }
        }
        if let Some(matched_by) = matched_by {
            risks.push(ForgetRevivalRisk {
                tombstone_id: tombstone.tombstone_id,
                target_kind: tombstone.target_kind,
                target_id: tombstone.target_id,
                target_path: tombstone.target_path,
                matched_by: matched_by.to_owned(),
            });
        }
    }
    Ok(risks)
}

/// Non-mutating restore preflight: verify the backup, version/schema, target
/// identity, disk space, replace requirement and Forget revival protection.
pub fn restore_preflight(
    target_config: &MindSpaceConfig,
    backup_root: &Path,
    backup_id: &str,
    options: &RestoreOptions,
) -> MindSpaceResult<RestorePreflight> {
    restore_preflight_inner(target_config, backup_root, backup_id, options, None)
}

fn restore_preflight_inner(
    target_config: &MindSpaceConfig,
    backup_root: &Path,
    backup_id: &str,
    options: &RestoreOptions,
    ignore_lease_owner: Option<&str>,
) -> MindSpaceResult<RestorePreflight> {
    validate_target_config(target_config)?;
    let verify = verify_backup(backup_root, backup_id)?;
    let manifest = read_manifest(backup_root, backup_id).ok();
    let mut blockers: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if !verify.valid {
        blockers.extend(verify.errors.iter().map(|error| format!("backup: {error}")));
    }
    if restore_journal_path(target_config).exists() {
        blockers.push(
            "an interrupted restore journal is present for this target; re-run restore with --apply/replace to recover it first"
                .to_owned(),
        );
    }
    let (space_id, required_bytes) = match &manifest {
        Some(manifest) => (manifest.space_id.clone(), manifest.total_bytes),
        None => (String::new(), 0),
    };
    let target_vault_nonempty = dir_is_nonempty(&target_config.vault_path);
    let target_state_present = state_dir_counts_as_existing(&target_config.state_path);
    if (target_vault_nonempty || target_state_present) && !options.replace_existing {
        blockers.push(
            "target has existing data; pass replace_existing/--replace to displace it aside"
                .to_owned(),
        );
    }
    // Target identity: an existing state DB bound to a different Space is a
    // conflict, never silently overwritten. Active writers must be quiesced
    // before swapping the whole state directory.
    if target_config.state_db_path().is_file() {
        match StateStore::open_existing(&target_config.state_db_path()) {
            Ok(state) => {
                match state.list_spaces() {
                    Ok(spaces) => {
                        for space in spaces {
                            if space.space_id != space_id {
                                blockers.push(format!(
                                    "target state contains a different Space {}",
                                    space.space_id
                                ));
                            }
                        }
                    }
                    Err(error) => {
                        blockers.push(format!("target state is unreadable: {error}"));
                    }
                }
                let now_unix = chrono::Utc::now().timestamp();
                match state.list_active_scope_leases(now_unix) {
                    Ok(leases) => {
                        let active = leases
                            .iter()
                            .filter(|lease| {
                                ignore_lease_owner.is_none_or(|owner| lease.owner != owner)
                            })
                            .count();
                        if active > 0 {
                            blockers.push(format!(
                                "{active} active MindSpace scope lease(s); finish or stop running sessions/workers first"
                            ));
                        }
                    }
                    Err(error) => {
                        blockers.push(format!("target scope leases unreadable: {error}"));
                    }
                }
            }
            Err(error) => blockers.push(format!("target state cannot be opened: {error}")),
        }
    }
    if target_config.vault_path.exists() && !target_config.vault_path.is_dir() {
        blockers.push("target vault path exists and is not a directory".to_owned());
    }
    let available = available_bytes(
        target_config
            .vault_path
            .parent()
            .filter(|parent| parent.exists())
            .unwrap_or(Path::new(".")),
    );
    if let Some(available) = available {
        if available < required_bytes {
            blockers.push(format!(
                "insufficient disk space: need {required_bytes} bytes, available {available}"
            ));
        }
    } else {
        warnings.push("disk space could not be probed; preflight continued without it".to_owned());
    }
    let forget_revival_risks = manifest
        .as_ref()
        .map(|manifest| forget_revival_risks(target_config, backup_root, backup_id, manifest))
        .transpose()?
        .unwrap_or_default();
    if !forget_revival_risks.is_empty() && !options.allow_forget_revival {
        blockers.push(format!(
            "restoring this backup would revive {} forgotten item(s); explicit --allow-forget-revival is required",
            forget_revival_risks.len()
        ));
    } else if !forget_revival_risks.is_empty() {
        warnings.push(
            "forget revival explicitly overridden; forgotten content in this backup is restored"
                .to_owned(),
        );
    }
    let post_backup_forget_unknown = !target_config.state_db_path().is_file();
    if post_backup_forget_unknown {
        warnings.push(
            "offline target: forgets performed after this backup was taken cannot be known from this target; restore records the backup time boundary"
                .to_owned(),
        );
    }
    Ok(RestorePreflight {
        ok: blockers.is_empty(),
        backup_id: backup_id.to_owned(),
        space_id,
        target_vault_path: target_config.vault_path.to_string_lossy().into_owned(),
        target_state_path: target_config.state_path.to_string_lossy().into_owned(),
        required_bytes,
        available_bytes: available,
        target_vault_nonempty,
        target_state_present,
        replace_existing: options.replace_existing,
        forget_revival_risks,
        post_backup_forget_unknown,
        blockers,
        warnings,
    })
}

fn staging_sibling(target: &Path, tag: &str, attempt: &str) -> MindSpaceResult<PathBuf> {
    let parent = target.parent().ok_or_else(|| {
        MindSpaceError::Config(format!(
            "target path has no parent for staging: {}",
            target.display()
        ))
    })?;
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "target".to_owned());
    Ok(parent.join(format!(".r5-{tag}-{attempt}-{name}")))
}

fn restore_journal_key(config: &MindSpaceConfig) -> String {
    hash_bytes(
        format!(
            "{}\n{}\n",
            config.vault_path.display(),
            config.state_path.display()
        )
        .as_bytes(),
    )[..16]
        .to_owned()
}

fn restore_journal_path(config: &MindSpaceConfig) -> PathBuf {
    let parent = config
        .state_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    parent.join(format!(
        ".r5-restore-journal-{}.json",
        restore_journal_key(config)
    ))
}

fn restore_lock_path(config: &MindSpaceConfig) -> PathBuf {
    let parent = config
        .state_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    parent.join(format!(".r5-restore-{}.lock", restore_journal_key(config)))
}

struct RestoreLock {
    _file: std::fs::File,
}

fn acquire_restore_lock(config: &MindSpaceConfig) -> MindSpaceResult<RestoreLock> {
    let path = restore_lock_path(config);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|source| MindSpaceError::Io {
            path: path.clone(),
            source,
        })?;
    let _ = set_private_file_permissions(&path);
    fs2::FileExt::try_lock_exclusive(&file).map_err(|source| {
        MindSpaceError::Busy(format!(
            "another restore is already in progress for this target ({path}): {source}",
            path = path.display()
        ))
    })?;
    Ok(RestoreLock { _file: file })
}

fn write_restore_journal(
    config: &MindSpaceConfig,
    journal: &RestoreJournal,
) -> MindSpaceResult<()> {
    let path = restore_journal_path(config);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let bytes = serde_json::to_vec_pretty(journal)?;
    crate::memory_engine::path_safety::persist_atomically(&path, &bytes, false).map_err(
        |source| MindSpaceError::Io {
            path: path.clone(),
            source,
        },
    )?;
    let _ = crate::memory_engine::path_safety::sync_parent_dir(&path);
    Ok(())
}

fn remove_restore_journal(config: &MindSpaceConfig) -> MindSpaceResult<()> {
    let path = restore_journal_path(config);
    match std::fs::remove_file(&path) {
        Ok(()) => {
            let _ = crate::memory_engine::path_safety::sync_parent_dir(&path);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(MindSpaceError::Io { path, source }),
    }
}

fn remove_own_directory(path: &Path) -> MindSpaceResult<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            std::fs::remove_dir_all(path).map_err(|source| MindSpaceError::Io {
                path: path.to_path_buf(),
                source,
            })
        }
        Ok(_) => Err(MindSpaceError::BackupInvalid(format!(
            "refusing to remove non-directory restore staging path {}",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(MindSpaceError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn expected_restore_paths(
    config: &MindSpaceConfig,
    attempt: &str,
) -> MindSpaceResult<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    Ok((
        staging_sibling(&config.vault_path, "restore-vault", attempt)?,
        staging_sibling(&config.state_path, "restore-state", attempt)?,
        staging_sibling(&config.vault_path, "pre-restore-vault", attempt)?,
        staging_sibling(&config.state_path, "pre-restore-state", attempt)?,
    ))
}

fn validate_restore_journal(
    config: &MindSpaceConfig,
    journal: &RestoreJournal,
) -> MindSpaceResult<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    if journal.schema != RESTORE_JOURNAL_SCHEMA {
        return Err(MindSpaceError::BackupInvalid(format!(
            "unsupported restore journal schema {:?}",
            journal.schema
        )));
    }
    if !matches!(
        journal.phase.as_str(),
        RESTORE_PHASE_STAGING | RESTORE_PHASE_SWAPPING | RESTORE_PHASE_APPLIED
    ) {
        return Err(MindSpaceError::BackupInvalid(format!(
            "unknown restore journal phase {:?}",
            journal.phase
        )));
    }
    if journal.vault_path != config.vault_path.to_string_lossy()
        || journal.state_path != config.state_path.to_string_lossy()
    {
        return Err(MindSpaceError::BackupInvalid(
            "restore journal target paths do not match the configured target".to_owned(),
        ));
    }
    let (stage_vault, stage_state, displaced_vault, displaced_state) =
        expected_restore_paths(config, &journal.attempt)?;
    if journal.stage_vault != stage_vault.to_string_lossy()
        || journal.stage_state != stage_state.to_string_lossy()
        || journal.displaced_vault != displaced_vault.to_string_lossy()
        || journal.displaced_state != displaced_state.to_string_lossy()
    {
        return Err(MindSpaceError::BackupInvalid(
            "restore journal staging paths are not the expected target siblings".to_owned(),
        ));
    }
    Ok((stage_vault, stage_state, displaced_vault, displaced_state))
}

/// Return one restore area to its pre-restore state. The staged copy is the
/// only directory allowed to be discarded later; displaced data is always
/// moved back, never deleted.
fn rollback_restore_area(target: &Path, stage: &Path, displaced: &Path) -> MindSpaceResult<()> {
    let target_exists = target.exists();
    let stage_exists = stage.exists();
    let displaced_exists = displaced.exists();
    if displaced_exists {
        if target_exists {
            if stage_exists {
                return Err(MindSpaceError::BackupInvalid(format!(
                    "restore rollback found target, staging and displaced directories together at {}",
                    target.display()
                )));
            }
            std::fs::rename(target, stage).map_err(|source| MindSpaceError::Io {
                path: target.to_path_buf(),
                source,
            })?;
        }
        std::fs::rename(displaced, target).map_err(|source| MindSpaceError::Io {
            path: target.to_path_buf(),
            source,
        })?;
    } else if target_exists && !stage_exists {
        // The target did not exist before restore and the staged copy was
        // installed; move it back so cleanup only removes our staged copy.
        std::fs::rename(target, stage).map_err(|source| MindSpaceError::Io {
            path: target.to_path_buf(),
            source,
        })?;
    }
    Ok(())
}

fn rollback_restore_swap(
    config: &MindSpaceConfig,
    journal: &RestoreJournal,
) -> MindSpaceResult<()> {
    let (stage_vault, stage_state, displaced_vault, displaced_state) =
        validate_restore_journal(config, journal)?;
    let vault = Path::new(&journal.vault_path);
    let state = Path::new(&journal.state_path);
    // Undo the backup-store handoff when the state directory swap moved
    // backups/ from the displaced state into the installed state.
    if displaced_state.is_dir()
        && state.is_dir()
        && config.backup_dir() == state.join("backups")
        && config.backup_dir().is_dir()
        && !displaced_state.join("backups").exists()
    {
        std::fs::rename(config.backup_dir(), displaced_state.join("backups")).map_err(
            |source| MindSpaceError::Io {
                path: displaced_state.join("backups"),
                source,
            },
        )?;
    }
    rollback_restore_area(vault, &stage_vault, &displaced_vault)?;
    rollback_restore_area(state, &stage_state, &displaced_state)?;
    remove_own_directory(&stage_vault)?;
    remove_own_directory(&stage_state)?;
    Ok(())
}

fn migrate_backup_store_after_swap(
    config: &MindSpaceConfig,
    state: &Path,
    displaced_state: &Path,
) -> MindSpaceResult<()> {
    if config.backup_dir() == state.join("backups") {
        let old_backups = displaced_state.join("backups");
        if old_backups.is_dir() && !config.backup_dir().exists() {
            std::fs::rename(&old_backups, config.backup_dir()).map_err(|source| {
                MindSpaceError::Io {
                    path: config.backup_dir(),
                    source,
                }
            })?;
        }
    }
    Ok(())
}

fn release_restore_lease(
    config: &MindSpaceConfig,
    journal: &RestoreJournal,
) -> MindSpaceResult<()> {
    let (Some(scope), Some(owner), Some(generation)) = (
        journal.lease_scope.as_deref(),
        journal.lease_owner.as_deref(),
        journal.lease_generation,
    ) else {
        return Ok(());
    };
    if !config.state_db_path().is_file() {
        return Ok(());
    }
    let state = StateStore::open_existing(&config.state_db_path())?;
    let _ = state.release_scope_lease(scope, owner, generation)?;
    Ok(())
}

fn recover_interrupted_restore_locked(
    config: &MindSpaceConfig,
) -> MindSpaceResult<Option<RestoreRecovery>> {
    let path = restore_journal_path(config);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(MindSpaceError::Io { path, source }),
    };
    let journal: RestoreJournal = serde_json::from_slice(&bytes).map_err(|error| {
        MindSpaceError::BackupInvalid(format!(
            "restore journal {} is invalid: {error}",
            path.display()
        ))
    })?;
    let (stage_vault, stage_state, _displaced_vault, displaced_state) =
        validate_restore_journal(config, &journal)?;
    let outcome = match journal.phase.as_str() {
        RESTORE_PHASE_STAGING => {
            remove_own_directory(&stage_vault)?;
            remove_own_directory(&stage_state)?;
            release_restore_lease(config, &journal)?;
            "rolled_back"
        }
        RESTORE_PHASE_SWAPPING => {
            rollback_restore_swap(config, &journal)?;
            release_restore_lease(config, &journal)?;
            "rolled_back"
        }
        RESTORE_PHASE_APPLIED => {
            migrate_backup_store_after_swap(
                config,
                Path::new(&journal.state_path),
                &displaced_state,
            )?;
            remove_own_directory(&stage_vault)?;
            remove_own_directory(&stage_state)?;
            release_restore_lease(config, &journal)?;
            "finalized"
        }
        other => {
            return Err(MindSpaceError::BackupInvalid(format!(
                "unknown restore journal phase {other:?}"
            )));
        }
    };
    remove_restore_journal(config)?;
    Ok(Some(RestoreRecovery {
        attempt: journal.attempt,
        backup_id: journal.backup_id,
        outcome: outcome.to_owned(),
    }))
}

/// Recover a restore attempt that was interrupted (for example by process
/// termination) before it could finish or roll back. No-op when no journal is
/// present. Unsafe or tampered journals fail closed without touching files.
pub fn recover_interrupted_restore(
    config: &MindSpaceConfig,
) -> MindSpaceResult<Option<RestoreRecovery>> {
    if !restore_journal_path(config).exists() {
        return Ok(None);
    }
    config.validate()?;
    let _lock = acquire_restore_lock(config)?;
    recover_interrupted_restore_locked(config)
}

fn copy_payload_verified(
    backup_dir: &Path,
    target_stage: &Path,
    area: &str,
    manifest: &BackupManifest,
) -> MindSpaceResult<usize> {
    let source_root = backup_dir.join(PAYLOAD_DIR).join(area);
    let mut count = 0usize;
    for entry in manifest.files.iter().filter(|entry| entry.area == area) {
        let relative = validate_manifest_relative(&entry.path)?;
        let source = source_root.join(&relative);
        let destination = target_stage.join(&relative);
        let (size, hash) = copy_file_hashed(&source, &destination)?;
        if size != entry.size_bytes || hash != entry.content_hash {
            return Err(MindSpaceError::BackupInvalid(format!(
                "staged payload changed/mismatched: {area}/{}",
                entry.path
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o600));
        }
        count += 1;
    }
    Ok(count)
}

fn verify_restored_state(state_db: &Path, expected_space: &str) -> MindSpaceResult<bool> {
    if !state_db.is_file() {
        return Ok(false);
    }
    let conn = Connection::open_with_flags(state_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| MindSpaceError::BackupInvalid(format!("restored state open: {error}")))?;
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|error| MindSpaceError::BackupInvalid(format!("restored integrity: {error}")))?;
    if integrity != "ok" {
        return Err(MindSpaceError::BackupInvalid(format!(
            "restored state failed integrity_check: {integrity}"
        )));
    }
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM spaces WHERE space_id = ?1",
            params![expected_space],
            |row| row.get(0),
        )
        .map_err(|error| MindSpaceError::BackupInvalid(format!("restored space query: {error}")))?;
    Ok(count > 0)
}

/// Restored state must not carry live scope leases captured inside the backup
/// (the backup's own snapshot lease is necessarily present). Clear all lock
/// owners so a restored Space starts with no phantom in-flight worker.
fn clear_restored_scope_locks(state_db: &Path) -> MindSpaceResult<()> {
    let conn = Connection::open(state_db)
        .map_err(|error| MindSpaceError::BackupInvalid(format!("restored state open: {error}")))?;
    conn.execute(
        "UPDATE scope_locks SET owner = NULL, expires_at = 0, updated_at = ?1",
        params![chrono::Utc::now().timestamp()],
    )
    .map_err(|error| MindSpaceError::BackupInvalid(format!("restored scope locks: {error}")))?;
    Ok(())
}

fn rebind_restored_vault_path(
    state_db: &Path,
    vault_path: &Path,
    space_id: &str,
) -> MindSpaceResult<()> {
    let canonical = dunce::canonicalize(vault_path).map_err(|source| MindSpaceError::Io {
        path: vault_path.to_path_buf(),
        source,
    })?;
    let canonical = canonical.to_string_lossy().into_owned();
    let state = StateStore::open_existing(state_db)?;
    let Some(space) = state.get_space(space_id)? else {
        return Err(MindSpaceError::BackupInvalid(format!(
            "restored state is missing Space {space_id}"
        )));
    };
    if space.vault_path == canonical {
        return Ok(());
    }
    let now = crate::model::now_utc_rfc3339();
    state.update_space_vault_path(space_id, &canonical, &now)?;
    state.record_audit(
        Some(space_id),
        Some("restore"),
        "restored_vault_path_rebound",
        Some("space"),
        Some(space_id),
        Some(&json!({
            "previous_vault_path": space.vault_path,
            "vault_path": canonical,
        })),
        &now,
    )?;
    Ok(())
}

/// Apply a verified restore to `target_config`.
///
/// Existing target Vault/state trees are displaced beside themselves and
/// retained (never deleted). The restore is staged, hash-verified, swapped and
/// post-validated. A durable journal makes an interrupted swap recoverable: the
/// next open, preflight, or restore returns the target to its pre-restore state
/// (or finalizes a restore that had already passed validation) without
/// deleting displaced user data.
pub fn restore_backup(
    target_config: &MindSpaceConfig,
    backup_root: &Path,
    backup_id: &str,
    options: &RestoreOptions,
) -> MindSpaceResult<RestoreOutcome> {
    validate_target_config(target_config)?;
    let vault = &target_config.vault_path;
    let state = &target_config.state_path;
    for parent in [vault.parent(), state.parent()].into_iter().flatten() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let _lock = acquire_restore_lock(target_config)?;
    // Finish or roll back a previous interrupted attempt before inspecting
    // the target; recovery validates the journal before touching any path.
    let _ = recover_interrupted_restore_locked(target_config)?;
    let preflight = restore_preflight(target_config, backup_root, backup_id, options)?;
    if !preflight.ok {
        return Err(MindSpaceError::BackupInvalid(format!(
            "restore preflight failed: {}",
            preflight.blockers.join("; ")
        )));
    }
    let manifest = read_manifest(backup_root, backup_id)?;
    let backup_dir = backup_path(backup_root, backup_id)?;
    let attempt = new_id("op")?;
    let (stage_vault, stage_state, displaced_vault, displaced_state) =
        expected_restore_paths(target_config, &attempt)?;

    // Hold the Space commit scope lease while staging and swapping so a
    // concurrent commit/import/forget/reconcile cannot cross the restore
    // boundary. Acquire it before the second preflight so forgets that landed
    // after the first preflight are re-detected under the lease.
    let lease_scope = scope_key(&manifest.space_id);
    let lease_owner = format!("{}-restore-{}", std::process::id(), attempt);
    let lease_duration = Duration::from_secs(target_config.commit_lease_secs.max(30) as u64 + 270);
    let mut lease_generation = None;
    if target_config.state_db_path().is_file() {
        let state_store = StateStore::open_existing(&target_config.state_db_path())?;
        let lease = state_store.acquire_scope_lease(
            &lease_scope,
            &lease_owner,
            chrono::Utc::now().timestamp(),
            lease_duration,
        )?;
        lease_generation = Some(lease.generation);
    }
    let result = (|| -> MindSpaceResult<RestoreOutcome> {
        let preflight = restore_preflight_inner(
            target_config,
            backup_root,
            backup_id,
            options,
            Some(&lease_owner),
        )?;
        if !preflight.ok {
            return Err(MindSpaceError::BackupInvalid(format!(
                "restore preflight failed: {}",
                preflight.blockers.join("; ")
            )));
        }
        let mut journal = RestoreJournal {
            schema: RESTORE_JOURNAL_SCHEMA.to_owned(),
            attempt: attempt.clone(),
            backup_id: backup_id.to_owned(),
            space_id: manifest.space_id.clone(),
            phase: RESTORE_PHASE_STAGING.to_owned(),
            vault_path: vault.to_string_lossy().into_owned(),
            state_path: state.to_string_lossy().into_owned(),
            stage_vault: stage_vault.to_string_lossy().into_owned(),
            stage_state: stage_state.to_string_lossy().into_owned(),
            displaced_vault: displaced_vault.to_string_lossy().into_owned(),
            displaced_state: displaced_state.to_string_lossy().into_owned(),
            lease_scope: lease_generation.map(|_| lease_scope.clone()),
            lease_owner: lease_generation.map(|_| lease_owner.clone()),
            lease_generation,
        };
        write_restore_journal(target_config, &journal)?;
        let staged = (|| -> MindSpaceResult<(usize, usize)> {
            std::fs::create_dir_all(&stage_vault).map_err(|source| MindSpaceError::Io {
                path: stage_vault.clone(),
                source,
            })?;
            std::fs::create_dir_all(&stage_state).map_err(|source| MindSpaceError::Io {
                path: stage_state.clone(),
                source,
            })?;
            let restored_vault =
                copy_payload_verified(&backup_dir, &stage_vault, "vault", &manifest)?;
            let restored_state =
                copy_payload_verified(&backup_dir, &stage_state, "state", &manifest)?;
            if !verify_restored_state(&stage_state.join("state.sqlite"), &manifest.space_id)? {
                return Err(MindSpaceError::BackupInvalid(
                    "staged state does not contain the backup Space".to_owned(),
                ));
            }
            harden_tree_permissions(&stage_vault)?;
            harden_tree_permissions(&stage_state)?;
            Ok((restored_vault, restored_state))
        })();
        let (restored_vault, restored_state) = match staged {
            Ok(counts) => counts,
            Err(error) => {
                let _ = remove_own_directory(&stage_vault);
                let _ = remove_own_directory(&stage_state);
                let _ = remove_restore_journal(target_config);
                return Err(error);
            }
        };

        // From this point every rename is covered by the journal: any error or
        // process termination is rolled back by recovery without deleting the
        // displaced originals.
        journal.phase = RESTORE_PHASE_SWAPPING.to_owned();
        if let Err(error) = write_restore_journal(target_config, &journal) {
            let _ = remove_own_directory(&stage_vault);
            let _ = remove_own_directory(&stage_state);
            let _ = remove_restore_journal(target_config);
            return Err(error);
        }
        let vault_had_data = vault.exists();
        let state_had_data = state.exists();
        let post_result = (|| -> MindSpaceResult<RestoreOutcome> {
            if vault_had_data {
                std::fs::rename(vault, &displaced_vault).map_err(|source| MindSpaceError::Io {
                    path: vault.clone(),
                    source,
                })?;
            }
            if state_had_data {
                std::fs::rename(state, &displaced_state).map_err(|source| MindSpaceError::Io {
                    path: state.clone(),
                    source,
                })?;
            }
            std::fs::rename(&stage_vault, vault).map_err(|source| MindSpaceError::Io {
                path: vault.clone(),
                source,
            })?;
            std::fs::rename(&stage_state, state).map_err(|source| MindSpaceError::Io {
                path: state.clone(),
                source,
            })?;
            let state_db = state.join("state.sqlite");
            clear_restored_scope_locks(&state_db)?;
            rebind_restored_vault_path(&state_db, vault, &manifest.space_id)?;
            if !verify_restored_state(&state_db, &manifest.space_id)? {
                return Err(MindSpaceError::BackupInvalid(
                    "post-restore validation failed: restored state does not contain the backup Space"
                        .to_owned(),
                ));
            }
            // Keep the backup store reachable when target state was displaced:
            // a default restore writes to the same state dir that hosts backups.
            if state_had_data {
                migrate_backup_store_after_swap(target_config, state, &displaced_state)?;
            }
            let mut warnings_after = preflight.warnings.clone();
            warnings_after.push(
                "derived index is not restored; run reconcile or index rebuild to regenerate it"
                    .to_owned(),
            );
            Ok(RestoreOutcome {
                backup_id: backup_id.to_owned(),
                space_id: manifest.space_id.clone(),
                restored_files: restored_vault + restored_state,
                restored_bytes: manifest.total_bytes,
                state_space_present: true,
                state_db_ok: true,
                displaced_vault: vault_had_data
                    .then(|| displaced_vault.to_string_lossy().into_owned()),
                displaced_state: state_had_data
                    .then(|| displaced_state.to_string_lossy().into_owned()),
                forget_revival_overridden: !preflight.forget_revival_risks.is_empty(),
                warnings: warnings_after,
            })
        })();
        match post_result {
            Ok(mut outcome) => {
                journal.phase = RESTORE_PHASE_APPLIED.to_owned();
                if let Err(error) = write_restore_journal(target_config, &journal) {
                    return match recover_interrupted_restore_locked(target_config) {
                        Ok(_) => Err(error),
                        Err(recovery) => Err(MindSpaceError::BackupInvalid(format!(
                            "restore journal update failed ({error}) and rollback recovery failed ({recovery})"
                        ))),
                    };
                }
                if let Err(error) = remove_restore_journal(target_config) {
                    outcome.warnings.push(format!(
                        "restore completed but restore journal cleanup is pending: {error}"
                    ));
                }
                Ok(outcome)
            }
            Err(error) => match recover_interrupted_restore_locked(target_config) {
                Ok(_) => Err(error),
                Err(recovery) => Err(MindSpaceError::BackupInvalid(format!(
                    "restore failed ({error}) and rollback recovery failed ({recovery}); restore journal retained at {}",
                    restore_journal_path(target_config).display()
                ))),
            },
        }
    })();
    if let Some(generation) = lease_generation
        && let Ok(state_store) = StateStore::open_existing(&target_config.state_db_path())
    {
        let _ = state_store.release_scope_lease(&lease_scope, &lease_owner, generation);
    }
    result
}

/// Capture time-boundary description for a restore report (no content).
pub fn restore_boundary_json(manifest: &BackupManifest) -> serde_json::Value {
    json!({
        "backup_id": manifest.backup_id,
        "space_id": manifest.space_id,
        "captured_at_unix": manifest.snapshot.captured_at_unix,
        "captured_at": manifest.created_at,
        "lease_generation": manifest.snapshot.lease_generation,
    })
}

#[cfg(test)]
mod restore_recovery_tests {
    use super::*;
    use crate::{SpaceKind, init_space};

    fn fixture() -> (tempfile::TempDir, MindSpaceConfig, String) {
        let dir = tempfile::tempdir().unwrap();
        let config = MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
        let space = init_space(&config, "Restore Recovery", SpaceKind::Personal).unwrap();
        let home = config.vault_path.join("Home.md");
        if home.exists() {
            std::fs::remove_file(home).unwrap();
        }
        (dir, config, space.space_id)
    }

    fn write_file(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    fn journal_for(
        config: &MindSpaceConfig,
        backup_id: &str,
        space_id: &str,
        attempt: &str,
        phase: &str,
    ) -> RestoreJournal {
        let (stage_vault, stage_state, displaced_vault, displaced_state) =
            expected_restore_paths(config, attempt).unwrap();
        RestoreJournal {
            schema: RESTORE_JOURNAL_SCHEMA.to_owned(),
            attempt: attempt.to_owned(),
            backup_id: backup_id.to_owned(),
            space_id: space_id.to_owned(),
            phase: phase.to_owned(),
            vault_path: config.vault_path.to_string_lossy().into_owned(),
            state_path: config.state_path.to_string_lossy().into_owned(),
            stage_vault: stage_vault.to_string_lossy().into_owned(),
            stage_state: stage_state.to_string_lossy().into_owned(),
            displaced_vault: displaced_vault.to_string_lossy().into_owned(),
            displaced_state: displaced_state.to_string_lossy().into_owned(),
            lease_scope: None,
            lease_owner: None,
            lease_generation: None,
        }
    }

    #[test]
    fn recovery_rolls_back_swap_after_originals_moved() {
        let (_dir, config, space_id) = fixture();
        write_file(&config.vault_path.join("old.md"), "old user bytes");
        write_file(&config.state_path.join("old-state.txt"), "old state");
        let attempt = "op_recover_moved";
        let (stage_vault, stage_state, displaced_vault, displaced_state) =
            expected_restore_paths(&config, attempt).unwrap();
        let lease_owner = "4242-restore-op_recover_moved";
        let lease = crate::state::StateStore::open_existing(&config.state_db_path())
            .unwrap()
            .acquire_scope_lease(
                &crate::proposal::scope_key(&space_id),
                lease_owner,
                chrono::Utc::now().timestamp(),
                Duration::from_secs(120),
            )
            .unwrap();
        std::fs::rename(&config.vault_path, &displaced_vault).unwrap();
        std::fs::rename(&config.state_path, &displaced_state).unwrap();
        write_file(&stage_vault.join("new.md"), "new backup bytes");
        write_file(&stage_state.join("new-state.txt"), "new state");
        let mut journal = journal_for(
            &config,
            "bk_test",
            &space_id,
            attempt,
            RESTORE_PHASE_SWAPPING,
        );
        journal.lease_scope = Some(crate::proposal::scope_key(&space_id));
        journal.lease_owner = Some(lease_owner.to_owned());
        journal.lease_generation = Some(lease.generation);
        write_restore_journal(&config, &journal).unwrap();

        let recovery = recover_interrupted_restore(&config).unwrap().unwrap();
        assert_eq!(recovery.outcome, "rolled_back");
        assert_eq!(
            std::fs::read_to_string(config.vault_path.join("old.md")).unwrap(),
            "old user bytes"
        );
        assert_eq!(
            std::fs::read_to_string(config.state_path.join("old-state.txt")).unwrap(),
            "old state"
        );
        assert!(!displaced_vault.exists() && !displaced_state.exists());
        assert!(!stage_vault.exists() && !stage_state.exists());
        assert!(!restore_journal_path(&config).exists());
        assert!(config.state_db_path().is_file());
        assert!(
            crate::state::StateStore::open_existing(&config.state_db_path())
                .unwrap()
                .list_active_scope_leases(chrono::Utc::now().timestamp())
                .unwrap()
                .is_empty(),
            "recovery must release the killed restore's own scope lease"
        );
    }

    #[test]
    fn recovery_rolls_back_partial_install_after_vault_swapped() {
        let (_dir, config, space_id) = fixture();
        write_file(&config.vault_path.join("old.md"), "old user bytes");
        write_file(&config.state_path.join("old-state.txt"), "old state");
        let attempt = "op_recover_partial";
        let (stage_vault, stage_state, displaced_vault, displaced_state) =
            expected_restore_paths(&config, attempt).unwrap();
        std::fs::rename(&config.vault_path, &displaced_vault).unwrap();
        std::fs::rename(&config.state_path, &displaced_state).unwrap();
        write_file(&stage_vault.join("new.md"), "new backup bytes");
        write_file(&stage_state.join("new-state.txt"), "new state");
        std::fs::rename(&stage_vault, &config.vault_path).unwrap();
        let journal = journal_for(
            &config,
            "bk_test",
            &space_id,
            attempt,
            RESTORE_PHASE_SWAPPING,
        );
        write_restore_journal(&config, &journal).unwrap();

        let recovery = recover_interrupted_restore(&config).unwrap().unwrap();
        assert_eq!(recovery.outcome, "rolled_back");
        assert_eq!(
            std::fs::read_to_string(config.vault_path.join("old.md")).unwrap(),
            "old user bytes"
        );
        assert!(!config.vault_path.join("new.md").exists());
        assert_eq!(
            std::fs::read_to_string(config.state_path.join("old-state.txt")).unwrap(),
            "old state"
        );
        assert!(!config.state_path.join("new-state.txt").exists());
        assert!(!displaced_vault.exists() && !displaced_state.exists());
        assert!(!stage_vault.exists() && !stage_state.exists());
        assert!(!restore_journal_path(&config).exists());
    }

    #[test]
    fn recovery_finalizes_validated_restore_and_keeps_displaced_data() {
        let (_dir, config, space_id) = fixture();
        let attempt = "op_recover_applied";
        let (stage_vault, stage_state, displaced_vault, displaced_state) =
            expected_restore_paths(&config, attempt).unwrap();
        write_file(&displaced_vault.join("old.md"), "old user bytes");
        write_file(&displaced_state.join("old-state.txt"), "old state");
        write_file(&config.vault_path.join("new.md"), "new backup bytes");
        write_file(&config.state_path.join("new-state.txt"), "new state");
        let journal = journal_for(
            &config,
            "bk_test",
            &space_id,
            attempt,
            RESTORE_PHASE_APPLIED,
        );
        write_restore_journal(&config, &journal).unwrap();

        let recovery = recover_interrupted_restore(&config).unwrap().unwrap();
        assert_eq!(recovery.outcome, "finalized");
        assert_eq!(
            std::fs::read_to_string(config.vault_path.join("new.md")).unwrap(),
            "new backup bytes"
        );
        assert_eq!(
            std::fs::read_to_string(displaced_vault.join("old.md")).unwrap(),
            "old user bytes"
        );
        assert!(displaced_state.join("old-state.txt").is_file());
        assert!(!stage_vault.exists() && !stage_state.exists());
        assert!(!restore_journal_path(&config).exists());
    }

    #[test]
    fn recovery_undoes_backup_store_handoff_on_rollback() {
        let (_dir, config, space_id) = fixture();
        write_file(
            &config.state_path.join("backups/bk_marker/marker.txt"),
            "backup store",
        );
        write_file(&config.vault_path.join("old.md"), "old user bytes");
        let attempt = "op_recover_backups";
        let (stage_vault, stage_state, displaced_vault, displaced_state) =
            expected_restore_paths(&config, attempt).unwrap();
        std::fs::rename(&config.vault_path, &displaced_vault).unwrap();
        std::fs::rename(&config.state_path, &displaced_state).unwrap();
        // Simulate the post-validation handoff: new state installed and old
        // backups moved from displaced state into the target state.
        write_file(&config.state_path.join("state.sqlite"), "new state");
        write_file(&config.vault_path.join("new.md"), "new backup bytes");
        std::fs::rename(
            displaced_state.join("backups"),
            config.state_path.join("backups"),
        )
        .unwrap();
        assert!(config.backup_dir().join("bk_marker/marker.txt").is_file());
        let journal = journal_for(
            &config,
            "bk_test",
            &space_id,
            attempt,
            RESTORE_PHASE_SWAPPING,
        );
        write_restore_journal(&config, &journal).unwrap();

        let recovery = recover_interrupted_restore(&config).unwrap().unwrap();
        assert_eq!(recovery.outcome, "rolled_back");
        assert_eq!(
            std::fs::read_to_string(config.vault_path.join("old.md")).unwrap(),
            "old user bytes"
        );
        assert_eq!(
            std::fs::read_to_string(config.state_path.join("backups/bk_marker/marker.txt"))
                .unwrap(),
            "backup store",
            "old backup generations must stay with the displaced state and return to it"
        );
        assert!(!config.state_path.join("new-state.txt").exists());
        assert!(!stage_vault.exists() && !stage_state.exists());
    }

    #[test]
    fn tampered_journal_fails_closed_without_touching_targets() {
        let (_dir, config, space_id) = fixture();
        write_file(&config.vault_path.join("keep.md"), "keep me");
        let attempt = "op_tampered";
        let mut journal = journal_for(
            &config,
            "bk_test",
            &space_id,
            attempt,
            RESTORE_PHASE_SWAPPING,
        );
        journal.stage_vault = "/tmp/r5-must-not-be-removed".to_owned();
        write_restore_journal(&config, &journal).unwrap();
        let error = recover_interrupted_restore(&config).unwrap_err();
        assert!(
            error.to_string().contains("expected target siblings"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(config.vault_path.join("keep.md")).unwrap(),
            "keep me"
        );
        assert!(restore_journal_path(&config).exists());
    }

    #[test]
    fn available_bytes_probes_real_temp_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            available_bytes(dir.path()).is_some(),
            "available_bytes must probe an existing temporary directory"
        );
    }

    #[test]
    fn available_bytes_resolves_missing_subpath_to_existing_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing").join("nested");
        assert!(!missing.exists());
        assert!(
            available_bytes(&missing).is_some(),
            "available_bytes must resolve a missing subpath to its nearest existing ancestor"
        );
    }
}
