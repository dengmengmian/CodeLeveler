//! Server configuration resolution and startup validation.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use leveler_client_protocol::PermissionProfile;
use leveler_core::{EnvSnapshot, LevelerHome};
use leveler_project::Layout;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
pub const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 25;
pub const LISTEN_ENV: &str = "LEVELER_SERVER_LISTEN";
pub const TOKEN_FILE_ENV: &str = "LEVELER_SERVER_TOKEN_FILE";
pub const SHUTDOWN_GRACE_ENV: &str = "LEVELER_SERVER_SHUTDOWN_GRACE_SECS";

pub const MAX_JSON_BODY_BYTES: usize = 1024 * 1024;
pub const MAX_ATTACHMENT_BYTES: u64 = leveler_media::MAX_IMAGE_BYTES;
pub const MAX_MULTIPART_BODY_BYTES: usize = 24 * 1024 * 1024;
pub const MAX_MULTIPART_OVERHEAD_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CONTENT_CHARS: usize = 100_000;
pub const MAX_NAME_BYTES: usize = 1024;
pub const MAX_ATTACHMENTS: usize = 16;
pub const SSE_KEEPALIVE_SECS: u64 = 15;
pub const REQUEST_TIMEOUT_SECS: u64 = 30;
pub const MAX_SSE_CONNECTIONS: usize = 64;

/// Raw values from `leveler server` CLI flags.
#[derive(Debug, Clone, Default)]
pub struct ServerOptions {
    pub listen: Option<String>,
    pub token_file: Option<PathBuf>,
    pub model: Option<String>,
    pub mode: Option<PermissionProfile>,
    pub allow_full_access: bool,
    pub auto_approve: bool,
    pub deny_network: bool,
    pub shutdown_grace_secs: Option<u64>,
    pub ready_file: Option<PathBuf>,
}

/// Validated server configuration. This does not imply the home lock or the
/// listeners were acquired — that happens during host startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub token_file: PathBuf,
    pub model: Option<String>,
    pub mode: Option<PermissionProfile>,
    pub allow_full_access: bool,
    pub auto_approve: bool,
    pub deny_network: bool,
    pub shutdown_grace: Duration,
    pub ready_file: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("LEVELER_HOME must be set explicitly for `leveler server` (no temp-dir fallback)")]
    HomeNotExplicit,
    #[error("LEVELER_HOME must be an absolute path")]
    HomeRelative,
    #[error("LEVELER_HOME must be a directory")]
    HomeNotDirectory,
    #[error("LEVELER_HOME does not match the layout's home")]
    HomeMismatch,
    #[error("`leveler server` requires a primary workspace (--repo or current directory)")]
    NoWorkspace,
    #[error("workspace is missing or not a directory: {0}")]
    WorkspaceNotDirectory(String),
    #[error("workspace must not be inside LEVELER_HOME")]
    WorkspaceInsideHome,
    #[error("LEVELER_HOME must not be inside the workspace")]
    HomeInsideWorkspace,
    #[error("invalid listen address `{0}`")]
    InvalidListen(String),
    #[error("listen port 0 is not allowed")]
    ListenPortZero,
    #[error("--token-file or LEVELER_SERVER_TOKEN_FILE is required")]
    MissingTokenFile,
    #[error("invalid shutdown grace seconds `{0}` (expected a non-negative integer)")]
    InvalidGrace(String),
}

impl ServerConfig {
    pub fn resolve(options: ServerOptions, env: &EnvSnapshot) -> Result<Self, ConfigError> {
        // Home syntax is validated here; filesystem creation is part of host
        // startup (`validate_explicit_home`).
        let explicit_home =
            LevelerHome::resolve_optional(env).ok_or(ConfigError::HomeNotExplicit)?;
        if explicit_home.root().as_os_str().is_empty() || !explicit_home.root().is_absolute() {
            return Err(ConfigError::HomeRelative);
        }

        let listen_raw = options
            .listen
            .clone()
            .or_else(|| env.var(LISTEN_ENV))
            .unwrap_or_else(|| DEFAULT_LISTEN.to_string());
        let listen: SocketAddr = listen_raw
            .parse()
            .map_err(|_| ConfigError::InvalidListen(listen_raw.clone()))?;
        if listen.port() == 0 {
            return Err(ConfigError::ListenPortZero);
        }

        let token_file = options
            .token_file
            .clone()
            .or_else(|| env.var_os(TOKEN_FILE_ENV).map(PathBuf::from))
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or(ConfigError::MissingTokenFile)?;

        let shutdown_grace = match options.shutdown_grace_secs {
            Some(secs) => Duration::from_secs(secs),
            None => match env.var(SHUTDOWN_GRACE_ENV) {
                Some(raw) => {
                    let secs = raw
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| ConfigError::InvalidGrace(raw.clone()))?;
                    Duration::from_secs(secs)
                }
                None => Duration::from_secs(DEFAULT_SHUTDOWN_GRACE_SECS),
            },
        };

