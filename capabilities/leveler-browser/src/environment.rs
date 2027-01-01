//! Host-supplied browser environments and their launch/runtime projections.
//!
//! The capability crate owns browser processes, sessions and tab identity. The
//! product Host owns profile configuration, data roots and user management;
//! it hands this crate validated environment descriptions. This module keeps
//! the shared vocabulary and the small, security-relevant filesystem helpers
//! that both sides use for managed temporary profiles.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{BrowserError, BrowserResult, BrowserSelection};

/// How the browser window is presented for one launch.
///
/// This is a launch attribute, never a hot switch: changing it requires a new
/// browser instance and loses page/tab memory (profile data is unaffected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserMode {
    Headless,
    Headed,
}

impl BrowserMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Headless => "headless",
            Self::Headed => "headed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "headless" => Some(Self::Headless),
            "headed" | "headful" => Some(Self::Headed),
            _ => None,
        }
    }
}

impl std::fmt::Display for BrowserMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What lifecycle owns an environment's data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserEnvironmentKind {
    /// A named environment whose browser-owned data persists until the user
    /// explicitly deletes it.
    Persistent,
    /// A user-created scratch environment whose data is discarded when closed.
    Temporary,
    /// A pre-R3 project profile at its original path. Never migrated or
    /// renamed; only referenced after an explicit user enable action.
    Legacy,
    /// A per-session temporary environment created by the runtime.
    Ephemeral,
}

impl BrowserEnvironmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Persistent => "persistent",
            Self::Temporary => "temporary",
            Self::Legacy => "legacy",
            Self::Ephemeral => "ephemeral",
        }
    }
}

/// Stable browser family/channel binding for a profile.
///
/// The binding never stores an absolute executable path: a normal upgrade or
/// reinstall resolves to the same family/channel candidate, and the protocol
/// is verified again on launch. Another family or channel is refused rather
/// than silently sharing a browser-owned data directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BrowserEnvironmentBinding {
    /// Built-in product id when the bound browser is one of the enumerated
    /// products; absent for open/custom candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<crate::BrowserProduct>,
    /// Stable family label (`chrome`, `chromium`, or `candidate`).
    pub family: String,
    /// Discovery channel (`stable`, `for-testing`, `beta`, `manual`, ...).
    pub channel: String,
    /// Candidate id for open candidates (not used as a filesystem path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,
}

/// One Host-validated environment handed to the browser capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEnvironment {
    /// Stable opaque id. Model input may only reference this id; it is never a
    /// filesystem path.
    pub id: String,
    pub display_name: String,
    pub kind: BrowserEnvironmentKind,
    /// Browser-owned user data directory, already validated by the Host.
    pub profile_dir: PathBuf,
    /// Exclusive lock file path; held across processes for the instance
    /// lifetime before any profile file is touched.
    pub lock_path: PathBuf,
    /// Launch mode for this environment.
    pub mode: BrowserMode,
    /// Binding to a browser family/channel; absent only for a brand-new
    /// ephemeral environment that has not launched yet.
    pub binding: Option<BrowserEnvironmentBinding>,
    /// Whether top-level agent sessions may select this environment by id.
    /// Child agents never inherit persistent-profile authorization.
    pub exposed_to_agents: bool,
    /// Last browser version observed for this profile, when recorded by the
    /// Host. A launch with a lower version is refused.
    pub last_version: Option<String>,
}

impl BrowserEnvironment {
    /// The default candidate selection implied by this environment's binding,
    /// when it names a built-in product.
    pub fn selection(&self) -> Option<BrowserSelection> {
        self.binding.as_ref().map(|binding| {
            if let Some(product) = binding.product {
                BrowserSelection::Product(product)
            } else {
                BrowserSelection::Candidate(
                    binding
                        .candidate_id
                        .clone()
                        .unwrap_or_else(|| binding.family.clone()),
                )
            }
        })
    }
}

/// What a new session uses when it selects no environment explicitly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserDefaultEnvironment {
    /// Per-session temporary profile (the zero-config default).
    Ephemeral,
    /// A configured persistent environment chosen by the user. Child agents
    /// still start with their own ephemeral environment.
    Persistent(String),
}

