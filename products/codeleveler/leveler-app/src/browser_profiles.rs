//! Host-owned Browser Profile configuration and data lifecycle.
//!
//! Profile configuration lives in its own `browser/profiles.toml` file so old
//! binaries with strict `GlobalConfig` parsing keep working. Browser-owned
//! cookies/localStorage/IndexedDB stay inside the browser's data directory;
//! this module only owns stable ids, display metadata, roots, ownership
//! markers, locks and explicit management actions. It never copies, parses or
//! fabricates login state.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use leveler_browser::{
    Browser, BrowserDefaultEnvironment, BrowserEnvironment, BrowserEnvironmentBinding,
    BrowserEnvironmentKind, BrowserEnvironmentStatus, BrowserHostConfig, BrowserInstanceState,
    BrowserMode, BrowserSelection, binding_from_candidate, cleanup_stale_managed,
    create_managed_profile, environment_id_valid, managed_profile_marker_matches,
    remove_managed_profile_data, remove_tree_without_following_symlinks,
};
use leveler_core::LevelerHome;
use serde::{Deserialize, Serialize};

static PROFILE_ID_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("browser profiles configuration is not valid TOML: {0}")]
    Parse(String),
    #[error("{0}")]
    Rejected(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("the browser profiles configuration kept changing; nothing was written")]
    ConcurrentModification,
    #[error("browser profile not found")]
    NotFound,
    #[error("browser profile is busy: {0}")]
    Busy(String),
    #[error("confirmation is required: {0}")]
    ConfirmationRequired(String),
}

fn rejected(message: impl Into<String>) -> ProfileError {
    ProfileError::Rejected(message.into())
}

fn default_version() -> u32 {
    1
}

fn default_ephemeral_environment() -> String {
    "ephemeral".into()
}