        Ok(Self {
            listen,
            token_file,
            model: options.model,
            mode: options.mode,
            allow_full_access: options.allow_full_access,
            auto_approve: options.auto_approve,
            deny_network: options.deny_network,
            shutdown_grace,
            ready_file: options.ready_file,
        })
    }
}

/// Validate that the environment names an explicit, absolute home that exists
/// (or can be created) and is a directory.
pub fn validate_explicit_home(env: &EnvSnapshot) -> Result<LevelerHome, ConfigError> {
    let home = LevelerHome::resolve_optional(env).ok_or(ConfigError::HomeNotExplicit)?;
    let root = home.root();
    if root.as_os_str().is_empty() || !root.is_absolute() {
        return Err(ConfigError::HomeRelative);
    }
    match std::fs::symlink_metadata(root) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                return Err(ConfigError::HomeNotDirectory);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(root).map_err(|_| ConfigError::HomeNotDirectory)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
            }
        }
        Err(_) => return Err(ConfigError::HomeNotDirectory),
    }
    Ok(home)
}

/// Validate the bound primary workspace against the home.
pub fn validate_workspace(layout: &Layout) -> Result<PathBuf, ConfigError> {
    let workspace = layout.primary_workspace().ok_or(ConfigError::NoWorkspace)?;
    let metadata = std::fs::metadata(workspace)
        .map_err(|_| ConfigError::WorkspaceNotDirectory(workspace.display().to_string()))?;
    if !metadata.is_dir() {
        return Err(ConfigError::WorkspaceNotDirectory(
            workspace.display().to_string(),
        ));
    }
    let workspace = std::fs::canonicalize(workspace)
        .map_err(|_| ConfigError::WorkspaceNotDirectory(workspace.display().to_string()))?;
    let home = canonicalize_lenient(layout.home().root());
    if workspace == home || workspace.starts_with(&home) {
        return Err(ConfigError::WorkspaceInsideHome);
    }
    if home.starts_with(&workspace) {
        return Err(ConfigError::HomeInsideWorkspace);
    }
    Ok(workspace)
}