/// Host-supplied runtime configuration for multi-instance browser sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserHostConfig {
    /// Fixed root for managed ephemeral profiles.
    pub ephemeral_root: PathBuf,
    /// Default ephemeral launch mode.
    pub ephemeral_mode: BrowserMode,
    /// Default environment for new top-level sessions.
    pub default_environment: BrowserDefaultEnvironment,
    /// Configured persistent/temporary/legacy environments.
    pub environments: Vec<BrowserEnvironment>,
    /// Legacy project profile path (diagnostics only; never auto-opened).
    pub legacy_profile_dir: PathBuf,
    /// Directory where per-session environment selection facts are persisted.
    /// `None` keeps selections process-local (tests / embedded hosts).
    pub session_state_dir: Option<PathBuf>,
}

impl BrowserHostConfig {
    pub fn empty(ephemeral_root: PathBuf) -> Self {
        Self {
            ephemeral_root,
            ephemeral_mode: BrowserMode::Headless,
            default_environment: BrowserDefaultEnvironment::Ephemeral,
            environments: Vec::new(),
            legacy_profile_dir: PathBuf::new(),
            session_state_dir: None,
        }
    }
}

/// Runtime state of one environment's instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserInstanceState {
    /// No instance exists in this process.
    Closed,
    /// An instance is starting.
    Starting,
    /// A connected instance exists.
    Live,
    /// The protocol connection dropped while the entry is still held for its
    /// session; the next explicit navigate replaces it.
    Disconnected,
    /// The instance is shutting down.
    Closing,
    /// The last launch attempt failed. No process is left behind.
    Failed,
}

/// One environment's runtime projection, free of filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserEnvironmentStatus {
    pub id: String,
    pub display_name: String,
    pub kind: BrowserEnvironmentKind,
    pub mode: BrowserMode,
    /// Sanitized owner label (`session <short>` / `manual`), never a path or
    /// secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub state: BrowserInstanceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<crate::BrowserProduct>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Model-visible label for the environment an operation used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserEnvironmentRef {
    pub id: String,
    pub display_name: String,
    pub kind: BrowserEnvironmentKind,
    pub mode: BrowserMode,
}

impl std::fmt::Display for BrowserEnvironmentRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({} · {} · {})",
            self.display_name,
            self.id,
            self.kind.as_str(),
            self.mode.as_str()
        )
    }
}

/// Derive the stable family/channel binding for a discovered candidate.
pub fn binding_from_candidate(candidate: &crate::BrowserCandidate) -> BrowserEnvironmentBinding {
    if let Some(product) = candidate.product {
        BrowserEnvironmentBinding {
            product: Some(product),
            family: product.as_str().to_string(),
            channel: candidate.channel.clone(),
            candidate_id: None,
        }
    } else {
        BrowserEnvironmentBinding {
            product: None,
            family: "candidate".into(),
            channel: candidate.channel.clone(),
            candidate_id: Some(candidate.id.clone()),
        }
    }
}