fn default_mode() -> BrowserMode {
    BrowserMode::Headless
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilesDocument {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub settings: ProfileSettings,
    #[serde(default)]
    pub profiles: Vec<StoredProfile>,
}

impl Default for ProfilesDocument {
    fn default() -> Self {
        Self {
            version: 1,
            settings: ProfileSettings::default(),
            profiles: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileSettings {
    #[serde(default = "default_ephemeral_environment")]
    pub default_environment: String,
    #[serde(default = "default_mode")]
    pub ephemeral_mode: BrowserMode,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            default_environment: default_ephemeral_environment(),
            ephemeral_mode: BrowserMode::Headless,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    Persistent,
    Temporary,
    Legacy,
}

impl ProfileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Persistent => "persistent",
            Self::Temporary => "temporary",
            Self::Legacy => "legacy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredProfile {
    pub id: String,
    pub display_name: String,
    pub kind: ProfileKind,
    pub browser: BrowserEnvironmentBinding,
    #[serde(default = "default_mode")]
    pub preferred_mode: BrowserMode,
    #[serde(default = "default_true")]
    pub agent_accessible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_browser_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileCreateSpec {
    pub display_name: String,
    pub binding: BrowserEnvironmentBinding,
    pub preferred_mode: BrowserMode,
    pub kind: ProfileKind,
    pub agent_accessible: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileUpdate {
    pub display_name: Option<String>,
    pub preferred_mode: Option<BrowserMode>,
    pub agent_accessible: Option<bool>,
    pub binding: Option<BrowserEnvironmentBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoveProfileOutcome {
    pub removed_id: String,
    pub default_cleared: bool,
    pub data_preserved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeleteProfileDataOutcome {
    pub profile_id: String,
    pub freed_bytes: u64,
    pub config_retained: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileIssue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LegacyProfileView {
    pub project_key: String,
    pub repository_name: String,
    pub non_empty: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adopted_profile_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserProfileView {
    pub id: String,
    pub display_name: String,
    pub kind: ProfileKind,
    pub preferred_mode: BrowserMode,
    pub browser: BrowserEnvironmentBinding,
    pub agent_accessible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_browser_version: Option<String>,
    /// closed | starting | in_use | busy | disconnected | invalid
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub data_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserProfilesView {
    pub default_environment: String,
    pub ephemeral_mode: BrowserMode,
    pub profiles: Vec<BrowserProfileView>,
    pub legacy_candidates: Vec<LegacyProfileView>,
    pub issues: Vec<ProfileIssue>,
}

// ── Paths ───────────────────────────────────────────────────────────────────

pub fn profiles_file(home: &LevelerHome) -> PathBuf {
    home.root().join("browser").join("profiles.toml")
}

pub fn persistent_root(home: &LevelerHome) -> PathBuf {
    home.root().join("browser").join("profiles")
}

pub fn temporary_root(home: &LevelerHome) -> PathBuf {
    home.root().join("browser").join("temporary")
}

pub fn ephemeral_root_for_layout(layout: &leveler_project::Layout) -> PathBuf {
    layout.state_dir.join("browser").join("ephemeral")
}

pub fn ephemeral_root_for_home(home: &LevelerHome) -> PathBuf {
    home.root().join("cache").join("browser-profiles-ephemeral")
}

pub fn session_state_root(home: &LevelerHome) -> PathBuf {
    home.state_dir()
        .join("browser")
        .join("session-environments")
}

// ── Current document loading/validation ────────────────────────────────────

pub fn load_document(home: &LevelerHome) -> Result<ProfilesDocument, ProfileError> {
    let path = profiles_file(home);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let document: ProfilesDocument =
                toml::from_str(&text).map_err(|error| ProfileError::Parse(error.to_string()))?;
            validate_document(home, &document)?;
            Ok(document)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(ProfilesDocument::default())
        }
        Err(error) => Err(ProfileError::Io(format!("read browser profiles: {error}"))),
    }
}

pub fn validate_binding(binding: &BrowserEnvironmentBinding) -> Result<(), ProfileError> {
    let channel = binding.channel.trim();
    if channel.is_empty() || channel.len() > 32 || channel.chars().any(char::is_control) {
        return Err(rejected("browser channel is invalid"));
    }
    match binding.product {
        Some(product) => {
            if binding.family != product.as_str() {
                return Err(rejected("browser family does not match the product"));
            }
            if binding
                .candidate_id
                .as_deref()
                .is_some_and(|id| !id.is_empty())
            {
                return Err(rejected(
                    "built-in browser bindings must not pin an open candidate id",
                ));
            }
        }
        None => {
            let family = binding.family.trim();
            if family.is_empty() || family.len() > 64 || family.chars().any(char::is_control) {
                return Err(rejected("browser family is invalid"));
            }
            let Some(candidate) = binding.candidate_id.as_deref() else {
                return Err(rejected("open browser bindings require a candidate id"));
            };
            if candidate.is_empty()
                || candidate.len() > 160
                || candidate.contains('/')
                || candidate.contains('\\')
                || candidate.contains("..")
                || candidate.chars().any(char::is_control)
            {
                return Err(rejected("browser candidate id is invalid"));
            }
        }
    }
    Ok(())
}

fn validate_display_name(raw: &str) -> Result<String, ProfileError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(rejected("environment name must not be blank"));
    }
    if name.chars().count() > 120 || name.chars().any(|c| c.is_control()) {
        return Err(rejected(
            "environment name must be at most 120 characters without control characters",
        ));
    }
    Ok(name.to_string())
}

fn validate_project_key(key: &str) -> Result<(), ProfileError> {
    if key.is_empty()
        || key.len() > 160
        || key == "."
        || key == ".."
        || key.contains("..")
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(rejected("legacy project key is invalid"));
    }
    Ok(())
}

fn validate_profile_id(id: &str) -> Result<(), ProfileError> {
    if !environment_id_valid(id) || !id.starts_with("prof_") || id.len() > 64 || id.contains('.') {
        return Err(rejected("browser profile id is invalid"));
    }
    Ok(())
}

pub fn validate_document(
    home: &LevelerHome,
    document: &ProfilesDocument,
) -> Result<(), ProfileError> {
    let _ = home;
    if document.version != 1 {
        return Err(rejected(format!(
            "unsupported browser profiles configuration version {}",
            document.version
        )));
    }
    if document.settings.default_environment != "ephemeral"
        && !document
            .profiles
            .iter()
            .any(|profile| profile.id == document.settings.default_environment)
    {
        return Err(rejected(
            "default browser environment does not name a configured profile",
        ));
    }
    let mut ids = HashSet::new();
    for profile in &document.profiles {
        validate_profile_id(&profile.id)?;
        if !ids.insert(profile.id.clone()) {
            return Err(rejected(format!(
                "duplicate browser profile id `{}`",
                profile.id
            )));
        }
        validate_display_name(&profile.display_name)?;
        validate_binding(&profile.browser)?;
        if profile.browser.product == Some(leveler_browser::BrowserProduct::Safari)
            && profile.preferred_mode == BrowserMode::Headless
        {
            return Err(rejected(
                "Safari automation supports headed mode only; headless is not supported",
            ));
        }
        match profile.kind {
            ProfileKind::Legacy => {
                let key = profile
                    .legacy_project
                    .as_deref()
                    .ok_or_else(|| rejected("legacy browser profile needs a project reference"))?;
                validate_project_key(key)?;
            }
            ProfileKind::Persistent | ProfileKind::Temporary => {
                if profile.legacy_project.is_some() {
                    return Err(rejected(
                        "non-legacy browser profiles must not carry a legacy project reference",
                    ));
                }
            }
        }
        if let Some(version) = &profile.last_browser_version
            && (version.is_empty() || version.len() > 80 || version.chars().any(char::is_control))
        {
            return Err(rejected("recorded browser version is invalid"));
        }
    }
    Ok(())
}

fn parse_document_text(text: &str) -> Result<ProfilesDocument, ProfileError> {
    if text.trim().is_empty() {
        return Ok(ProfilesDocument::default());
    }
    toml::from_str(text).map_err(|error| ProfileError::Parse(error.to_string()))
}

fn map_edit_error(error: crate::config_edit::EditError<ProfileError>) -> ProfileError {
    match error {
        crate::config_edit::EditError::Apply(error)
        | crate::config_edit::EditError::Validate(error) => error,
        crate::config_edit::EditError::Parse(message) => ProfileError::Parse(message),
        crate::config_edit::EditError::Io(message) => ProfileError::Io(message),
        crate::config_edit::EditError::ConcurrentModification => {
            ProfileError::ConcurrentModification
        }
    }
}

fn edit_document<T>(
    home: &LevelerHome,
    mut apply: impl FnMut(&mut ProfilesDocument) -> Result<T, ProfileError>,
) -> Result<T, ProfileError> {
    let path = profiles_file(home);
    crate::config_edit::edit(
        &path,
        |doc| {
            let mut parsed = parse_document_text(&doc.to_string())?;
            let out = apply(&mut parsed)?;
            let text = toml::to_string(&parsed)
                .map_err(|error| ProfileError::Rejected(error.to_string()))?;
            *doc = text
                .parse::<toml_edit::DocumentMut>()
                .map_err(|error| ProfileError::Rejected(error.to_string()))?;
            Ok(out)
        },
        |candidate| {
            let parsed = parse_document_text(candidate)?;
            validate_document(home, &parsed)
        },
    )
    .map_err(map_edit_error)
}

/// Persist the highest browser version observed on a configured environment.
/// Called from the capability's version observer after a real launch.
pub fn record_browser_version(home: &LevelerHome, env_id: &str, version: &str) {
    if !environment_id_valid(env_id) || version.is_empty() || version.len() > 80 {
        return;
    }
    let _ = edit_document(home, |doc| {
        let Some(profile) = doc.profiles.iter_mut().find(|profile| profile.id == env_id) else {
            return Ok(());
        };
        let replace = match profile.last_browser_version.as_deref() {
            Some(current) => matches!(
                leveler_browser::compare_versions(version, current),
                Some(std::cmp::Ordering::Greater)
            ),
            None => true,
        };
        if replace {
            profile.last_browser_version = Some(version.to_string());
        }
        Ok(())
    });
}

// ── Managed paths and validation ────────────────────────────────────────────

pub struct ProfilePaths {
    pub root: PathBuf,
    pub container: PathBuf,
    pub data: PathBuf,
    pub lock: PathBuf,
    pub marker_kind: Option<&'static str>,
}

pub fn profile_paths(
    home: &LevelerHome,
    profile: &StoredProfile,
) -> Result<ProfilePaths, ProfileError> {
    validate_profile_id(&profile.id)?;
    match profile.kind {
        ProfileKind::Persistent => {
            let root = persistent_root(home);
            let container = root.join(&profile.id);
            Ok(ProfilePaths {
                root,
                data: container.join("data"),
                lock: container.join("profile.lock"),
                container,
                marker_kind: Some("persistent"),
            })
        }
        ProfileKind::Temporary => {
            let root = temporary_root(home);
            let container = root.join(&profile.id);
            Ok(ProfilePaths {
                root,
                data: container.join("data"),
                lock: container.join("profile.lock"),
                container,
                marker_kind: Some("temporary"),
            })
        }
        ProfileKind::Legacy => {
            let key = profile
                .legacy_project
                .as_deref()
                .ok_or_else(|| rejected("legacy browser profile needs a project reference"))?;
            let legacy = legacy_project_dir(home, key)?;
            Ok(ProfilePaths {
                root: legacy
                    .parent()
                    .and_then(|p| p.parent())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| legacy.clone()),
                lock: legacy.join("profile.lock"),
                data: legacy.clone(),
                container: legacy,
                marker_kind: None,
            })
        }
    }
}

fn reject_symlink_path(path: &Path, what: &str) -> Result<(), ProfileError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(rejected(format!("{what} must not be a symbolic link")))
        }
        Ok(meta) if !meta.is_dir() => Err(rejected(format!("{what} is not a directory"))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(rejected(format!("{what} cannot be inspected"))),
    }
}

fn validate_managed_container(
    paths: &ProfilePaths,
    id: &str,
    kind: &str,
) -> Result<(), ProfileError> {
    reject_symlink_path(&paths.root, "profile root")?;
    if !paths.root.is_dir() {
        return Err(rejected("managed profile root is unavailable"));
    }
    let root_canonical = std::fs::canonicalize(&paths.root)
        .map_err(|_| rejected("profile root cannot be resolved"))?;
    reject_symlink_path(&paths.container, "profile container")?;
    if !paths.container.is_dir() {
        return Err(rejected("profile container is unavailable"));
    }
    let parent_canonical = paths
        .container
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .ok_or_else(|| rejected("profile container cannot be resolved"))?;
    if parent_canonical != root_canonical {
        return Err(rejected("profile container is outside the managed root"));
    }
    if !managed_profile_marker_matches(&paths.container, id, kind) {
        return Err(rejected("profile ownership marker does not match"));
    }
    reject_symlink_path(&paths.data, "profile data")?;
    Ok(())
}

pub fn validate_profile_environment(
    home: &LevelerHome,
    profile: &StoredProfile,
) -> Result<BrowserEnvironment, ProfileError> {
    validate_binding(&profile.browser)?;
    validate_display_name(&profile.display_name)?;
    let paths = profile_paths(home, profile)?;
    match profile.kind {
        ProfileKind::Persistent | ProfileKind::Temporary => {
            validate_managed_container(&paths, &profile.id, profile.kind.as_str())?;
        }
        ProfileKind::Legacy => {
            let key = profile
                .legacy_project
                .as_deref()
                .ok_or_else(|| rejected("legacy browser profile needs a project reference"))?;
            let legacy = legacy_project_dir(home, key)?;
            reject_symlink_path(&legacy, "legacy profile")?;
            if !legacy.is_dir() {
                return Err(rejected("legacy profile directory is unavailable"));
            }
        }
    }
    Ok(BrowserEnvironment {
        id: profile.id.clone(),
        display_name: profile.display_name.clone(),
        kind: match profile.kind {
            ProfileKind::Persistent => BrowserEnvironmentKind::Persistent,
            ProfileKind::Temporary => BrowserEnvironmentKind::Temporary,
            ProfileKind::Legacy => BrowserEnvironmentKind::Legacy,
        },
        profile_dir: paths.data,
        lock_path: paths.lock,
        mode: profile.preferred_mode,
        binding: Some(profile.browser.clone()),
        exposed_to_agents: profile.agent_accessible,
        last_version: profile.last_browser_version.clone(),
    })
}

pub struct BuiltHostConfig {
    pub config: BrowserHostConfig,
    pub issues: Vec<ProfileIssue>,
    pub built_ids: HashSet<String>,
    pub environments: HashMap<String, BrowserEnvironment>,
}

pub fn build_host_config(
    home: &LevelerHome,
    document: &ProfilesDocument,
    ephemeral_root: PathBuf,
    legacy_profile_dir: PathBuf,
) -> BuiltHostConfig {
    let mut issues = Vec::new();
    let mut environments = HashMap::new();
    let mut built_ids = HashSet::new();
    let mut envs = Vec::new();
    for profile in &document.profiles {
        match validate_profile_environment(home, profile) {
            Ok(env) => {
                built_ids.insert(profile.id.clone());
                environments.insert(profile.id.clone(), env.clone());
                envs.push(env);
            }
            Err(error) => {
                issues.push(ProfileIssue {
                    profile_id: Some(profile.id.clone()),
                    message: error.to_string(),
                });
            }
        }
    }
    let default_environment = if document.settings.default_environment == "ephemeral" {
        BrowserDefaultEnvironment::Ephemeral
    } else {
        BrowserDefaultEnvironment::Persistent(document.settings.default_environment.clone())
    };
    BuiltHostConfig {
        config: BrowserHostConfig {
            ephemeral_root,
            ephemeral_mode: document.settings.ephemeral_mode,
            default_environment,
            environments: envs,
            legacy_profile_dir,
            session_state_dir: Some(session_state_root(home)),
        },
        issues,
        built_ids,
        environments,
    }
}

/// Validate profile data locations and create the fresh browser-owned data
/// directory when it is absent (for example right after an explicit delete).
pub fn prepare_profile_open(
    home: &LevelerHome,
    profile: &StoredProfile,
) -> Result<BrowserEnvironment, ProfileError> {
    let env = validate_profile_environment(home, profile)?;
    let paths = profile_paths(home, profile)?;
    match profile.kind {
        ProfileKind::Persistent | ProfileKind::Temporary => {
            reject_symlink_path(&paths.data, "profile data")?;
            std::fs::create_dir_all(&paths.data)
                .map_err(|_| rejected("profile data directory could not be created"))?;
            reject_symlink_path(&paths.data, "profile data")?;
            leveler_core::private_fs::restrict_dir(&paths.data).map_err(|_| {
                rejected("profile data directory permissions could not be restricted")
            })?;
            validate_managed_container(&paths, &profile.id, profile.kind.as_str())?;
            leveler_core::private_fs::restrict_dir(&paths.container)
                .map_err(|_| rejected("profile container permissions could not be restricted"))?;
        }
        ProfileKind::Legacy => {}
    }
    Ok(env)
}

// ── Legacy project profile detection ────────────────────────────────────────

fn legacy_project_dir(home: &LevelerHome, key: &str) -> Result<PathBuf, ProfileError> {
    validate_project_key(key)?;
    let projects_root = home.projects_dir();
    let state = home.project_state_dir(key);
    reject_symlink_path(&projects_root, "projects root")?;
    reject_symlink_path(&state, "legacy project state")?;
    if !state.is_dir() {
        return Err(rejected("legacy project state is unavailable"));
    }
    let projects_canonical = std::fs::canonicalize(&projects_root)
        .map_err(|_| rejected("projects root cannot be resolved"))?;
    let state_parent = state
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .ok_or_else(|| rejected("legacy project state cannot be resolved"))?;
    if state_parent != projects_canonical {
        return Err(rejected("legacy project state is outside the state root"));
    }
    let owner_marker = state.join(leveler_project::layout::REPOSITORY_OWNER_FILE);
    match std::fs::symlink_metadata(&owner_marker) {
        Ok(meta) if meta.file_type().is_file() && !meta.file_type().is_symlink() => {}
        _ => return Err(rejected("legacy project state has no ownership marker")),
    }
    let browser_dir = state.join("browser");
    reject_symlink_path(&browser_dir, "legacy browser directory")?;
    if !browser_dir.is_dir() {
        return Err(rejected("legacy profile directory is unavailable"));
    }
    let legacy = browser_dir.join("profile");
    reject_symlink_path(&legacy, "legacy profile directory")?;
    Ok(legacy)
}

fn dir_non_empty(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

pub fn legacy_candidates(
    home: &LevelerHome,
    document: &ProfilesDocument,
) -> Vec<LegacyProfileView> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(home.projects_dir()) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(key) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if validate_project_key(key).is_err() {
            continue;
        }
        let Ok(legacy) = legacy_project_dir(home, key) else {
            continue;
        };
        if !legacy.is_dir() || !dir_non_empty(&legacy) {
            continue;
        }
        let repository_name =
            std::fs::read_to_string(path.join(leveler_project::layout::REPOSITORY_OWNER_FILE))
                .ok()
                .and_then(|owner| {
                    Path::new(owner.trim())
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| key.to_string());
        let adopted_profile_id = document
            .profiles
            .iter()
            .find(|profile| {
                profile.kind == ProfileKind::Legacy
                    && profile.legacy_project.as_deref() == Some(key)
            })
            .map(|profile| profile.id.clone());
        out.push(LegacyProfileView {
            project_key: key.to_string(),
            repository_name,
            non_empty: true,
            adopted_profile_id,
        });
    }
    out.sort_by(|a, b| a.project_key.cmp(&b.project_key));
    out
}

// ── Selection and ids ───────────────────────────────────────────────────────

pub fn find_profile<'a>(
    document: &'a ProfilesDocument,
    selector: &str,
) -> Result<&'a StoredProfile, ProfileError> {
    let selector = selector.trim();
    if selector.is_empty() || selector.len() > 160 || selector.chars().any(char::is_control) {
        return Err(ProfileError::NotFound);
    }
    if let Some(profile) = document
        .profiles
        .iter()
        .find(|profile| profile.id == selector)
    {
        return Ok(profile);
    }
    let matches: Vec<&StoredProfile> = document
        .profiles
        .iter()
        .filter(|profile| profile.display_name == selector)
        .collect();
    match matches.len() {
        0 => Err(ProfileError::NotFound),
        1 => Ok(matches[0]),
        _ => Err(rejected("environment name is ambiguous; use its stable id")),
    }
}

