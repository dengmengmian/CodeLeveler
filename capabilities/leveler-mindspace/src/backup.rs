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
                let (size_bytes, content_hash, capture) =
                    if area == "state" && is_sqlite_file(&absolute) {
                        snapshot_sqlite(&absolute, &destination)?;
                        let (size, hash) = hash_regular_file(&destination)?;
                        (size, hash, "sqlite_snapshot".to_owned())
                    } else {
                        let (size, hash) = copy_file_hashed(&absolute, &destination)?;
                        (size, hash, "copy".to_owned())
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
        leveler_memory::path_safety::persist_atomically(&manifest_path, &manifest_bytes, false)
            .map_err(|source| MindSpaceError::Io {
                path: manifest_path,
                source,
            })?;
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
    let stats = rustix::fs::statvfs(probe).ok()?;
    Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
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
    let Ok(state) = StateStore::open_existing(&target_db) else {
        return Ok(risks);
    };
    let tombstones = match state.list_tombstones(&manifest.space_id) {
        Ok(tombstones) => tombstones,
        Err(_) => return Ok(risks),
    };
    if tombstones.is_empty() {
        return Ok(risks);
    }
    let backup_state = backup_root
        .join(backup_id)
        .join(PAYLOAD_DIR)
        .join("state")
        .join("state.sqlite");
    let conn = Connection::open_with_flags(&backup_state, OpenFlags::SQLITE_OPEN_READ_ONLY).ok();
    let mut vault_hashes: BTreeMap<String, String> = BTreeMap::new();
    for entry in &manifest.files {
        if entry.area == "vault" {
            vault_hashes.insert(entry.path.clone(), entry.content_hash.clone());
        }
    }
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
        if matched_by.is_none()
            && let Some(conn) = &conn
        {
            let by_id: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM nodes WHERE space_id = ?1 AND node_id = ?2",
                    params![manifest.space_id, tombstone.target_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let by_hash: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM nodes WHERE space_id = ?1 AND content_hash = ?2",
                    params![manifest.space_id, tombstone.content_hash],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let by_path: i64 = match tombstone.target_path.as_deref() {
                Some(path) => conn
                    .query_row(
                        "SELECT COUNT(*) FROM nodes WHERE space_id = ?1 AND path = ?2",
                        params![manifest.space_id, path],
                        |row| row.get(0),
                    )
                    .unwrap_or(0),
                None => 0,
            };
            if by_id > 0 {
                matched_by = Some("state_node_id_in_backup");
            } else if by_hash > 0 {
                matched_by = Some("state_node_hash_in_backup");
            } else if by_path > 0 {
                matched_by = Some("state_node_path_in_backup");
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
    validate_target_config(target_config)?;
    let verify = verify_backup(backup_root, backup_id)?;
    let manifest = read_manifest(backup_root, backup_id).ok();
    let mut blockers: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if !verify.valid {
        blockers.extend(verify.errors.iter().map(|error| format!("backup: {error}")));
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
    // conflict, never silently overwritten.
    if target_config.state_db_path().is_file() {
        match StateStore::open_existing(&target_config.state_db_path()) {
            Ok(state) => match state.list_spaces() {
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
            },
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

fn staging_sibling(target: &Path, tag: &str, backup_id: &str) -> MindSpaceResult<PathBuf> {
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
    let suffix = &hash_bytes(format!("{backup_id}-{name}").as_bytes())[..8];
    Ok(parent.join(format!(".r5-{tag}-{suffix}-{name}")))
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
/// post-validated; any failure rolls the displaced trees back.
pub fn restore_backup(
    target_config: &MindSpaceConfig,
    backup_root: &Path,
    backup_id: &str,
    options: &RestoreOptions,
) -> MindSpaceResult<RestoreOutcome> {
    let preflight = restore_preflight(target_config, backup_root, backup_id, options)?;
    if !preflight.ok {
        return Err(MindSpaceError::BackupInvalid(format!(
            "restore preflight failed: {}",
            preflight.blockers.join("; ")
        )));
    }
    let manifest = read_manifest(backup_root, backup_id)?;
    let backup_dir = backup_path(backup_root, backup_id)?;
    let vault = &target_config.vault_path;
    let state = &target_config.state_path;
    for parent in [vault.parent(), state.parent()].into_iter().flatten() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let stage_vault = staging_sibling(vault, "restore-vault", backup_id)?;
    let stage_state = staging_sibling(state, "restore-state", backup_id)?;
    let _ = std::fs::remove_dir_all(&stage_vault);
    let _ = std::fs::remove_dir_all(&stage_state);
    let restore_result = (|| {
        std::fs::create_dir_all(&stage_vault).map_err(|source| MindSpaceError::Io {
            path: stage_vault.clone(),
            source,
        })?;
        std::fs::create_dir_all(&stage_state).map_err(|source| MindSpaceError::Io {
            path: stage_state.clone(),
            source,
        })?;
        let restored_vault = copy_payload_verified(&backup_dir, &stage_vault, "vault", &manifest)?;
        let restored_state = copy_payload_verified(&backup_dir, &stage_state, "state", &manifest)?;
        if !verify_restored_state(&stage_state.join("state.sqlite"), &manifest.space_id)? {
            return Err(MindSpaceError::BackupInvalid(
                "staged state does not contain the backup Space".to_owned(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&stage_state, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::set_permissions(&stage_vault, std::fs::Permissions::from_mode(0o700));
        }

        let displaced_vault = staging_sibling(vault, "pre-restore-vault", backup_id)?;
        let displaced_state = staging_sibling(state, "pre-restore-state", backup_id)?;
        let _ = std::fs::remove_dir_all(&displaced_vault);
        let _ = std::fs::remove_dir_all(&displaced_state);
        let vault_had_data = vault.exists();
        let state_had_data = state.exists();
        let mut moved_vault = false;
        let mut moved_state = false;
        let swap_result = (|| {
            if vault_had_data {
                std::fs::rename(vault, &displaced_vault).map_err(|source| MindSpaceError::Io {
                    path: vault.clone(),
                    source,
                })?;
                moved_vault = true;
            }
            if state_had_data {
                std::fs::rename(state, &displaced_state).map_err(|source| MindSpaceError::Io {
                    path: state.clone(),
                    source,
                })?;
                moved_state = true;
            }
            if let Err(source) = std::fs::rename(&stage_vault, vault) {
                return Err(MindSpaceError::Io {
                    path: vault.clone(),
                    source,
                });
            }
            if let Err(source) = std::fs::rename(&stage_state, state) {
                let _ = std::fs::rename(vault, &stage_vault);
                return Err(MindSpaceError::Io {
                    path: state.clone(),
                    source,
                });
            }
            Ok(())
        })();
        if let Err(error) = swap_result {
            if moved_state {
                let _ = std::fs::rename(&displaced_state, state);
            }
            if moved_vault {
                let _ = std::fs::rename(&displaced_vault, vault);
            }
            return Err(error);
        }
        // Keep the backup store reachable when target state was displaced:
        // a default restore writes to the same state dir that hosts backups.
        if moved_state {
            let old_backups = displaced_state.join("backups");
            if old_backups.is_dir() && backup_root == state.join("backups") {
                let _ = std::fs::rename(&old_backups, backup_root);
            }
        }
        // Post-swap validation; on failure restore the displaced trees.
        let post_state = (|| {
            let state_db = state.join("state.sqlite");
            clear_restored_scope_locks(&state_db)?;
            rebind_restored_vault_path(&state_db, vault, &manifest.space_id)?;
            verify_restored_state(&state_db, &manifest.space_id)
        })();
        let post_ok = post_state;
        if !matches!(post_ok, Ok(true)) {
            let _ = std::fs::rename(state, &stage_state);
            let _ = std::fs::rename(vault, &stage_vault);
            if moved_state {
                let _ = std::fs::rename(&displaced_state, state);
            }
            if moved_vault {
                let _ = std::fs::rename(&displaced_vault, vault);
            }
            return Err(MindSpaceError::BackupInvalid(
                "post-restore validation failed; displaced trees rolled back".to_owned(),
            ));
        }
        let mut warnings = preflight.warnings.clone();
        warnings.push(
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
            displaced_vault: moved_vault.then(|| displaced_vault.to_string_lossy().into_owned()),
            displaced_state: moved_state.then(|| displaced_state.to_string_lossy().into_owned()),
            forget_revival_overridden: !preflight.forget_revival_risks.is_empty(),
            warnings,
        })
    })();
    if restore_result.is_err() {
        let _ = std::fs::remove_dir_all(&stage_vault);
        let _ = std::fs::remove_dir_all(&stage_state);
    }
    restore_result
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