/// Model-supplied environment tokens are opaque stable ids, never paths.
pub fn environment_id_valid(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 80
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains("..")
        && !raw.chars().any(char::is_control)
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Child agent browser scopes are `parent:agent:<id>` (the executor stamps
/// them). Persistent-profile authorization is not inherited by children.
pub fn is_child_scope(session: &str) -> bool {
    session.contains(":agent:")
}

/// Marker written into managed profile containers. It carries no credentials,
/// cookies or page data; it proves Leveler ownership for safe cleanup.
const OWNER_MARKER: &str = "owner.json";
const EPHEMERAL_MARKER_FORMAT: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct EphemeralMarker {
    format: u32,
    managed_by: String,
    kind: String,
    id: String,
}

fn reject_symlink(path: &Path, what: &str) -> BrowserResult<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(BrowserError::ProfileUnavailable(
            format!("{what} must not be a symbolic link"),
        )),
        Ok(metadata) if !metadata.is_dir() => Err(BrowserError::ProfileUnavailable(format!(
            "{what} is not a directory"
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(BrowserError::ProfileUnavailable(format!(
            "inspect {what}: {error}"
        ))),
    }
}

fn restrict_dir(path: &Path) -> BrowserResult<()> {
    leveler_core::private_fs::restrict_dir(path)
        .map_err(|error| BrowserError::ProfileUnavailable(format!("restrict directory: {error}")))
}

fn restrict_file(path: &Path) -> BrowserResult<()> {
    leveler_core::private_fs::restrict_file(path)
        .map_err(|error| BrowserError::ProfileUnavailable(format!("restrict file: {error}")))
}

/// Create a managed environment container and its ownership marker with
/// owner-only permissions. `kind` is `ephemeral`, `temporary`, `persistent` or
/// `legacy`; the marker never contains credentials or page data.
pub fn create_managed_profile(
    root: &Path,
    id: &str,
    kind: &str,
) -> BrowserResult<(PathBuf, PathBuf)> {
    if !environment_id_valid(id)
        || id.contains('.')
        || !matches!(kind, "ephemeral" | "temporary" | "persistent" | "legacy")
    {
        return Err(BrowserError::ProfileUnavailable(
            "managed profile id or kind is invalid".into(),
        ));
    }
    std::fs::create_dir_all(root).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("create profile root: {error}"))
    })?;
    reject_symlink(root, "profile root")?;
    let root = std::fs::canonicalize(root).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("resolve profile root: {error}"))
    })?;
    let container = root.join(id);
    reject_symlink(&container, "profile container")?;
    std::fs::create_dir_all(&container).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("create profile container: {error}"))
    })?;
    reject_symlink(&container, "profile container")?;
    restrict_dir(&container)?;
    let data = container.join("data");
    reject_symlink(&data, "profile data")?;
    std::fs::create_dir_all(&data).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("create profile data: {error}"))
    })?;
    reject_symlink(&data, "profile data")?;
    restrict_dir(&root)?;
    restrict_dir(&container)?;
    restrict_dir(&data)?;
    let marker_path = container.join(OWNER_MARKER);
    let marker = serde_json::to_vec_pretty(&EphemeralMarker {
        format: EPHEMERAL_MARKER_FORMAT,
        managed_by: "leveler".into(),
        kind: kind.to_string(),
        id: id.to_string(),
    })
    .map_err(|error| BrowserError::ProfileUnavailable(format!("encode owner marker: {error}")))?;
    let staged = container.join(format!(
        ".{OWNER_MARKER}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&staged, &marker).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("write owner marker: {error}"))
    })?;
    restrict_file(&staged)?;
    std::fs::rename(&staged, &marker_path).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("publish owner marker: {error}"))
    })?;
    Ok((data, container.join("profile.lock")))
}

/// Create a managed ephemeral environment container and its marker. Returns
/// the data directory and lock file path.
pub fn create_ephemeral_profile(root: &Path, id: &str) -> BrowserResult<(PathBuf, PathBuf)> {
    create_managed_profile(root, id, "ephemeral")
}

fn profile_marker_info(container: &Path) -> Option<EphemeralMarker> {
    let marker = container.join(OWNER_MARKER);
    let metadata = std::fs::symlink_metadata(&marker).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let bytes = std::fs::read(&marker).ok()?;
    let parsed: EphemeralMarker = serde_json::from_slice(&bytes).ok()?;
    (parsed.format == EPHEMERAL_MARKER_FORMAT && parsed.managed_by == "leveler").then_some(parsed)
}

/// Whether a container carries a valid Leveler marker for this id and kind.
pub fn managed_profile_marker_matches(container: &Path, id: &str, kind: &str) -> bool {
    profile_marker_info(container).is_some_and(|marker| marker.id == id && marker.kind == kind)
}

fn lock_is_free(container: &Path) -> bool {
    let lock_path = container.join("profile.lock");
    if !lock_path.exists() {
        return true;
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                let _ = fs2::FileExt::unlock(&file);
                true
            }
            Err(_) => false,
        },
        Err(_) => false,
    }
}