fn new_profile_id(existing: &[StoredProfile]) -> String {
    let taken: HashSet<&str> = existing.iter().map(|profile| profile.id.as_str()).collect();
    loop {
        let sequence = PROFILE_ID_SEQUENCE.fetch_add(1, Ordering::SeqCst);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = format!("{}:{}:{}", std::process::id(), now, sequence);
        let hash = fnv128(&seed);
        let id = format!("prof_{}", &hash[..12]);
        if !taken.contains(id.as_str()) {
            return id;
        }
    }
}

fn fnv128(input: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (index, byte) in input.as_bytes().iter().enumerate() {
        h1 ^= u64::from(*byte);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(*byte).wrapping_add(index as u64);
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
}

// ── Management operations ───────────────────────────────────────────────────

fn kind_str(kind: ProfileKind) -> &'static str {
    kind.as_str()
}

pub fn create_profile(
    home: &LevelerHome,
    spec: ProfileCreateSpec,
) -> Result<StoredProfile, ProfileError> {
    if spec.kind == ProfileKind::Legacy {
        return Err(rejected(
            "legacy environments are enabled explicitly, not created",
        ));
    }
    let display_name = validate_display_name(&spec.display_name)?;
    validate_binding(&spec.binding)?;
    if spec.binding.product == Some(leveler_browser::BrowserProduct::Safari)
        && spec.preferred_mode == BrowserMode::Headless
    {
        return Err(rejected(
            "Safari automation supports headed mode only; headless is not supported",
        ));
    }
    let existing = load_document(home)?;
    let id = new_profile_id(&existing.profiles);
    let profile = StoredProfile {
        id: id.clone(),
        display_name,
        kind: spec.kind,
        browser: spec.binding,
        preferred_mode: spec.preferred_mode,
        agent_accessible: spec.agent_accessible,
        legacy_project: None,
        last_browser_version: None,
    };
    let root = match spec.kind {
        ProfileKind::Persistent => persistent_root(home),
        ProfileKind::Temporary => temporary_root(home),
        ProfileKind::Legacy => unreachable!("legacy rejected above"),
    };
    if spec.kind == ProfileKind::Temporary {
        // Temporary containers are scratch data; stale marked/unlocked ones
        // are removed on creation. Persistent containers are never swept.
        let _ = cleanup_stale_managed(&root, &["temporary"]);
    }
    create_managed_profile(&root, &id, kind_str(spec.kind))
        .map_err(|error| ProfileError::Rejected(error.to_string()))?;
    let inserted = edit_document(home, |doc| {
        if doc.profiles.iter().any(|profile| profile.id == id) {
            return Err(rejected("browser profile id collision"));
        }
        doc.profiles.push(profile.clone());
        Ok(profile.clone())
    });
    if inserted.is_err() {
        let container = root.join(&id);
        if managed_profile_marker_matches(&container, &id, kind_str(spec.kind)) {
            let _ = remove_tree_without_following_symlinks(&container);
        }
    }
    inserted
}

