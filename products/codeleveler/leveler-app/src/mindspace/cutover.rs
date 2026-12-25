//! Controlled Legacy Memory <-> MindSpace backend cutover and rollback.
//!
//! The selected knowledge backend lives in the user's global `config.toml`
//! (`[mindspace].enabled`). This module never moves or deletes either
//! backend's data: it validates the target Space, checks that no MindSpace
//! mutation is in flight, atomically toggles the documented switch in the
//! config file (preserving comments and unrelated tables), records a durable
//! secret-free journal under the state directory, and reports the effective
//! route. When `[mindspace].enabled = true` the runtime's existing exclusive
//! routing makes Legacy Memory inert; when false Legacy Memory resumes its
//! own configuration and MindSpace data stays untouched.

use std::path::{Component, Path, PathBuf};

use crate::language::Language;
use leveler_memory::config::MemoryRollout;
use leveler_mindspace::model::ProposalState;
use leveler_mindspace::state::STATE_SCHEMA_VERSION;
use leveler_mindspace::visual::VisualAnalysisStatus;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, StateStore};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, value};

pub const CUTOVER_JOURNAL_SCHEMA: &str = "mindspace-cutover-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutoverDirection {
    ToMindSpace,
    ToLegacy,
}

impl CutoverDirection {
    fn action(self) -> &'static str {
        match self {
            Self::ToMindSpace => "cutover",
            Self::ToLegacy => "rollback",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutoverPreflight {
    pub direction: CutoverDirection,
    pub ok: bool,
    pub current_backend: String,
    pub requested_backend: String,
    pub already_in_target: bool,
    pub config_path: String,
    pub config_valid: bool,
    pub vault_path: Option<String>,
    pub state_path: Option<String>,
    pub space_id: Option<String>,
    pub mindspace_initialized: bool,
    pub state_schema_version: Option<u32>,
    pub index_status: Option<String>,
    pub pending_proposals: usize,
    pub pending_observations: usize,
    pub pending_commit_intents: usize,
    pub critical_commit_intents: usize,
    pub pending_tombstones: usize,
    pub pending_adoptions: usize,
    pub visual_in_flight: usize,
    pub asset_imports_in_flight: usize,
    pub active_scope_leases: usize,
    pub legacy_memory_dir: String,
    pub legacy_memory_present: bool,
    pub legacy_rollout: String,
    pub legacy_data_preserved: bool,
    pub mindspace_data_preserved: bool,
    pub rollback_path_available: bool,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutoverOutcome {
    pub direction: CutoverDirection,
    /// `applied`, `already_applied` or `rolled_back`, `already_legacy`.
    pub status: String,
    pub backend_from: String,
    pub backend_to: String,
    pub config_path: String,
    pub config_hash_before: String,
    pub config_hash_after: String,
    pub space_id: Option<String>,
    pub journal_path: Option<String>,
    pub legacy_data_preserved: bool,
    pub mindspace_data_preserved: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutoverJournal {
    pub schema: String,
    pub action: String,
    pub status: String,
    pub backend_from: String,
    pub backend_to: String,
    pub space_id: Option<String>,
    pub vault_path: Option<String>,
    pub state_path: Option<String>,
    pub config_path: String,
    pub config_hash_before: String,
    pub config_hash_after: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendStatus {
    pub config_path: String,
    pub backend: String,
    pub reason: Option<String>,
    pub mindspace_enabled: bool,
    pub legacy_rollout: String,
    pub vault_path: Option<String>,
    pub state_path: Option<String>,
    pub space_id: Option<String>,
    pub legacy_memory_dir: String,
    pub legacy_memory_present: bool,
}

#[derive(Debug, Clone)]
struct ParsedRouteConfig {
    valid: bool,
    parse_error: Option<String>,
    mindspace_enabled: bool,
    legacy_rollout: MemoryRollout,
    vault_path: Option<PathBuf>,
    state_path: Option<PathBuf>,
    space_id: Option<String>,
    path_errors: Vec<String>,
}

fn resolve_config_path(
    raw: Option<PathBuf>,
    home_root: &Path,
    field: &str,
    errors: &mut Vec<String>,
) -> Option<PathBuf> {
    let raw = raw?;
    if raw.as_os_str().is_empty() {
        errors.push(format!("[mindspace].{field} must not be empty"));
        return None;
    }
    if raw.is_absolute() {
        return Some(raw);
    }
    if raw.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        errors.push(format!(
            "[mindspace].{field} relative path must stay inside the Leveler home"
        ));
        return None;
    }
    Some(home_root.join(raw))
}

fn parse_rollout(text: &str) -> (MemoryRollout, Option<String>) {
    let Ok(doc) = text.parse::<DocumentMut>() else {
        return (
            MemoryRollout::default(),
            Some("config is not valid TOML".to_owned()),
        );
    };
    let raw = doc
        .get("memory")
        .and_then(Item::as_table)
        .and_then(|table| table.get("rollout"))
        .and_then(Item::as_str)
        .unwrap_or("active");
    match raw {
        "off" => (MemoryRollout::Off, None),
        "record_only" => (MemoryRollout::RecordOnly, None),
        "shadow" => (MemoryRollout::Shadow, None),
        "active" => (MemoryRollout::Active, None),
        other => (
            MemoryRollout::default(),
            Some(format!("unknown [memory].rollout value: {other}")),
        ),
    }
}

fn read_route_config(config_path: &Path, home_root: &Path) -> ParsedRouteConfig {
    let text = match std::fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(error) => {
            return ParsedRouteConfig {
                valid: false,
                parse_error: Some(format!("config file unreadable: {error}")),
                mindspace_enabled: false,
                legacy_rollout: MemoryRollout::default(),
                vault_path: None,
                state_path: None,
                space_id: None,
                path_errors: Vec::new(),
            };
        }
    };
    parse_route_config(&text, home_root)
}

fn parse_route_config(text: &str, home_root: &Path) -> ParsedRouteConfig {
    let mut parse_error = None;
    let doc = match text.parse::<DocumentMut>() {
        Ok(doc) => doc,
        Err(error) => {
            parse_error = Some(format!("global config is not valid TOML: {error}"));
            DocumentMut::new()
        }
    };
    let valid = parse_error.is_none()
        && match crate::GlobalConfig::from_toml_str(text) {
            Ok(_) => true,
            Err(error) => {
                parse_error = Some(format!("global config is invalid: {error}"));
                false
            }
        };
    let mindspace = doc.get("mindspace").and_then(Item::as_table);
    let mindspace_enabled = mindspace
        .and_then(|table| table.get("enabled"))
        .and_then(Item::as_bool)
        .unwrap_or(false);
    let (legacy_rollout, rollout_error) = parse_rollout(text);
    if let Some(error) = rollout_error {
        parse_error = Some(error);
    }
    let mut path_errors = Vec::new();
    let vault_path = resolve_config_path(
        mindspace
            .and_then(|table| table.get("vault_path"))
            .and_then(Item::as_str)
            .map(PathBuf::from),
        home_root,
        "vault_path",
        &mut path_errors,
    );
    let state_path = resolve_config_path(
        mindspace
            .and_then(|table| table.get("state_path"))
            .and_then(Item::as_str)
            .map(PathBuf::from),
        home_root,
        "state_path",
        &mut path_errors,
    );
    let space_id = mindspace
        .and_then(|table| table.get("space_id"))
        .and_then(Item::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    ParsedRouteConfig {
        valid,
        parse_error,
        mindspace_enabled,
        legacy_rollout,
        vault_path,
        state_path,
        space_id,
        path_errors,
    }
}

fn effective_backend(config: &ParsedRouteConfig, mindspace_valid: bool) -> String {
    if config.mindspace_enabled {
        if mindspace_valid {
            "mindspace".to_owned()
        } else {
            "disabled".to_owned()
        }
    } else if config.legacy_rollout == MemoryRollout::Off {
        "disabled".to_owned()
    } else {
        "legacy_memory".to_owned()
    }
}

fn workspace_binding_key(workspace: Option<&Path>) -> Option<String> {
    workspace.map(|workspace| {
        format!(
            "codeleveler:{}",
            crate::memory::workspace::workspace_dir_name(workspace)
        )
    })
}

fn resolve_space_id(
    state: &StateStore,
    explicit: Option<&str>,
    workspace: Option<&Path>,
) -> Result<String, String> {
    let spaces = state
        .list_spaces()
        .map_err(|error| format!("state spaces unreadable: {error}"))?;
    if spaces.is_empty() {
        return Err("no Space is initialized in the state database".to_owned());
    }
    let bound = match workspace_binding_key(workspace) {
        Some(key) => state
            .find_space_by_workspace(&key)
            .map_err(|error| format!("workspace binding unreadable: {error}"))?
            .map(|space| space.space_id),
        None => None,
    };
    match (bound, explicit) {
        (Some(bound), Some(requested)) if bound != requested => Err(format!(
            "workspace is bound to Space {bound}, but space_id requests {requested}"
        )),
        (Some(bound), _) => Ok(bound),
        (None, Some(requested)) => {
            if spaces.iter().any(|space| space.space_id == requested) {
                Ok(requested.to_owned())
            } else {
                Err(format!("Space {requested} does not exist in state"))
            }
        }
        (None, None) if spaces.len() == 1 => Ok(spaces[0].space_id.clone()),
        (None, None) => Err(
            "multiple Spaces exist and no [mindspace].space_id or workspace binding selects one"
                .to_owned(),
        ),
    }
}

struct MindSpaceInspection {
    initialized: bool,
    schema_version: Option<u32>,
    space_id: Option<String>,
    index_status: Option<String>,
    pending_proposals: usize,
    pending_observations: usize,
    pending_commit_intents: usize,
    critical_commit_intents: usize,
    pending_tombstones: usize,
    pending_adoptions: usize,
    visual_in_flight: usize,
    asset_imports_in_flight: usize,
    active_scope_leases: usize,
    errors: Vec<String>,
}

fn inspect_mindspace(
    config: &MindSpaceConfig,
    explicit_space: Option<&str>,
    workspace: Option<&Path>,
) -> MindSpaceInspection {
    let mut inspection = MindSpaceInspection {
        initialized: false,
        schema_version: None,
        space_id: None,
        index_status: None,
        pending_proposals: 0,
        pending_observations: 0,
        pending_commit_intents: 0,
        critical_commit_intents: 0,
        pending_tombstones: 0,
        pending_adoptions: 0,
        visual_in_flight: 0,
        asset_imports_in_flight: 0,
        active_scope_leases: 0,
        errors: Vec::new(),
    };
    if let Err(error) = config.validate() {
        inspection.errors.push(error.to_string());
        return inspection;
    }
    if !config.state_db_path().is_file() {
        inspection
            .errors
            .push("MindSpace is not initialized; run `leveler mindspace init`".to_owned());
        return inspection;
    }
    inspection.initialized = true;
    let state = match StateStore::open_existing(&config.state_db_path()) {
        Ok(state) => state,
        Err(error) => {
            inspection
                .errors
                .push(format!("MindSpace state cannot be opened: {error}"));
            return inspection;
        }
    };
    inspection.schema_version = Some(STATE_SCHEMA_VERSION);
    let space_id = match resolve_space_id(&state, explicit_space, workspace) {
        Ok(space_id) => space_id,
        Err(error) => {
            inspection.errors.push(error);
            return inspection;
        }
    };
    inspection.space_id = Some(space_id.clone());
    let service = match MindSpaceService::open_existing(config, Some(&space_id)) {
        Ok(service) => service,
        Err(error) => {
            inspection
                .errors
                .push(format!("MindSpace Space cannot be opened: {error}"));
            return inspection;
        }
    };
    let now_unix = chrono::Utc::now().timestamp();
    let now = leveler_mindspace::model::now_utc_rfc3339();
    match leveler_mindspace::status(config) {
        Ok(status) => {
            let index_status = status
                .spaces
                .iter()
                .find(|space| space.space_id == space_id)
                .map(|space| space.index_status.clone());
            if !config.index_db_path().is_file() {
                inspection.index_status = Some("not_ready: index.sqlite missing".to_owned());
            } else {
                inspection.index_status = index_status;
            }
        }
        Err(error) => inspection
            .errors
            .push(format!("MindSpace status unavailable: {error}")),
    }
    let _ = &now;
    inspection.active_scope_leases = match service.state().list_active_scope_leases(now_unix) {
        Ok(leases) => leases.len(),
        Err(error) => {
            inspection
                .errors
                .push(format!("scope leases unreadable: {error}"));
            0
        }
    };
    match service
        .state()
        .list_commit_intents(&space_id, &["prepared", "exchanged", "critical"])
    {
        Ok(intents) => {
            inspection.pending_commit_intents = intents
                .iter()
                .filter(|intent| intent.phase != "critical")
                .count();
            inspection.critical_commit_intents = intents
                .iter()
                .filter(|intent| intent.phase == "critical")
                .count();
        }
        Err(error) => inspection
            .errors
            .push(format!("commit intents unreadable: {error}")),
    }
    inspection.pending_tombstones = service
        .state()
        .list_pending_tombstones(&space_id)
        .map(|items| items.len())
        .unwrap_or_else(|error| {
            inspection
                .errors
                .push(format!("pending tombstones unreadable: {error}"));
            0
        });
    inspection.pending_adoptions = service
        .state()
        .list_pending_adoptions(&space_id)
        .map(|items| items.len())
        .unwrap_or_else(|error| {
            inspection
                .errors
                .push(format!("pending adoptions unreadable: {error}"));
            0
        });
    inspection.pending_proposals = service
        .state()
        .list_proposals(&space_id, Some(ProposalState::Pending))
        .map(|items| items.len())
        .unwrap_or(0);
    inspection.pending_observations = service
        .state()
        .list_observations(
            &space_id,
            Some(leveler_mindspace::ObservationStatus::Pending),
        )
        .map(|items| items.len())
        .unwrap_or(0);
    inspection.visual_in_flight = service
        .state()
        .list_all_visual_analyses(&space_id)
        .map(|items| {
            items
                .into_iter()
                .filter(|analysis| {
                    matches!(
                        analysis.status,
                        VisualAnalysisStatus::Pending
                            | VisualAnalysisStatus::WaitingForConsent
                            | VisualAnalysisStatus::Running
                    )
                })
                .count()
        })
        .unwrap_or_else(|error| {
            inspection
                .errors
                .push(format!("visual analysis tasks unreadable: {error}"));
            0
        });
    inspection.asset_imports_in_flight = service
        .state()
        .list_asset_imports(
            &space_id,
            &["staging", "staged", "published", "index_pending"],
        )
        .map(|items| items.len())
        .unwrap_or_else(|error| {
            inspection
                .errors
                .push(format!("asset imports unreadable: {error}"));
            0
        });
    inspection
}

fn add_activity_blockers(inspection: &MindSpaceInspection, blockers: &mut Vec<String>) {
    if inspection.active_scope_leases > 0 {
        blockers.push(format!(
            "{} active MindSpace scope lease(s); finish or stop running sessions/workers first",
            inspection.active_scope_leases
        ));
    }
    if inspection.pending_commit_intents > 0 || inspection.critical_commit_intents > 0 {
        blockers.push(format!(
            "unfinished commit intent(s): {} pending, {} critical; run `leveler mindspace reconcile` and resolve critical intents",
            inspection.pending_commit_intents,
            inspection.critical_commit_intents
        ));
    }
    if inspection.pending_tombstones > 0 {
        blockers.push(format!(
            "{} unfinished forget tombstone(s); run `leveler mindspace reconcile` first",
            inspection.pending_tombstones
        ));
    }
    if inspection.pending_adoptions > 0 {
        blockers.push(format!(
            "{} pending Vault adoption(s); resolve them before cutover",
            inspection.pending_adoptions
        ));
    }
    if inspection.visual_in_flight > 0 {
        blockers.push(format!(
            "{} in-flight visual analysis task(s); wait or cancel before cutover",
            inspection.visual_in_flight
        ));
    }
    if inspection.asset_imports_in_flight > 0 {
        blockers.push(format!(
            "{} unfinished asset import(s); run reconcile before cutover",
            inspection.asset_imports_in_flight
        ));
    }
}

type SetupResult<T> = Result<T, super::MindSpaceSetupError>;

fn setup_error(
    language: Language,
    code: &'static str,
    zh: &str,
    detail: impl std::fmt::Display,
) -> super::MindSpaceSetupError {
    let message = match language {
        Language::En => detail.to_string(),
        Language::Zh => {
            tracing::debug!(%detail, "MindSpace setup failed");
            zh.to_owned()
        }
    };
    super::MindSpaceSetupError::new(code, message)
}

fn mindspace_error_code(error: &leveler_mindspace::MindSpaceError) -> &'static str {
    match error {
        leveler_mindspace::MindSpaceError::Io { source, .. } => match source.kind() {
            std::io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
            std::io::ErrorKind::NotFound => "FILE_NOT_FOUND",
            _ => "IO_ERROR",
        },
        leveler_mindspace::MindSpaceError::StateDb(_) => "STATE_UNAVAILABLE",
        leveler_mindspace::MindSpaceError::NotInitialized(_) => "STATE_INCOMPLETE",
        other => other.code(),
    }
}

fn require_idle(inspection: &MindSpaceInspection, language: Language) -> SetupResult<()> {
    let mut blockers = inspection.errors.clone();
    add_activity_blockers(inspection, &mut blockers);
    if !blockers.is_empty() {
        let (code, hint) = if inspection.errors.is_empty() {
            (
                "BUSY",
                "知识空间正在处理任务或有未完成的操作，请等待任务结束或在设置中检查状态后再切换。",
            )
        } else {
            (
                "STATE_UNAVAILABLE",
                "无法检查知识空间状态，请确认目录可访问且数据完整。",
            )
        };
        return Err(setup_error(language, code, hint, blockers.join("; ")));
    }
    Ok(())
}

fn check_empty(path: &Path, language: Language) -> SetupResult<()> {
    match std::fs::read_dir(path) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                Err(match language {
                    Language::Zh => super::MindSpaceSetupError::new(
                        "DIRECTORY_NOT_EMPTY",
                        format!("目标文件夹包含其他内容，请选择新位置。\n{}", path.display()),
                    ),
                    Language::En => super::MindSpaceSetupError::new(
                        "DIRECTORY_NOT_EMPTY",
                        format!(
                            "Choose an empty directory to create a new Space: {}",
                            path.display()
                        ),
                    ),
                })
            } else {
                Ok(())
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(setup_error(
            language,
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                "PERMISSION_DENIED"
            } else {
                "IO_ERROR"
            },
            "无法读取目录，请检查路径和访问权限。",
            format!("Cannot read directory {}: {error}", path.display()),
        )),
    }
}

fn directory_entries(path: &Path) -> Option<Vec<std::ffi::OsString>> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            std::fs::read_dir(path).ok().map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name())
                    .collect()
            })
        }
        _ => None,
    }
}