/// Remove one managed directory of an allowed kind, only when its marker
/// proves Leveler ownership and no live OS lock holds it. The container must
/// be a real directory directly under a real root; symlinks are never
/// followed.
pub fn cleanup_managed_profile(root: &Path, container: &Path, kinds: &[&str]) -> bool {
    let Ok(root_canonical) = std::fs::canonicalize(root) else {
        return false;
    };
    let Ok(metadata) = std::fs::symlink_metadata(container) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return false;
    }
    if container
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .as_deref()
        != Some(root_canonical.as_path())
    {
        return false;
    }
    let Some(id) = container.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !environment_id_valid(id) || id.contains('.') {
        return false;
    }
    // Sweeping/cleanup is only allowed for managed scratch data. Persistent
    // and legacy profiles are never removed by cleanup helpers.
    if kinds
        .iter()
        .any(|kind| !matches!(*kind, "ephemeral" | "temporary"))
    {
        return false;
    }
    let Some(marker) = profile_marker_info(container) else {
        return false;
    };
    if marker.id != id || !kinds.contains(&marker.kind.as_str()) {
        return false;
    }
    let data = container.join("data");
    if let Ok(data_meta) = std::fs::symlink_metadata(&data)
        && (data_meta.file_type().is_symlink() || !data_meta.is_dir())
    {
        return false;
    }
    if !lock_is_free(container) {
        return false;
    }
    remove_tree_without_following_symlinks(container).is_ok()
}

/// Remove one managed ephemeral directory.
pub fn cleanup_ephemeral_profile(root: &Path, container: &Path) -> bool {
    cleanup_managed_profile(root, container, &["ephemeral"])
}

/// Remove one managed temporary profile container (user-created scratch).
pub fn cleanup_temporary_profile(container: &Path) -> bool {
    let Some(root) = container.parent() else {
        return false;
    };
    cleanup_managed_profile(root, container, &["temporary"])
}

/// Remove tree contents without ever following a symbolic link. Returns an
/// error if the root itself is a symlink.
pub fn remove_tree_without_following_symlinks(root: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(root)?;
    if metadata.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to remove a symbolic link as a directory",
        ));
    }
    if !metadata.is_dir() {
        return std::fs::remove_file(root);
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let kind = std::fs::symlink_metadata(&path)?;
        if kind.file_type().is_dir() && !kind.file_type().is_symlink() {
            remove_tree_without_following_symlinks(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    std::fs::remove_dir(root)
}

/// Remove only the browser-owned `data` directory of a managed profile,
/// keeping the container marker and configuration. The caller must hold the
/// profile lock. Symlinks are never followed.
pub fn remove_managed_profile_data(
    root: &Path,
    container: &Path,
    kind: &str,
) -> Result<(), String> {
    let Some(id) = container.file_name().and_then(|n| n.to_str()) else {
        return Err("profile container has no valid id".into());
    };
    if !managed_profile_marker_matches(container, id, kind) {
        return Err("profile container ownership marker does not match".into());
    }
    let Ok(root_canonical) = std::fs::canonicalize(root) else {
        return Err("profile root is unavailable".into());
    };
    let Ok(meta) = std::fs::symlink_metadata(container) else {
        return Err("profile container is unavailable".into());
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("profile container is not a real directory".into());
    }
    if container
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .as_deref()
        != Some(root_canonical.as_path())
    {
        return Err("profile container is outside the managed root".into());
    }
    let data = container.join("data");
    match std::fs::symlink_metadata(&data) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err("profile data path is not a real directory".into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("profile data path cannot be inspected".into()),
    }
    let quarantine = container.join(format!(
        ".data.deleting.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::rename(&data, &quarantine)
        .map_err(|_| "profile data could not be staged for removal".to_string())?;
    match remove_tree_without_following_symlinks(&quarantine) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = std::fs::rename(&quarantine, &data);
            Err("profile data could not be fully removed".into())
        }
    }
}

/// Best-effort startup sweep of stale managed ephemeral profiles. Only marked
/// containers directly under this root that are not locked by a live instance
/// are removed; everything else is left untouched.
pub fn cleanup_stale_ephemeral(root: &Path) -> usize {
    cleanup_stale_managed(root, &["ephemeral"])
}

/// Best-effort startup sweep for managed containers under `root`, restricted
/// to the given marker kinds. Only unlocked, marked direct children are
/// removed; everything else is left untouched.
pub fn cleanup_stale_managed(root: &Path, kinds: &[&str]) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if cleanup_managed_profile(root, &path, kinds) {
            removed += 1;
        }
    }
    removed
}