pub fn update_profile(
    home: &LevelerHome,
    selector: &str,
    update: ProfileUpdate,
) -> Result<StoredProfile, ProfileError> {
    if update.display_name.is_none()
        && update.preferred_mode.is_none()
        && update.agent_accessible.is_none()
        && update.binding.is_none()
    {
        return Err(rejected("no browser profile change was requested"));
    }
    edit_document(home, |doc| {
        let id = find_profile(doc, selector)?.id.clone();
        let profile = doc
            .profiles
            .iter_mut()
            .find(|profile| profile.id == id)
            .ok_or(ProfileError::NotFound)?;
        if let Some(name) = &update.display_name {
            profile.display_name = validate_display_name(name)?;
        }
        if let Some(mode) = update.preferred_mode {
            profile.preferred_mode = mode;
        }
        if let Some(exposed) = update.agent_accessible {
            profile.agent_accessible = exposed;
        }
        if let Some(binding) = &update.binding {
            validate_binding(binding)?;
            profile.browser = binding.clone();
        }
        if profile.browser.product == Some(leveler_browser::BrowserProduct::Safari)
            && profile.preferred_mode == BrowserMode::Headless
        {
            return Err(rejected(
                "Safari automation supports headed mode only; headless is not supported",
            ));
        }
        Ok(profile.clone())
    })
}