fn canonicalize_lenient(path: &Path) -> PathBuf {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canonical) = cursor.canonicalize() {
            let mut resolved = canonical;
            for name in missing.iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Resolve a token file path against the home's secrets directory.
pub fn resolve_token_path(raw: &Path, _home: &LevelerHome) -> PathBuf {
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(raw))
            .unwrap_or_else(|_| raw.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    const TEST_LEVELER_HOME: &str = r"C:\lvl-home";
    #[cfg(windows)]
    const TEST_TOKEN_FILE: &str = r"C:\lvl-home\secrets\t.json";
    #[cfg(not(windows))]
    const TEST_LEVELER_HOME: &str = "/tmp/lvl-home";
    #[cfg(not(windows))]
    const TEST_TOKEN_FILE: &str = "/tmp/lvl-home/secrets/t.json";

    fn env(pairs: &[(&str, &str)]) -> EnvSnapshot {
        let values: Vec<(std::ffi::OsString, std::ffi::OsString)> = pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        EnvSnapshot::new(values, std::env::temp_dir(), std::env::temp_dir())
    }

    #[test]
    fn listen_precedence_default_env_then_cli() {
        let base = env(&[
            ("LEVELER_HOME", TEST_LEVELER_HOME),
            ("LEVELER_SERVER_TOKEN_FILE", TEST_TOKEN_FILE),
        ]);
        let config = ServerConfig::resolve(ServerOptions::default(), &base).unwrap();
        assert_eq!(config.listen, "127.0.0.1:8787".parse().unwrap());
        assert_eq!(config.shutdown_grace, Duration::from_secs(25));

        let with_env = env(&[
            ("LEVELER_HOME", TEST_LEVELER_HOME),
            ("LEVELER_SERVER_TOKEN_FILE", TEST_TOKEN_FILE),
            ("LEVELER_SERVER_LISTEN", "0.0.0.0:9090"),
            ("LEVELER_SERVER_SHUTDOWN_GRACE_SECS", "40"),
        ]);
        let config = ServerConfig::resolve(ServerOptions::default(), &with_env).unwrap();
        assert_eq!(config.listen, "0.0.0.0:9090".parse().unwrap());
        assert_eq!(config.shutdown_grace, Duration::from_secs(40));

        let cli = ServerOptions {
            listen: Some("127.0.0.1:7001".into()),
            token_file: Some(PathBuf::from(TEST_TOKEN_FILE)),
            shutdown_grace_secs: Some(0),
            ..ServerOptions::default()
        };
        let config = ServerConfig::resolve(cli, &with_env).unwrap();
        assert_eq!(config.listen, "127.0.0.1:7001".parse().unwrap());
        assert_eq!(config.shutdown_grace, Duration::from_secs(0));
    }

    #[test]
    fn rejects_bad_listen_and_grace_and_missing_token_file() {
        let base = env(&[("LEVELER_HOME", TEST_LEVELER_HOME)]);
        let options = ServerOptions {
            token_file: Some(PathBuf::from(TEST_TOKEN_FILE)),
            ..ServerOptions::default()
        };
        let bad_listen = ServerOptions {
            listen: Some("not-an-addr".into()),
            ..options.clone()
        };
        assert_eq!(
            ServerConfig::resolve(bad_listen, &base).unwrap_err(),
            ConfigError::InvalidListen("not-an-addr".into())
        );
        let zero = ServerOptions {
            listen: Some("127.0.0.1:0".into()),
            ..options.clone()
        };
        assert_eq!(
            ServerConfig::resolve(zero, &base).unwrap_err(),
            ConfigError::ListenPortZero
        );
        let bad_grace = env(&[
            ("LEVELER_HOME", TEST_LEVELER_HOME),
            ("LEVELER_SERVER_TOKEN_FILE", TEST_TOKEN_FILE),
            ("LEVELER_SERVER_SHUTDOWN_GRACE_SECS", "soon"),
        ]);
        assert_eq!(
            ServerConfig::resolve(ServerOptions::default(), &bad_grace).unwrap_err(),
            ConfigError::InvalidGrace("soon".into())
        );
        assert_eq!(
            ServerConfig::resolve(ServerOptions::default(), &base).unwrap_err(),
            ConfigError::MissingTokenFile
        );
    }

    #[test]
    fn explicit_home_is_required_absolute_and_created() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = env(&[]);
        assert_eq!(
            validate_explicit_home(&missing).unwrap_err(),
            ConfigError::HomeNotExplicit
        );
        let relative = env(&[("LEVELER_HOME", "relative-home")]);
        assert_eq!(
            validate_explicit_home(&relative).unwrap_err(),
            ConfigError::HomeRelative
        );
        let home_path = tmp.path().join("home");
        let value = home_path.to_string_lossy().into_owned();
        let good = env(&[("LEVELER_HOME", &value)]);
        let home = validate_explicit_home(&good).unwrap();
        assert_eq!(home.root(), home_path.as_path());
        assert!(home_path.is_dir(), "validated home directory is created");
    }

    #[cfg(unix)]
    #[test]
    fn workspace_must_exist_and_must_not_overlap_home() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let home_path = tmp.path().join("home");
        let workspace = tmp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let value = home_path.to_string_lossy().into_owned();
        let home_env = env(&[("LEVELER_HOME", &value)]);
        validate_explicit_home(&home_env).unwrap();
        let layout = Layout::resolve_with_environment(workspace.clone(), None, &home_env);
        assert_eq!(
            validate_workspace(&layout).unwrap(),
            workspace.canonicalize().unwrap()
        );
        assert_eq!(
            std::fs::metadata(&home_path).unwrap().permissions().mode() & 0o777,
            0o700
        );

        // Workspace inside home is rejected.
        let inside = home_path.join("repo");
        std::fs::create_dir_all(&inside).unwrap();
        let layout = Layout::resolve_with_environment(inside, None, &home_env);
        assert_eq!(
            validate_workspace(&layout).unwrap_err(),
            ConfigError::WorkspaceInsideHome
        );

        // Home inside workspace is rejected.
        let outer = tmp.path().join("outer");
        std::fs::create_dir_all(&outer).unwrap();
        let nested_home = outer.join("data-home");
        let nested_value = nested_home.to_string_lossy().into_owned();
        let nested_env = env(&[("LEVELER_HOME", &nested_value)]);
        let layout = Layout::resolve_with_environment(outer, None, &nested_env);
        assert_eq!(
            validate_workspace(&layout).unwrap_err(),
            ConfigError::HomeInsideWorkspace
        );

        // Missing workspace is rejected.
        let missing_ws = tmp.path().join("missing-ws");
        let layout = Layout::resolve_with_environment(missing_ws, None, &home_env);
        assert!(matches!(
            validate_workspace(&layout),
            Err(ConfigError::WorkspaceNotDirectory(_))
        ));

        // No-workspace layout is rejected.
        let no_ws = Layout::no_workspace(LevelerHome::from_root(&home_path), None);
        assert_eq!(
            validate_workspace(&no_ws).unwrap_err(),
            ConfigError::NoWorkspace
        );
    }
}