/// Verify a launch profile directory exists, is a real directory (not a
/// symlink) and is owner-only on Unix. Missing directories are created with
/// owner-only permissions for managed profiles.
pub fn prepare_profile_dir(profile_dir: &Path) -> BrowserResult<()> {
    if let Some(parent) = profile_dir.parent() {
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(BrowserError::ProfileUnavailable(
                "profile parent must not be a symbolic link".into(),
            ));
        }
        std::fs::create_dir_all(parent).map_err(|error| {
            BrowserError::ProfileUnavailable(format!("create profile parent: {error}"))
        })?;
    }
    reject_symlink(profile_dir, "profile directory")?;
    std::fs::create_dir_all(profile_dir).map_err(|error| {
        BrowserError::ProfileUnavailable(format!("create profile dir: {error}"))
    })?;
    reject_symlink(profile_dir, "profile directory")?;
    restrict_dir(profile_dir)?;
    Ok(())
}

/// Compare dotted numeric browser versions (e.g. `159.0.8154.112`). Non
/// numeric or missing versions return `None`, which callers treat as
/// incomparable rather than guessing.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let parse = |raw: &str| -> Option<Vec<u64>> {
        let core = raw
            .split_whitespace()
            .next()?
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .ok()
            })
            .collect::<Option<Vec<_>>>()?;
        (!core.is_empty()).then_some(core)
    };
    let (a, b) = (parse(a)?, parse(b)?);
    let len = a.len().max(b.len());
    for index in 0..len {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        match left.cmp(&right) {
            std::cmp::Ordering::Equal => continue,
            order => return Some(order),
        }
    }
    Some(std::cmp::Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_ids_reject_paths_and_controls() {
        for ok in ["prof_ab12", "legacy-main", "tmp-1"] {
            assert!(environment_id_valid(ok), "{ok}");
        }
        for bad in ["", "../x", "a/b", "a\\b", "a\u{0}b", "a\nb", "a..b"] {
            assert!(!environment_id_valid(bad), "{bad:?}");
        }
    }

    #[test]
    fn child_scopes_are_detected_from_the_executor_identity_shape() {
        assert!(!is_child_scope("session-1"));
        assert!(is_child_scope("session-1:agent:child-2"));
    }

    #[test]
    fn version_comparison_handles_upgrade_downgrade_and_equal() {
        assert_eq!(
            compare_versions("160.0.1.2", "159.9.9.9"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_versions("159.0.8154.112", "159.0.8154.112"),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(
            compare_versions("158.0.1", "159.0.1"),
            Some(std::cmp::Ordering::Less)
        );
        assert_eq!(compare_versions("unknown", "159"), None);
    }

    fn temp_root(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "leveler-env-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ephemeral_marker_and_lock_protect_cleanup() {
        let tmp = temp_root("marker");
        let root = tmp.join("ephemeral");
        let id = "tmp_2f1a";
        let (data, _lock) = create_ephemeral_profile(&root, id).unwrap();
        let container = root.join(id);
        assert!(data.is_dir());
        assert!(container.join("owner.json").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&container).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        // Held lock blocks cleanup.
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(container.join("profile.lock"))
            .unwrap();
        fs2::FileExt::lock_exclusive(&lock_file).unwrap();
        assert!(!cleanup_ephemeral_profile(&root, &container));
        assert!(container.exists());
        fs2::FileExt::unlock(&lock_file).unwrap();
        drop(lock_file);
        assert!(cleanup_ephemeral_profile(&root, &container));
        assert!(!container.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cleanup_refuses_unmarked_and_symlinked_directories() {
        let tmp = temp_root("refuse");
        let root = tmp.join("ephemeral");
        std::fs::create_dir_all(&root).unwrap();
        let unknown = root.join("tmp_unknown");
        std::fs::create_dir_all(&unknown).unwrap();
        std::fs::write(unknown.join("user-file"), b"keep").unwrap();
        assert!(!cleanup_ephemeral_profile(&root, &unknown));
        assert!(unknown.join("user-file").is_file());

        let target = tmp.join("outside");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep"), b"keep").unwrap();
        #[cfg(unix)]
        let link = root.join("tmp_link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(unix)]
        assert!(!cleanup_ephemeral_profile(&root, &link));
        #[cfg(unix)]
        assert!(target.join("keep").is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