pub fn set_default_environment(home: &LevelerHome, selector: &str) -> Result<(), ProfileError> {
    let selector = selector.trim();
    if selector.is_empty() {
        return Err(rejected(
            "default environment must be ephemeral or a profile id",
        ));
    }
    edit_document(home, |doc| {
        if selector == "ephemeral" {
            doc.settings.default_environment = "ephemeral".into();
        } else {
            let id = find_profile(doc, selector)?.id.clone();
            doc.settings.default_environment = id;
        }
        Ok(())
    })
}

pub fn set_ephemeral_mode(home: &LevelerHome, mode: BrowserMode) -> Result<(), ProfileError> {
    edit_document(home, |doc| {
        doc.settings.ephemeral_mode = mode;
        Ok(())
    })
}

pub fn remove_profile_config(
    home: &LevelerHome,
    selector: &str,
) -> Result<RemoveProfileOutcome, ProfileError> {
    edit_document(home, |doc| {
        let id = find_profile(doc, selector)?.id.clone();
        let Some(index) = doc.profiles.iter().position(|profile| profile.id == id) else {
            return Err(ProfileError::NotFound);
        };
        doc.profiles.remove(index);
        let mut default_cleared = false;
        if doc.settings.default_environment == id {
            doc.settings.default_environment = "ephemeral".into();
            default_cleared = true;
        }
        Ok(RemoveProfileOutcome {
            removed_id: id,
            default_cleared,
            data_preserved: true,
        })
    })
}

fn legacy_repository_name(home: &LevelerHome, project_key: &str) -> Option<String> {
    let marker = home
        .project_state_dir(project_key)
        .join(leveler_project::layout::REPOSITORY_OWNER_FILE);
    let owner = std::fs::read_to_string(marker).ok()?;
    let name = Path::new(owner.trim())
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())?;
    (!name.is_empty()).then_some(name)
}

pub fn enable_legacy_profile(
    home: &LevelerHome,
    project_key: &str,
    display_name: Option<&str>,
    binding: BrowserEnvironmentBinding,
    preferred_mode: BrowserMode,
    agent_accessible: bool,
) -> Result<StoredProfile, ProfileError> {
    validate_project_key(project_key)?;
    validate_binding(&binding)?;
    if binding.product == Some(leveler_browser::BrowserProduct::Safari)
        && preferred_mode == BrowserMode::Headless
    {
        return Err(rejected(
            "Safari automation supports headed mode only; headless is not supported",
        ));
    }
    let legacy = legacy_project_dir(home, project_key)?;
    if !legacy.is_dir() {
        return Err(rejected("legacy profile directory is unavailable"));
    }
    edit_document(home, |doc| {
        if let Some(existing) = doc.profiles.iter().find(|profile| {
            profile.kind == ProfileKind::Legacy
                && profile.legacy_project.as_deref() == Some(project_key)
        }) {
            return Err(rejected(format!(
                "legacy data is already enabled as environment `{}`",
                existing.display_name
            )));
        }
        let id = new_profile_id(&doc.profiles);
        let repository_name =
            legacy_repository_name(home, project_key).unwrap_or_else(|| project_key.to_string());
        let display_name = match display_name {
            Some(name) => validate_display_name(name)?,
            None => format!("Legacy {repository_name}"),
        };
        let profile = StoredProfile {
            id,
            display_name,
            kind: ProfileKind::Legacy,
            browser: binding.clone(),
            preferred_mode,
            agent_accessible,
            legacy_project: Some(project_key.to_string()),
            last_browser_version: None,
        };
        doc.profiles.push(profile.clone());
        Ok(profile)
    })
}

pub fn acquire_profile_lock(paths: &ProfilePaths) -> Result<std::fs::File, ProfileError> {
    if let Some(parent) = paths.lock.parent()
        && !parent.is_dir()
    {
        return Err(rejected("profile container is unavailable"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&paths.lock)
        .map_err(|_| rejected("profile lock could not be opened"))?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(file),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Err(
            ProfileError::Busy("another browser instance is using this environment".into()),
        ),
        Err(_) => Err(ProfileError::Io(
            "profile lock could not be acquired".into(),
        )),
    }
}

fn directory_size_no_follow(path: &Path, budget: &mut u64) -> u64 {
    if *budget == 0 {
        return 0;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        *budget = budget.saturating_sub(1);
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            break;
        }
        total += directory_size_no_follow(&entry.path(), budget);
    }
    total
}