fn directory_is_empty_or_missing(path: &Path) -> bool {
    directory_entries(path).is_some_and(|entries| entries.is_empty())
}

/// Recognize only the residue a crashed MindSpace initialization can leave:
/// a valid state database with no registered Space and/or an empty canonical
/// Vault layout (optionally its generated Home file). Anything containing
/// user notes or unknown files is never treated as recoverable.
fn recoverable_partial_space(target: &MindSpaceConfig) -> bool {
    let Some(state_entries) = directory_entries(&target.state_path) else {
        return false;
    };
    let mut state_nonempty = false;
    for name in &state_entries {
        let name = name.to_string_lossy();
        if name == "." || name == ".." {
            continue;
        }
        state_nonempty = true;
        match name.as_ref() {
            "state.sqlite" => {
                let Ok(store) = StateStore::inspect_existing(&target.state_db_path()) else {
                    return false;
                };
                let Ok(spaces) = store.list_spaces() else {
                    return false;
                };
                if !spaces.is_empty() {
                    return false;
                }
            }
            "index.sqlite" => {
                if !target.index_db_path().is_file() {
                    return false;
                }
            }
            "state.sqlite-wal" | "state.sqlite-shm" | "state.sqlite-journal" => {
                if !target.state_path.join(name.as_ref()).is_file() {
                    return false;
                }
            }
            "revisions" | "capture" => {
                if !directory_is_empty_or_missing(&target.state_path.join(name.as_ref())) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    let Some(vault_entries) = directory_entries(&target.vault_path) else {
        return false;
    };
    let mut vault_nonempty = false;
    for name in &vault_entries {
        let name = name.to_string_lossy();
        if name == "." || name == ".." {
            continue;
        }
        vault_nonempty = true;
        match name.as_ref() {
            "Home.md" | "首页.md" => {
                if !target.vault_path.join(name.as_ref()).is_file() {
                    return false;
                }
            }
            ".mindspace" => {
                if !directory_is_empty_or_missing(&target.vault_path.join(".mindspace")) {
                    return false;
                }
            }
            "00-Inbox" | "01-Projects" | "02-Areas" | "03-Knowledge" | "04-Resources"
            | "05-Navigation" | "90-Templates" | "00-收件箱" | "01-项目" | "02-领域"
            | "03-知识" | "04-资源" | "05-导航" | "90-模板" => {
                let dir = target.vault_path.join(name.as_ref());
                if !dir.is_dir() || !directory_is_empty_or_missing(&dir) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    state_nonempty || vault_nonempty
}

fn existing_initialized_space_id(target: &MindSpaceConfig) -> Option<String> {
    if !target.vault_path.is_dir()
        || !target.state_db_path().is_file()
        || target.state_db_path().is_symlink()
    {
        return None;
    }
    let store = StateStore::inspect_existing(&target.state_db_path()).ok()?;
    let canonical = dunce::canonicalize(&target.vault_path).ok()?;
    store
        .find_space_by_vault_path(&canonical.to_string_lossy())
        .ok()
        .flatten()
        .map(|space| space.space_id)
}

fn prepare_space(
    target: &MindSpaceConfig,
    workspace: &Path,
    name: Option<&str>,
    language: Language,
) -> SetupResult<String> {
    use leveler_mindspace::{SpaceKind, init_space};
    if let Some(name) = name {
        if name.is_empty()
            || name.len() > leveler_mindspace::model::MAX_TITLE_BYTES
            || name.chars().any(char::is_control)
        {
            return Err(setup_error(
                language,
                "INVALID_INPUT",
                "请输入有效的知识空间名称。",
                "Invalid knowledge space name",
            ));
        }
        if let Some(existing) = existing_initialized_space_id(target) {
            return Err(setup_error(
                language,
                "ALREADY_INITIALIZED",
                "该目录已包含已初始化的知识空间，请直接打开；不会重复创建或覆盖。",
                format!("Space {existing} is already initialized for this Vault and state"),
            ));
        }
        let recover_partial = recoverable_partial_space(target);
        if !recover_partial {
            check_empty(&target.vault_path, language)?;
            check_empty(&target.state_path, language)?;
        }
        // On a case-insensitive volume two new paths can resolve to one directory.
        // Resolve both empty roots before writing any Vault files or SQLite state.
        let prepare_root = |path: &Path| {
            std::fs::create_dir_all(path)
                .and_then(|()| std::fs::canonicalize(path))
                .map_err(|error| {
                    setup_error(
                        language,
                        if error.kind() == std::io::ErrorKind::PermissionDenied {
                            "PERMISSION_DENIED"
                        } else {
                            "IO_ERROR"
                        },
                        "无法创建目录，请检查路径和写入权限。",
                        error,
                    )
                })
        };
        let roots = MindSpaceConfig::for_paths(
            prepare_root(&target.vault_path)?,
            prepare_root(&target.state_path)?,
        );
        roots.validate().map_err(|error| {
            setup_error(
                language,
                "INVALID_PATH",
                "请选择两个互不包含的独立目录，状态目录应放在本机非同步目录中。",
                error,
            )
        })?;
        if !recoverable_partial_space(&roots) {
            check_empty(&roots.vault_path, language)?;
            check_empty(&roots.state_path, language)?;
        }
        init_space(&roots, name, SpaceKind::Personal).map_err(|error| {
            setup_error(
                language,
                mindspace_error_code(&error),
                "无法创建知识空间，请检查两个目录的写入权限。",
                error,
            )
        })?;
    }
    // Never pass an unmatched folder to open_existing: its explicit Vault relocation
    // support would otherwise be able to rebind a missing Vault to that folder.
    if !target.vault_path.is_dir()
        || !target.state_db_path().is_file()
        || target.state_db_path().is_symlink()
    {
        let code = if !target.vault_path.is_dir() {
            "VAULT_MISSING"
        } else {
            "STATE_UNAVAILABLE"
        };
        return Err(setup_error(
            language,
            code,
            "请选择已有知识空间的笔记目录和原始状态目录，状态目录须包含 state.sqlite 文件。",
            "Select an existing MindSpace Vault and its original state directory",
        ));
    }
    let canonical = dunce::canonicalize(&target.vault_path).map_err(|error| {
        setup_error(
            language,
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                "PERMISSION_DENIED"
            } else {
                "IO_ERROR"
            },
            "无法访问笔记目录，请检查路径和权限。",
            error,
        )
    })?;
    let state = StateStore::inspect_existing(&target.state_db_path()).map_err(|error| {
        let code = mindspace_error_code(&error);
        setup_error(
            language,
            if code == "CONFIGURATION" {
                "STATE_UNAVAILABLE"
            } else {
                code
            },
            "状态目录中的数据库无效或版本不兼容，请选择原始状态目录。",
            format!("Invalid MindSpace state: {error}"),
        )
    })?;
    let space = state
        .find_space_by_vault_path(&canonical.to_string_lossy())
        .map_err(|error| {
            setup_error(
                language,
                "STATE_UNAVAILABLE",
                "无法读取知识空间，请检查状态目录。",
                error,
            )
        })?
        .ok_or_else(|| {
            setup_error(
                language,
                "SPACE_MISMATCH",
                "笔记目录与状态目录不匹配，请选择同一知识空间的两个目录。",
                "The selected Vault is not registered in this state directory",
            )
        })?;
    if space.status != leveler_mindspace::model::SpaceStatus::Active {
        return Err(setup_error(
            language,
            "SPACE_ARCHIVED",
            "这个知识空间已归档。",
            "The selected Space is archived",
        ));
    }
    let id = space.space_id;
    resolve_space_id(&state, Some(&id), Some(workspace)).map_err(|error| {
        setup_error(
            language,
            "SPACE_MISMATCH",
            "工作区绑定的知识空间与所选目录不一致，请检查原有绑定。",
            error,
        )
    })?;
    drop(state);
    let service = MindSpaceService::open_existing(target, Some(&id)).map_err(|error| {
        setup_error(
            language,
            mindspace_error_code(&error),
            "无法打开知识空间，请检查目录和写入权限。",
            error,
        )
    })?;
    if !super::projection::space_allows_read(&service, service.space()) {
        return Err(setup_error(
            language,
            "PERMISSION_DENIED",
            "无权读取这个知识空间。",
            "Access denied for the selected Space",
        ));
    }
    let inspection = inspect_mindspace(target, Some(&id), Some(workspace));
    require_idle(&inspection, language)?;
    // A freshly initialized Space (including a CLI-created one) has no index.
    if inspection.index_status.as_deref() != Some("ready") {
        service.reconcile().map_err(|error| {
            setup_error(
                language,
                "INDEX_UNAVAILABLE",
                "无法建立索引，请检查状态目录后重试。",
                error,
            )
        })?;
        let ready = inspect_mindspace(target, Some(&id), Some(workspace));
        require_idle(&ready, language)?;
        if ready.index_status.as_deref() != Some("ready") {
            return Err(setup_error(
                language,
                "INDEX_UNAVAILABLE",
                "知识空间索引尚未就绪，请检查状态目录。",
                "MindSpace index is not ready after reconciliation",
            ));
        }
    }
    Ok(id)
}

pub(super) enum Setup {
    Explicit {
        target: MindSpaceConfig,
        name: Option<String>,
    },
    FirstWrite {
        session_id: String,
        automatic: bool,
    },
}

/// Configure paths, identity and backend in a single locked config edit.
/// A concurrent first writer or an opt-out ends the edit without rewriting
/// the config. The caller reloads the winning route in either case.
pub(super) fn configure_space(
    runtime: &super::MindSpaceRuntime,
    setup: Setup,
    language: Language,
) -> SetupResult<Option<String>> {
    use crate::config_edit::EditError;
    enum Decision {
        Reload,
        Rejected(super::MindSpaceSetupError),
    }
    use Decision::{Rejected, Reload};
    let home_root = &runtime.home_root;
    let workspace = &runtime.workspace;
    let mut prepared = None;
    let result = crate::config_edit::edit(
        &runtime.config.config_file(),
        |doc| {
            let text = doc.to_string();
            let (target, name) = match &setup {
                Setup::FirstWrite {
                    session_id,
                    automatic,
                } => {
                    let (memory, mut settings) = crate::GlobalConfig::from_toml_str(&text)
                        .map_err(|error| {
                            Rejected(super::MindSpaceSetupError::new(
                                "CONFIGURATION",
                                error.to_string(),
                            ))
                        })?
                        .memory_settings();
                    if !settings.can_initialize(memory, *automatic)
                        || !settings
                            .can_initialize(runtime.memory.config_for(Some(session_id)), *automatic)
                    {
                        return Err(Reload);
                    }
                    runtime.setup_defaults(&mut settings);
                    let target = runtime.resolved_config(&settings).map_err(|error| {
                        Rejected(super::MindSpaceSetupError::new("CONFIGURATION", error))
                    })?;
                    let name = match language {
                        Language::Zh => "我的知识空间",
                        Language::En => "My Knowledge Space",
                    };
                    (target, Some(name))
                }
                Setup::Explicit { target, name } => {
                    target.validate().map_err(|error| {
                        Rejected(setup_error(
                            language,
                            "INVALID_PATH",
                            "笔记目录和状态目录不能相互包含，状态目录应放在本机非同步目录中。",
                            error,
                        ))
                    })?;
                    let current = parse_route_config(&text, home_root);
                    if !current.valid {
                        return Err(Rejected(super::MindSpaceSetupError::new(
                            "CONFIGURATION",
                            "Cannot update invalid global configuration",
                        )));
                    }
                    if current.mindspace_enabled
                        && let (Some(vault), Some(state)) = (current.vault_path, current.state_path)
                    {
                        let old = MindSpaceConfig::for_paths(vault, state);
                        if old.state_db_path().is_file() {
                            require_idle(
                                &inspect_mindspace(
                                    &old,
                                    current.space_id.as_deref(),
                                    Some(workspace),
                                ),
                                language,
                            )
                            .map_err(Rejected)?;
                        }
                    }
                    (target.clone(), name.as_deref())
                }
            };
            let table = doc
                .as_table_mut()
                .entry("mindspace")
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_mut()
                .ok_or_else(|| {
                    Rejected(super::MindSpaceSetupError::new(
                        "CONFIGURATION",
                        "[mindspace] must be a TOML table",
                    ))
                })?;
            // The config editor may retry if an external writer changed the text.
            let id = prepare_space(
                &target,
                workspace,
                name.filter(|_| prepared.is_none()),
                language,
            )
            .map_err(Rejected)?;
            if let Some(previous) = &prepared
                && previous != &id
            {
                return Err(Rejected(super::MindSpaceSetupError::new(
                    "CONFLICT",
                    "Selected Space changed during setup",
                )));
            }
            prepared = Some(id.clone());
            table["enabled"] = value(true);
            table["vault_path"] = value(target.vault_path.to_string_lossy().as_ref());
            table["state_path"] = value(target.state_path.to_string_lossy().as_ref());
            table["space_id"] = value(&id);
            Ok(id)
        },
        |candidate| {
            crate::GlobalConfig::from_toml_str(candidate)
                .map(|_| ())
                .map_err(|_| {
                    Rejected(super::MindSpaceSetupError::new(
                        "CONFIGURATION",
                        "Invalid MindSpace configuration",
                    ))
                })
        },
    );
    match result {
        Ok(id) => Ok(Some(id)),
        Err(EditError::Apply(Reload) | EditError::Validate(Reload)) => Ok(None),
        Err(EditError::Apply(Rejected(message)) | EditError::Validate(Rejected(message))) => {
            Err(message)
        }
        Err(EditError::Parse(error)) => Err(setup_error(
            language,
            "CONFIGURATION",
            "无法保存配置，请检查配置文件和写入权限。",
            error,
        )),
        Err(EditError::Io(error)) => Err(setup_error(
            language,
            "IO_ERROR",
            "无法保存配置，请检查配置文件和写入权限。",
            error,
        )),
        Err(EditError::ConcurrentModification) => Err(super::MindSpaceSetupError::new(
            "CONFLICT",
            "Configuration changed during MindSpace setup",
        )),
    }
}

fn preflight_with_paths(
    config_path: &Path,
    home_root: &Path,
    workspace: Option<&Path>,
    direction: CutoverDirection,
) -> CutoverPreflight {
    let config = read_route_config(config_path, home_root);
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    if !config.valid {
        blockers.push(
            config
                .parse_error
                .clone()
                .unwrap_or_else(|| "global config is invalid".to_owned()),
        );
    }
    blockers.extend(config.path_errors.iter().cloned());
    let legacy_memory_dir = home_root.join("memory");
    let legacy_memory_present = legacy_memory_dir.is_dir();
    let requested_backend = match direction {
        CutoverDirection::ToMindSpace => "mindspace",
        CutoverDirection::ToLegacy => {
            if config.legacy_rollout == MemoryRollout::Off {
                "disabled"
            } else {
                "legacy_memory"
            }
        }
    };
    let mut inspection = MindSpaceInspection {
        initialized: false,
        schema_version: None,
        space_id: None,
        index_status: None,
        pending_proposals: 0,
        pending_observations: 0,
        pending_commit_intents: 0,
        critical_commit_intents: 0,
        pending_tombstones: 0,
        pending_adoptions: 0,
        visual_in_flight: 0,
        asset_imports_in_flight: 0,
        active_scope_leases: 0,
        errors: Vec::new(),
    };
    let mut mindspace_valid = false;
    match (&config.vault_path, &config.state_path) {
        (Some(vault), Some(state_path)) => {
            let mindspace_config = MindSpaceConfig::for_paths(vault.clone(), state_path.clone());
            inspection =
                inspect_mindspace(&mindspace_config, config.space_id.as_deref(), workspace);
            mindspace_valid = inspection.errors.is_empty() && inspection.initialized;
        }
        _ => {
            if direction == CutoverDirection::ToMindSpace {
                blockers
                    .push("[mindspace].vault_path and state_path must be configured".to_owned());
            }
        }
    }
    let current_backend = effective_backend(&config, mindspace_valid);
    let already_in_target = match direction {
        CutoverDirection::ToMindSpace => config.mindspace_enabled && mindspace_valid,
        CutoverDirection::ToLegacy => !config.mindspace_enabled && config.valid,
    };
    match direction {
        CutoverDirection::ToMindSpace => {
            if config.mindspace_enabled && !mindspace_valid {
                blockers
                    .push("MindSpace is enabled but its configured Space is not usable".to_owned());
            }
            if !already_in_target {
                blockers.extend(inspection.errors.iter().cloned());
                if inspection.space_id.is_none() {
                    blockers.push("no usable MindSpace Space was resolved".to_owned());
                }
                if inspection.initialized && inspection.errors.is_empty() {
                    let index_ready = inspection
                        .index_status
                        .as_deref()
                        .is_some_and(|status| status == "ready");
                    if !index_ready {
                        blockers.push(format!(
                            "MindSpace index is not ready ({}); run `leveler mindspace rebuild-index`",
                            inspection
                                .index_status
                                .clone()
                                .unwrap_or_else(|| "unknown".to_owned())
                        ));
                    }
                    add_activity_blockers(&inspection, &mut blockers);
                }
            }
            warnings.push(
                "Legacy Memory files are preserved and never migrated or deleted by cutover"
                    .to_owned(),
            );
            if inspection.pending_proposals > 0 {
                warnings.push(format!(
                    "{} pending MindSpace proposal(s) remain for review after cutover",
                    inspection.pending_proposals
                ));
            }
            if legacy_memory_present {
                warnings.push(
                    "Legacy Memory data exists and will stop receiving automatic writes while MindSpace is the active backend"
                        .to_owned(),
                );
            }
            warnings.push(
                "Cutover changes routing for new turns; close active agent sessions/workers before applying"
                    .to_owned(),
            );
        }
        CutoverDirection::ToLegacy => {
            if config.mindspace_enabled && config.valid {
                if inspection.initialized && inspection.errors.is_empty() {
                    if inspection.active_scope_leases > 0 {
                        blockers.push(format!(
                            "{} active MindSpace scope lease(s); wait for in-flight commits/imports/forget to finish before rollback",
                            inspection.active_scope_leases
                        ));
                    }
                    if inspection.pending_commit_intents > 0
                        || inspection.critical_commit_intents > 0
                    {
                        blockers.push(format!(
                            "unfinished MindSpace commit intent(s): {} pending, {} critical; resolve before rollback",
                            inspection.pending_commit_intents,
                            inspection.critical_commit_intents
                        ));
                    }
                } else if inspection.initialized {
                    warnings.push(
                        "MindSpace state is degraded; rollback still disables the backend and preserves all MindSpace data"
                            .to_owned(),
                    );
                } else if (!config.vault_path.as_ref().is_some_and(|path| path.exists()))
                    && (!config.state_path.as_ref().is_some_and(|path| path.exists()))
                {
                    warnings.push(
                        "MindSpace paths are absent; rollback only updates the persisted backend switch"
                            .to_owned(),
                    );
                }
            }
            if !legacy_memory_present {
                warnings.push(
                    "Legacy Memory directory does not exist yet; Legacy Memory starts from its own existing configuration"
                        .to_owned(),
                );
            }
            warnings.push(
                "MindSpace Vault/state are preserved but are not merged into Legacy Memory; knowledge written during MindSpace cutover will not appear in Legacy Memory"
                    .to_owned(),
            );
        }
    }
    let ok = blockers.is_empty();
    CutoverPreflight {
        direction,
        ok,
        current_backend,
        requested_backend: requested_backend.to_owned(),
        already_in_target,
        config_path: config_path.to_string_lossy().into_owned(),
        config_valid: config.valid,
        vault_path: config
            .vault_path
            .map(|path| path.to_string_lossy().into_owned()),
        state_path: config
            .state_path
            .map(|path| path.to_string_lossy().into_owned()),
        space_id: inspection.space_id.or(config.space_id.clone()),
        mindspace_initialized: inspection.initialized,
        state_schema_version: inspection.schema_version,
        index_status: inspection.index_status,
        pending_proposals: inspection.pending_proposals,
        pending_observations: inspection.pending_observations,
        pending_commit_intents: inspection.pending_commit_intents,
        critical_commit_intents: inspection.critical_commit_intents,
        pending_tombstones: inspection.pending_tombstones,
        pending_adoptions: inspection.pending_adoptions,
        visual_in_flight: inspection.visual_in_flight,
        asset_imports_in_flight: inspection.asset_imports_in_flight,
        active_scope_leases: inspection.active_scope_leases,
        legacy_memory_dir: legacy_memory_dir.to_string_lossy().into_owned(),
        legacy_memory_present,
        legacy_rollout: config.legacy_rollout.as_str().to_owned(),
        legacy_data_preserved: true,
        mindspace_data_preserved: true,
        rollback_path_available: true,
        blockers,
        warnings,
    }
}

pub fn cutover_preflight(
    config_path: &Path,
    home_root: &Path,
    workspace: Option<&Path>,
    direction: CutoverDirection,
) -> CutoverPreflight {
    preflight_with_paths(config_path, home_root, workspace, direction)
}

fn atomic_hash(text: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn toggle_config_enabled(config_path: &Path, enabled: bool) -> Result<(), String> {
    let mut saw_existing = false;
    let result = crate::provider_config::update_at(
        config_path,
        |text| {
            saw_existing = true;
            let mut doc: DocumentMut = text.parse().map_err(|error: toml_edit::TomlError| {
                crate::provider_config::ProviderConfigError::Rejected(format!(
                    "global config is not valid TOML: {error}"
                ))
            })?;
            let root = doc.as_table_mut();
            let table = root
                .entry("mindspace")
                .or_insert_with(|| Item::Table(Table::new()));
            let Some(table) = table.as_table_mut() else {
                return Err(crate::provider_config::ProviderConfigError::Rejected(
                    "[mindspace] must be a TOML table".to_owned(),
                ));
            };
            table["enabled"] = value(enabled);
            Ok(((), doc.to_string()))
        },
        |candidate| {
            crate::GlobalConfig::from_toml_str(candidate)
                .map(|_| ())
                .map_err(|error| {
                    crate::provider_config::ProviderConfigError::Rejected(error.to_string())
                })
        },
    );
    match result {
        Ok(()) => {
            if !saw_existing {
                return Err("global config was not processed".to_owned());
            }
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn write_journal(
    state_path: Option<&Path>,
    journal: &CutoverJournal,
) -> Result<Option<String>, String> {
    let Some(state_path) = state_path else {
        return Ok(None);
    };
    let dir = state_path.join("cutover");
    std::fs::create_dir_all(&dir).map_err(|error| {
        format!(
            "cannot create cutover journal directory {}: {error}",
            dir.display()
        )
    })?;
    let stamp = format!(
        "{}-{}",
        chrono::Utc::now().timestamp_millis(),
        &journal.config_hash_after[..8]
    );
    let path = dir.join(format!("{}-{}.json", journal.action, stamp));
    let bytes = serde_json::to_vec_pretty(journal)
        .map_err(|error| format!("cutover journal serialization failed: {error}"))?;
    leveler_memory::path_safety::persist_atomically(&path, &bytes, false)
        .map_err(|error| format!("cannot write cutover journal {}: {error}", path.display()))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

fn apply_with_paths(
    config_path: &Path,
    home_root: &Path,
    workspace: Option<&Path>,
    direction: CutoverDirection,
) -> Result<CutoverOutcome, String> {
    let preflight = preflight_with_paths(config_path, home_root, workspace, direction);
    if !preflight.ok {
        return Err(format!(
            "{} preflight blocked: {}",
            direction.action(),
            preflight.blockers.join("; ")
        ));
    }
    let before_text = std::fs::read_to_string(config_path)
        .map_err(|error| format!("cannot read {}: {error}", config_path.display()))?;
    let hash_before = atomic_hash(&before_text);
    let (target_enabled, status_applied, status_noop) = match direction {
        CutoverDirection::ToMindSpace => (true, "applied", "already_applied"),
        CutoverDirection::ToLegacy => (false, "rolled_back", "already_legacy"),
    };
    let (status, hash_after) = if preflight.already_in_target {
        (status_noop.to_owned(), hash_before.clone())
    } else {
        toggle_config_enabled(config_path, target_enabled)?;
        let after_text = std::fs::read_to_string(config_path)
            .map_err(|error| format!("cannot re-read {}: {error}", config_path.display()))?;
        let parsed = read_route_config(config_path, home_root);
        if !parsed.valid || parsed.mindspace_enabled != target_enabled {
            return Err(
                "config update did not persist the requested MindSpace switch; nothing else was changed"
                    .to_owned(),
            );
        }
        (status_applied.to_owned(), atomic_hash(&after_text))
    };
    let state_path = preflight.state_path.as_ref().map(PathBuf::from);
    let journal = CutoverJournal {
        schema: CUTOVER_JOURNAL_SCHEMA.to_owned(),
        action: direction.action().to_owned(),
        status: status.clone(),
        backend_from: preflight.current_backend.clone(),
        backend_to: preflight.requested_backend.clone(),
        space_id: preflight.space_id.clone(),
        vault_path: preflight.vault_path.clone(),
        state_path: preflight.state_path.clone(),
        config_path: config_path.to_string_lossy().into_owned(),
        config_hash_before: hash_before.clone(),
        config_hash_after: hash_after.clone(),
        at: leveler_mindspace::model::now_utc_rfc3339(),
    };
    let journal_path = if status == status_applied {
        write_journal(state_path.as_deref(), &journal).map_err(|error| {
            format!("backend switch was persisted but the cutover journal failed: {error}")
        })?
    } else {
        None
    };
    Ok(CutoverOutcome {
        direction,
        status,
        backend_from: preflight.current_backend,
        backend_to: preflight.requested_backend,
        config_path: config_path.to_string_lossy().into_owned(),
        config_hash_before: hash_before,
        config_hash_after: hash_after,
        space_id: preflight.space_id,
        journal_path,
        legacy_data_preserved: true,
        mindspace_data_preserved: true,
        warnings: preflight.warnings,
    })
}

pub fn cutover_apply(
    config_path: &Path,
    home_root: &Path,
    workspace: Option<&Path>,
) -> Result<CutoverOutcome, String> {
    apply_with_paths(
        config_path,
        home_root,
        workspace,
        CutoverDirection::ToMindSpace,
    )
}

pub fn rollback_apply(
    config_path: &Path,
    home_root: &Path,
    workspace: Option<&Path>,
) -> Result<CutoverOutcome, String> {
    apply_with_paths(
        config_path,
        home_root,
        workspace,
        CutoverDirection::ToLegacy,
    )
}

pub fn backend_status(
    config_path: &Path,
    home_root: &Path,
    workspace: Option<&Path>,
) -> BackendStatus {
    let config = read_route_config(config_path, home_root);
    let mindspace_usable = match (&config.vault_path, &config.state_path) {
        (Some(vault), Some(state_path)) => {
            let mindspace_config = MindSpaceConfig::for_paths(vault.clone(), state_path.clone());
            let inspection =
                inspect_mindspace(&mindspace_config, config.space_id.as_deref(), workspace);
            let usable = inspection.errors.is_empty() && inspection.initialized;
            let backend = effective_backend(&config, usable);
            return BackendStatus {
                config_path: config_path.to_string_lossy().into_owned(),
                backend,
                reason: if config.mindspace_enabled && !usable {
                    inspection.errors.first().cloned()
                } else {
                    config.parse_error.clone()
                },
                mindspace_enabled: config.mindspace_enabled,
                legacy_rollout: config.legacy_rollout.as_str().to_owned(),
                vault_path: config
                    .vault_path
                    .map(|path| path.to_string_lossy().into_owned()),
                state_path: config
                    .state_path
                    .map(|path| path.to_string_lossy().into_owned()),
                space_id: inspection.space_id.or(config.space_id.clone()),
                legacy_memory_dir: home_root.join("memory").to_string_lossy().into_owned(),
                legacy_memory_present: home_root.join("memory").is_dir(),
            };
        }
        _ => false,
    };
    BackendStatus {
        config_path: config_path.to_string_lossy().into_owned(),
        backend: effective_backend(&config, mindspace_usable),
        reason: config.parse_error.clone(),
        mindspace_enabled: config.mindspace_enabled,
        legacy_rollout: config.legacy_rollout.as_str().to_owned(),
        vault_path: config
            .vault_path
            .map(|path| path.to_string_lossy().into_owned()),
        state_path: config
            .state_path
            .map(|path| path.to_string_lossy().into_owned()),
        space_id: config.space_id.clone(),
        legacy_memory_dir: home_root.join("memory").to_string_lossy().into_owned(),
        legacy_memory_present: home_root.join("memory").is_dir(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_mindspace::{SpaceKind, init_space};

    fn write_config(home: &Path, vault: &Path, state: &Path, space_id: &str) -> PathBuf {
        let config_path = home.join("config.toml");
        let text = format!(
            "# user comment must survive\n[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = false\nvault_path = \"{}\"\nstate_path = \"{}\"\nspace_id = \"{}\"\n",
            vault.display(),
            state.display(),
            space_id
        );
        std::fs::write(&config_path, text).unwrap();
        config_path
    }

    fn ready_space(dir: &Path) -> (PathBuf, MindSpaceConfig, String) {
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let vault = dir.join("vault");
        let state = dir.join("state");
        let mut config = MindSpaceConfig::for_paths(vault.clone(), state.clone());
        config.enabled = true;
        let space = init_space(&config, "Cutover", SpaceKind::Personal).unwrap();
        std::fs::write(vault.join("Home.md"), "# Home\n\ncutover-ready\n").unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        service.reconcile().unwrap();
        let config_path = write_config(&home, &vault, &state, &space.space_id);
        (config_path, config, space.space_id)
    }

    #[test]
    fn cutover_preflight_requires_ready_index_and_applies_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let vault = dir.path().join("vault");
        let state = dir.path().join("state");
        let mut config = MindSpaceConfig::for_paths(vault.clone(), state.clone());
        config.enabled = true;
        let space = init_space(&config, "Cutover", SpaceKind::Personal).unwrap();
        let config_path = write_config(&home, &vault, &state, &space.space_id);
        // Index is not built yet: preflight must block.
        let blocked = cutover_preflight(&config_path, &home, None, CutoverDirection::ToMindSpace);
        assert!(!blocked.ok, "{blocked:?}");
        assert!(
            blocked
                .blockers
                .iter()
                .any(|b| b.contains("index is not ready")),
            "{:?}",
            blocked.blockers
        );

        std::fs::write(vault.join("Home.md"), "# Home\n\nready\n").unwrap();
        MindSpaceService::open_existing(&config, Some(&space.space_id))
            .unwrap()
            .reconcile()
            .unwrap();
        let preflight = cutover_preflight(&config_path, &home, None, CutoverDirection::ToMindSpace);
        assert!(preflight.ok, "{preflight:?}");
        assert_eq!(preflight.current_backend, "legacy_memory");
        assert_eq!(preflight.requested_backend, "mindspace");

        // A legacy memory sentinel must survive cutover and rollback.
        std::fs::create_dir_all(home.join("memory")).unwrap();
        std::fs::write(home.join("memory/topics.md"), "legacy keep\n").unwrap();
        let before_text = std::fs::read_to_string(&config_path).unwrap();
        let outcome = cutover_apply(&config_path, &home, None).unwrap();
        assert_eq!(outcome.status, "applied");
        assert_eq!(outcome.backend_from, "legacy_memory");
        assert_eq!(outcome.backend_to, "mindspace");
        assert!(outcome.legacy_data_preserved && outcome.mindspace_data_preserved);
        let after_text = std::fs::read_to_string(&config_path).unwrap();
        assert!(after_text.contains("# user comment must survive"));
        assert!(after_text.contains("rollout = \"active\""));
        assert!(after_text.contains("enabled = true"));
        assert_ne!(outcome.config_hash_before, outcome.config_hash_after);
        let journal_path = outcome.journal_path.clone().expect("journal recorded");
        let journal: CutoverJournal =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(journal.schema, CUTOVER_JOURNAL_SCHEMA);
        assert_eq!(journal.action, "cutover");
        assert!(
            !std::fs::read_to_string(&journal_path)
                .unwrap()
                .contains('#')
        );
        assert!(
            journal
                .config_hash_after
                .starts_with(&outcome.config_hash_after[..8])
        );

        let status = backend_status(&config_path, &home, None);
        assert_eq!(status.backend, "mindspace");
        assert!(status.mindspace_enabled);

        // Repeated apply is idempotent and does not rewrite the file.
        let repeated = cutover_apply(&config_path, &home, None).unwrap();
        assert_eq!(repeated.status, "already_applied");
        assert_eq!(repeated.config_hash_after, outcome.config_hash_after);
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), after_text);

        // Rollback switches back to legacy without deleting either backend.
        let rollback = rollback_apply(&config_path, &home, None).unwrap();
        assert_eq!(rollback.status, "rolled_back");
        assert_eq!(rollback.backend_to, "legacy_memory");
        assert_eq!(
            std::fs::read_to_string(home.join("memory/topics.md")).unwrap(),
            "legacy keep\n"
        );
        assert!(config_path.parent().unwrap().join("config.toml").is_file());
        let rollback_text = std::fs::read_to_string(&config_path).unwrap();
        assert!(rollback_text.contains("enabled = false"));
        assert!(rollback_text.contains("# user comment must survive"));
        assert!(vault.join("Home.md").is_file());
        assert!(config.state_db_path().is_file());
        let status = backend_status(&config_path, &home, None);
        assert_eq!(status.backend, "legacy_memory");
        assert!(!status.mindspace_enabled);
        assert!(before_text.contains("enabled = false"));
    }

    #[test]
    fn cutover_preflight_blocks_active_leases_and_unfinished_intents() {
        let dir = tempfile::tempdir().unwrap();
        let (config_path, config, space_id) = ready_space(dir.path());
        let home = dir.path().join("home");
        let state = StateStore::open_existing(&config.state_db_path()).unwrap();
        let now = chrono::Utc::now().timestamp();
        let lease = state
            .acquire_scope_lease(
                &leveler_mindspace::proposal::scope_key(&space_id),
                "1234-test-holder",
                now,
                std::time::Duration::from_secs(60),
            )
            .unwrap();
        let blocked = cutover_preflight(&config_path, &home, None, CutoverDirection::ToMindSpace);
        assert!(!blocked.ok);
        assert_eq!(blocked.active_scope_leases, 1, "{blocked:?}");
        assert!(
            blocked
                .blockers
                .iter()
                .any(|b| b.contains("active MindSpace scope lease"))
        );
        state
            .release_scope_lease(&lease.scope_key, &lease.owner, lease.generation)
            .unwrap();

        let now_text = leveler_mindspace::model::now_utc_rfc3339();
        state
            .insert_commit_intent(&leveler_mindspace::state::CommitIntent {
                intent_id: "op_0123456789abcdefghjkmnpqrs".to_owned(),
                space_id: space_id.clone(),
                proposal_id: None,
                node_id: None,
                target_path: "03-知识/x.md".to_owned(),
                base_hash: None,
                new_hash: "a".repeat(64),
                candidate_blob: "a".repeat(64),
                temp_path: None,
                lease_generation: 1,
                phase: "prepared".to_owned(),
                payload_json: "{}".to_owned(),
                created_at: now_text.clone(),
                updated_at: now_text,
            })
            .unwrap();
        let blocked = cutover_preflight(&config_path, &home, None, CutoverDirection::ToMindSpace);
        assert!(!blocked.ok);
        assert!(blocked.pending_commit_intents >= 1, "{blocked:?}");
        assert!(blocked.blockers.iter().any(|b| b.contains("commit intent")));
    }

    #[test]
    fn invalid_config_blocks_cutover_without_editing_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config_path = home.join("config.toml");
        let broken = "[mindspace\nenabled = true\n";
        std::fs::write(&config_path, broken).unwrap();
        let preflight = cutover_preflight(&config_path, &home, None, CutoverDirection::ToMindSpace);
        assert!(!preflight.ok);
        let err = cutover_apply(&config_path, &home, None).unwrap_err();
        assert!(err.contains("preflight blocked"), "{err}");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), broken);
    }

    #[test]
    fn rollback_when_already_legacy_is_a_noop() {
        let dir = tempfile::tempdir().unwrap();
        let (config_path, _config, _space_id) = ready_space(dir.path());
        let home = dir.path().join("home");
        let before = std::fs::read_to_string(&config_path).unwrap();
        let outcome = rollback_apply(&config_path, &home, None).unwrap();
        assert_eq!(outcome.status, "already_legacy");
        assert_eq!(outcome.config_hash_before, outcome.config_hash_after);
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), before);
    }
}