fn delete_legacy_contents(legacy: &Path) -> Result<u64, ProfileError> {
    reject_symlink_path(legacy, "legacy profile directory")?;
    if !legacy.is_dir() {
        return Err(rejected("legacy profile directory is unavailable"));
    }
    let mut freed = 0u64;
    let entries =
        std::fs::read_dir(legacy).map_err(|_| rejected("legacy profile cannot be read"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "profile.lock" {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let size = if meta.is_dir() && !meta.file_type().is_symlink() {
            let mut budget = 500_000u64;
            directory_size_no_follow(&path, &mut budget)
        } else if meta.is_file() {
            meta.len()
        } else {
            0
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            remove_tree_without_following_symlinks(&path)
                .map_err(|_| rejected("legacy profile data could not be fully removed"))?;
        } else {
            std::fs::remove_file(&path)
                .map_err(|_| rejected("legacy profile data could not be removed"))?;
        }
        freed += size;
    }
    Ok(freed)
}

pub fn delete_profile_data(
    home: &LevelerHome,
    selector: &str,
    confirm: bool,
) -> Result<DeleteProfileDataOutcome, ProfileError> {
    if !confirm {
        return Err(ProfileError::ConfirmationRequired(
            "deleting browser environment data requires explicit confirmation".into(),
        ));
    }
    let document = load_document(home)?;
    let profile = match find_profile(&document, selector) {
        Ok(profile) => Some(profile.clone()),
        Err(ProfileError::NotFound) if validate_profile_id(selector.trim()).is_ok() => None,
        Err(error) => return Err(error),
    };
    let paths = match &profile {
        Some(profile) => profile_paths(home, profile)?,
        None => {
            // A removed configuration can still have managed data on disk;
            // locate it by validated id + ownership marker only.
            let id = selector.trim();
            let mut found = None;
            for (root, kind) in [
                (persistent_root(home), "persistent"),
                (temporary_root(home), "temporary"),
            ] {
                let container = root.join(id);
                if managed_profile_marker_matches(&container, id, kind) {
                    found = Some(ProfilePaths {
                        root,
                        data: container.join("data"),
                        lock: container.join("profile.lock"),
                        container,
                        marker_kind: Some(kind),
                    });
                    break;
                }
            }
            found.ok_or(ProfileError::NotFound)?
        }
    };
    if let Some(profile) = &profile {
        match profile.kind {
            ProfileKind::Persistent | ProfileKind::Temporary => {
                validate_managed_container(&paths, &profile.id, profile.kind.as_str())?;
            }
            ProfileKind::Legacy => {
                reject_symlink_path(&paths.data, "legacy profile directory")?;
            }
        }
    }
    let _lock = acquire_profile_lock(&paths)?;
    let freed_bytes = match (
        &profile.as_ref().map(|profile| profile.kind),
        paths.marker_kind,
    ) {
        (Some(ProfileKind::Legacy), _) => delete_legacy_contents(&paths.data)?,
        (_, Some(kind)) => {
            let mut budget = 500_000u64;
            let bytes = directory_size_no_follow(&paths.data, &mut budget);
            remove_managed_profile_data(&paths.root, &paths.container, kind)
                .map_err(ProfileError::Rejected)?;
            bytes
        }
        _ => return Err(rejected("profile data identity is not established")),
    };
    Ok(DeleteProfileDataOutcome {
        profile_id: profile
            .as_ref()
            .map(|profile| profile.id.clone())
            .unwrap_or_else(|| selector.trim().to_string()),
        freed_bytes,
        config_retained: true,
    })
}

// ── Lock / runtime status projection ───────────────────────────────────────

fn lock_owner_metadata(lock_path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(lock_path).ok()?;
    for line in text.lines() {
        if let Some(owner) = line.strip_prefix("owner=") {
            let clean: String = owner.chars().filter(|c| !c.is_control()).take(80).collect();
            let clean = clean.trim().to_string();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// True when another OS process currently holds the profile lock. Never
/// infers occupancy from mere lock-file existence.
fn lock_held_by_other_process(lock_path: &Path) -> Option<String> {
    if !lock_path.exists() {
        return None;
    }
    let options_for = |read_only: bool| {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        if !read_only {
            options.write(true);
        }
        options
    };
    let file = options_for(false)
        .open(lock_path)
        .or_else(|_| options_for(true).open(lock_path))
        .ok()?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            let _ = fs2::FileExt::unlock(&file);
            None
        }
        Err(_) => Some(lock_owner_metadata(lock_path).unwrap_or_else(|| "another process".into())),
    }
}

pub async fn view_profiles(
    home: &LevelerHome,
    ephemeral_root: PathBuf,
    legacy_profile_dir: PathBuf,
    browser: Option<&Browser>,
) -> Result<BrowserProfilesView, ProfileError> {
    let document = load_document(home)?;
    let built = build_host_config(home, &document, ephemeral_root, legacy_profile_dir);
    if let Some(browser) = browser {
        browser.set_host_config(built.config.clone());
    }
    let statuses: HashMap<String, BrowserEnvironmentStatus> = match browser {
        Some(browser) => browser
            .environment_statuses()
            .await
            .into_iter()
            .map(|status| (status.id.clone(), status))
            .collect(),
        None => HashMap::new(),
    };
    let issues_by_profile: HashMap<String, String> = built
        .issues
        .iter()
        .filter_map(|issue| {
            issue
                .profile_id
                .clone()
                .map(|id| (id, issue.message.clone()))
        })
        .collect();
    let mut profiles = Vec::new();
    for profile in &document.profiles {
        if let Some(message) = issues_by_profile.get(&profile.id) {
            profiles.push(BrowserProfileView {
                id: profile.id.clone(),
                display_name: profile.display_name.clone(),
                kind: profile.kind,
                preferred_mode: profile.preferred_mode,
                browser: profile.browser.clone(),
                agent_accessible: profile.agent_accessible,
                last_browser_version: profile.last_browser_version.clone(),
                state: "invalid".into(),
                owner: None,
                reason: Some(message.clone()),
                data_present: false,
            });
            continue;
        }
        let env = built.environments.get(&profile.id).cloned();
        let status = statuses.get(&profile.id);
        let (state, owner, reason) = match status {
            Some(status) => match status.state {
                BrowserInstanceState::Starting => {
                    ("starting".to_string(), status.owner.clone(), None)
                }
                BrowserInstanceState::Live => ("in_use".to_string(), status.owner.clone(), None),
                BrowserInstanceState::Disconnected => (
                    "disconnected".to_string(),
                    status.owner.clone(),
                    status.reason.clone(),
                ),
                BrowserInstanceState::Closing => {
                    ("closing".to_string(), status.owner.clone(), None)
                }
                BrowserInstanceState::Failed => {
                    ("unavailable".to_string(), None, status.reason.clone())
                }
                BrowserInstanceState::Closed => {
                    let lock_path = env.as_ref().map(|env| env.lock_path.clone());
                    match lock_path.as_deref().and_then(lock_held_by_other_process) {
                        Some(owner) => ("busy".to_string(), Some(owner), None),
                        None => ("closed".to_string(), None, None),
                    }
                }
            },
            None => {
                let lock_path = env.as_ref().map(|env| env.lock_path.clone());
                match lock_path.as_deref().and_then(lock_held_by_other_process) {
                    Some(owner) => ("busy".to_string(), Some(owner), None),
                    None => ("closed".to_string(), None, None),
                }
            }
        };
        let data_present = match produced_data_path(home, profile) {
            Ok(path) => path.is_dir() && dir_non_empty(&path),
            Err(_) => false,
        };
        profiles.push(BrowserProfileView {
            id: profile.id.clone(),
            display_name: profile.display_name.clone(),
            kind: profile.kind,
            preferred_mode: profile.preferred_mode,
            browser: profile.browser.clone(),
            agent_accessible: profile.agent_accessible,
            last_browser_version: profile.last_browser_version.clone(),
            state,
            owner,
            reason,
            data_present,
        });
    }
    Ok(BrowserProfilesView {
        default_environment: document.settings.default_environment.clone(),
        ephemeral_mode: document.settings.ephemeral_mode,
        profiles,
        legacy_candidates: legacy_candidates(home, &document),
        issues: built.issues,
    })
}

fn produced_data_path(
    home: &LevelerHome,
    profile: &StoredProfile,
) -> Result<PathBuf, ProfileError> {
    Ok(profile_paths(home, profile)?.data)
}

pub fn resolve_binding_for_selector(
    browser: &Browser,
    selector: &str,
) -> Result<BrowserEnvironmentBinding, ProfileError> {
    let selector = selector.trim();
    if selector.is_empty()
        || selector.len() > 160
        || selector.chars().any(char::is_control)
        || selector.contains('/')
        || selector.contains('\\')
        || selector.contains("..")
    {
        return Err(rejected(
            "browser selector must be a product id or host-provided candidate id, not a path",
        ));
    }
    browser.refresh_discovery();
    let report = browser.discovery_snapshot();
    let selection = BrowserSelection::parse(selector);
    let candidate = match selection {
        BrowserSelection::Product(product) => report
            .select_candidate(product)
            .map_err(|error| ProfileError::Rejected(error.to_string()))?,
        BrowserSelection::Candidate(id) => report
            .select_candidate_id(&id)
            .map_err(|error| ProfileError::Rejected(error.to_string()))?,
    };
    Ok(binding_from_candidate(&candidate))
}

/// Whether a data directory exists for a profile (used by UI detail only;
/// never used to infer login state).
pub fn profile_data_present(home: &LevelerHome, profile: &StoredProfile) -> bool {
    produced_data_path(home, profile)
        .map(|path| path.is_dir() && dir_non_empty(&path))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use leveler_browser::cleanup_managed_profile;

    fn fixture_home(label: &str) -> (PathBuf, LevelerHome) {
        let root = std::env::temp_dir().join(format!(
            "leveler-profiles-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        (root.clone(), LevelerHome::from_root(root))
    }

    fn chrome_binding() -> BrowserEnvironmentBinding {
        BrowserEnvironmentBinding {
            product: Some(leveler_browser::BrowserProduct::Chrome),
            family: "chrome".into(),
            channel: "stable".into(),
            candidate_id: None,
        }
    }

    #[test]
    fn create_update_remove_keeps_data_and_ids_stable() {
        let (root, home) = fixture_home("lifecycle");
        let created = create_profile(
            &home,
            ProfileCreateSpec {
                display_name: " Personal ".into(),
                binding: chrome_binding(),
                preferred_mode: BrowserMode::Headless,
                kind: ProfileKind::Persistent,
                agent_accessible: true,
            },
        )
        .unwrap();
        assert!(validate_profile_id(&created.id).is_ok());
        assert_eq!(created.display_name, "Personal");
        let container = persistent_root(&home).join(&created.id);
        assert!(managed_profile_marker_matches(
            &container,
            &created.id,
            "persistent"
        ));
        assert!(container.join("data").is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&container).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let renamed = update_profile(
            &home,
            &created.id,
            ProfileUpdate {
                display_name: Some("Personal Work".into()),
                preferred_mode: Some(BrowserMode::Headed),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(renamed.id, created.id);
        assert_eq!(renamed.display_name, "Personal Work");
        assert_eq!(renamed.preferred_mode, BrowserMode::Headed);
        // Data directory keeps its path across rename.
        assert_eq!(
            profile_paths(&home, &renamed).unwrap().data,
            container.join("data")
        );
        let removed = remove_profile_config(&home, "Personal Work").unwrap();
        assert_eq!(removed.removed_id, created.id);
        assert!(removed.data_preserved);
        assert!(container.join("data").is_dir());
        assert!(container.join("owner.json").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_environment_switches_and_clears_on_remove() {
        let (root, home) = fixture_home("default");
        let created = create_profile(
            &home,
            ProfileCreateSpec {
                display_name: "Business".into(),
                binding: chrome_binding(),
                preferred_mode: BrowserMode::Headless,
                kind: ProfileKind::Persistent,
                agent_accessible: true,
            },
        )
        .unwrap();
        set_default_environment(&home, &created.id).unwrap();
        assert_eq!(
            load_document(&home).unwrap().settings.default_environment,
            created.id
        );
        let removed = remove_profile_config(&home, &created.id).unwrap();
        assert!(removed.default_cleared);
        assert_eq!(
            load_document(&home).unwrap().settings.default_environment,
            "ephemeral"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_data_requires_confirmation_refuses_busy_and_preserves_other_profiles() {
        let (root, home) = fixture_home("delete");
        let first = create_profile(
            &home,
            ProfileCreateSpec {
                display_name: "Personal".into(),
                binding: chrome_binding(),
                preferred_mode: BrowserMode::Headless,
                kind: ProfileKind::Persistent,
                agent_accessible: true,
            },
        )
        .unwrap();
        let second = create_profile(
            &home,
            ProfileCreateSpec {
                display_name: "Business".into(),
                binding: chrome_binding(),
                preferred_mode: BrowserMode::Headless,
                kind: ProfileKind::Persistent,
                agent_accessible: true,
            },
        )
        .unwrap();
        let first_container = persistent_root(&home).join(&first.id);
        let second_container = persistent_root(&home).join(&second.id);
        std::fs::write(
            first_container.join("data").join("Cookies"),
            b"profile-data",
        )
        .unwrap();
        std::fs::write(second_container.join("data").join("Cookies"), b"keep-data").unwrap();

        assert!(matches!(
            delete_profile_data(&home, &first.id, false),
            Err(ProfileError::ConfirmationRequired(_))
        ));
        assert!(first_container.join("data").join("Cookies").is_file());

        let lock = acquire_profile_lock(&profile_paths(&home, &first).unwrap()).unwrap();
        assert!(matches!(
            delete_profile_data(&home, &first.id, true),
            Err(ProfileError::Busy(_))
        ));
        assert!(first_container.join("data").join("Cookies").is_file());
        drop(lock);

        let outcome = delete_profile_data(&home, &first.id, true).unwrap();
        assert!(outcome.freed_bytes >= 12);
        assert!(!first_container.join("data").exists());
        assert!(first_container.join("owner.json").is_file());
        assert!(second_container.join("data").join("Cookies").is_file());
        assert_eq!(first.id, load_document(&home).unwrap().profiles[0].id);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_ids_names_and_symlinks_are_refused() {
        let (root, home) = fixture_home("reject");
        for bad in ["", "  ", "a\u{0}b", "a\nb", "x".repeat(121).as_str()] {
            let result = create_profile(
                &home,
                ProfileCreateSpec {
                    display_name: bad.into(),
                    binding: chrome_binding(),
                    preferred_mode: BrowserMode::Headless,
                    kind: ProfileKind::Persistent,
                    agent_accessible: true,
                },
            );
            assert!(result.is_err(), "{bad:?}");
        }
        let bad_binding = BrowserEnvironmentBinding {
            product: Some(leveler_browser::BrowserProduct::Chrome),
            family: "chrome".into(),
            channel: "stable".into(),
            candidate_id: Some("../../x".into()),
        };
        assert!(validate_binding(&bad_binding).is_err());
        let created = create_profile(
            &home,
            ProfileCreateSpec {
                display_name: "Good".into(),
                binding: chrome_binding(),
                preferred_mode: BrowserMode::Headless,
                kind: ProfileKind::Persistent,
                agent_accessible: true,
            },
        )
        .unwrap();
        #[cfg(not(unix))]
        let _ = &created;
        #[cfg(unix)]
        let container = persistent_root(&home).join(&created.id);
        #[cfg(unix)]
        {
            let outside = root.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("keep"), b"keep").unwrap();
            let link = container.join("data-link");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(
                validate_managed_container(
                    &profile_paths(&home, &created).unwrap(),
                    &created.id,
                    "persistent"
                )
                .is_ok()
            );
            // Replacing the data dir with a symlink invalidates the profile.
            std::fs::remove_dir_all(container.join("data")).unwrap();
            std::os::unix::fs::symlink(&outside, container.join("data")).unwrap();
            assert!(validate_profile_environment(&home, &created).is_err());
            assert!(outside.join("keep").is_file());
            assert!(!cleanup_managed_profile(
                &persistent_root(&home),
                &container,
                &["persistent"]
            ));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_candidates_are_detected_but_never_adopted_automatically() {
        let (root, home) = fixture_home("legacy");
        let project = home.project_state_dir("-work-demo-0123456789abcdef");
        std::fs::create_dir_all(project.join("browser").join("profile")).unwrap();
        std::fs::write(
            project.join(leveler_project::layout::REPOSITORY_OWNER_FILE),
            b"/work/demo",
        )
        .unwrap();
        std::fs::write(
            project.join("browser").join("profile").join("Cookies"),
            b"legacy",
        )
        .unwrap();
        let document = load_document(&home).unwrap();
        let candidates = legacy_candidates(&home, &document);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].repository_name, "demo");
        assert!(candidates[0].adopted_profile_id.is_none());
        assert!(
            document.profiles.is_empty(),
            "legacy data must not auto-adopt"
        );
        let adopted = enable_legacy_profile(
            &home,
            &candidates[0].project_key,
            Some("Legacy Demo"),
            chrome_binding(),
            BrowserMode::Headless,
            true,
        )
        .unwrap();
        assert_eq!(adopted.kind, ProfileKind::Legacy);
        assert!(
            project
                .join("browser")
                .join("profile")
                .join("Cookies")
                .is_file()
        );
        let after = load_document(&home).unwrap();
        assert_eq!(
            legacy_candidates(&home, &after)[0]
                .adopted_profile_id
                .as_deref(),
            Some(adopted.id.as_str())
        );
        // Legacy data is untouched by merely enabling it.
        assert_eq!(
            std::fs::read(project.join("browser").join("profile").join("Cookies")).unwrap(),
            b"legacy"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_host_config_reports_invalid_profile_without_removing_data() {
        let (root, home) = fixture_home("build");
        let created = create_profile(
            &home,
            ProfileCreateSpec {
                display_name: "Personal".into(),
                binding: chrome_binding(),
                preferred_mode: BrowserMode::Headed,
                kind: ProfileKind::Persistent,
                agent_accessible: true,
            },
        )
        .unwrap();
        let doc = load_document(&home).unwrap();
        let built = build_host_config(&home, &doc, root.join("ephemeral"), root.join("legacy"));
        assert_eq!(built.config.environments.len(), 1);
        assert_eq!(built.config.environments[0].id, created.id);
        assert_eq!(built.config.environments[0].mode, BrowserMode::Headed);
        // Removing the ownership marker makes the environment invalid on
        // projection, but the browser data is left alone.
        let container = persistent_root(&home).join(&created.id);
        std::fs::write(container.join("owner.json"), b"{}").unwrap();
        std::fs::write(container.join("data").join("Cookies"), b"keep").unwrap();
        let built = build_host_config(&home, &doc, root.join("ephemeral"), root.join("legacy"));
        assert!(built.config.environments.is_empty());
        assert_eq!(built.issues.len(), 1);
        assert!(container.join("data").join("Cookies").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }
}
