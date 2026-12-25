//! Authoritative inspection of MindSpace initialization without enabling the
//! backend or mutating user data. The projection separates "not created yet"
//! from "created but disabled", "partially created", and "unusable/invalid".

use leveler_client_protocol::UiMindSpaceInitializationState;
use leveler_mindspace::{MindSpaceConfig, StateStore};

use super::MindSpaceRuntime;

/// Projected result of inspecting the configured (or default) paths.
#[derive(Debug, Clone)]
pub(super) struct InitializationInspection {
    pub state: UiMindSpaceInitializationState,
    pub vault_path: Option<String>,
    pub state_path: Option<String>,
    pub space_id: Option<String>,
    pub space_name: Option<String>,
    pub error: Option<String>,
    pub error_code: Option<&'static str>,
    /// Effective validated config when the paths are structurally valid.
    pub config: Option<MindSpaceConfig>,
}

impl InitializationInspection {
    fn new(
        state: UiMindSpaceInitializationState,
        vault_path: Option<String>,
        state_path: Option<String>,
    ) -> Self {
        Self {
            state,
            vault_path,
            state_path,
            space_id: None,
            space_name: None,
            error: None,
            error_code: None,
            config: None,
        }
    }

    fn invalid(mut self, code: &'static str, error: impl Into<String>) -> Self {
        self.state = UiMindSpaceInitializationState::InvalidOrInaccessible;
        self.error_code = Some(code);
        self.error = Some(error.into());
        self
    }
}

fn dir_entries(path: &std::path::Path) -> Result<Option<Vec<std::ffi::OsString>>, std::io::Error> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("not a directory: {}", path.display()),
            ))
        }
        Ok(_) => {
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(path)? {
                entries.push(entry?.file_name());
            }
            Ok(Some(entries))
        }
    }
}

fn vault_looks_initialized(path: &std::path::Path) -> Result<bool, std::io::Error> {
    let Some(entries) = dir_entries(path)? else {
        return Ok(false);
    };
    let names: Vec<String> = entries
        .iter()
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    Ok(names.iter().any(|name| {
        matches!(
            name.as_str(),
            "Home.md"
                | "首页.md"
                | ".mindspace"
                | "00-Inbox"
                | "01-Projects"
                | "02-Areas"
                | "03-Knowledge"
                | "04-Resources"
                | "05-Navigation"
                | "90-Templates"
                | "00-收件箱"
                | "01-项目"
                | "02-领域"
                | "03-知识"
                | "04-资源"
                | "05-导航"
                | "90-模板"
        )
    }))
}

fn path_code(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
        std::io::ErrorKind::NotFound => "INVALID_PATH",
        _ => "IO_ERROR",
    }
}

fn canonical_compare(path: &std::path::Path) -> String {
    dunce::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

impl MindSpaceRuntime {
    /// Inspect the effective configured (or default) paths without modifying
    /// the Vault, State, workspace binding, or `[mindspace].enabled`.
    pub(super) fn inspect_initialization(&self) -> InitializationInspection {
        let settings = self.settings();
        let mut effective = settings.clone();
        self.setup_defaults(&mut effective);
        let vault_display = effective
            .vault_path
            .as_ref()
            .and_then(|path| self.resolve_config_path(Some(path), "vault_path").ok())
            .map(|path| path.to_string_lossy().into_owned());
        let state_display = effective
            .state_path
            .as_ref()
            .and_then(|path| self.resolve_config_path(Some(path), "state_path").ok())
            .map(|path| path.to_string_lossy().into_owned());
        let vault_display_fallback = effective
            .vault_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let state_display_fallback = effective
            .state_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let mut inspection = InitializationInspection::new(
            UiMindSpaceInitializationState::Uninitialized,
            vault_display.clone().or(vault_display_fallback),
            state_display.clone().or(state_display_fallback),
        );
        let config = match self.resolved_config(&effective) {
            Ok(config) => config,
            Err(error) => return inspection.invalid("CONFIGURATION", error),
        };
        inspection.vault_path = Some(config.vault_path.to_string_lossy().into_owned());
        inspection.state_path = Some(config.state_path.to_string_lossy().into_owned());

        // A state directory with content but no state.sqlite (or a Vault with
        // a partial MindSpace layout and no state) is a partial initialization,
        // not permission to recreate over it.
        let state_entries = match dir_entries(&config.state_path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
                return inspection.invalid(
                    "INVALID_PATH",
                    format!(
                        "state path is not a directory: {}",
                        config.state_path.display()
                    ),
                );
            }
            Err(error) => {
                return inspection.invalid(
                    path_code(&error),
                    format!("cannot read state directory: {error}"),
                );
            }
        };
        let vault_entries = match dir_entries(&config.vault_path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
                return inspection.invalid(
                    "INVALID_PATH",
                    format!(
                        "vault path is not a directory: {}",
                        config.vault_path.display()
                    ),
                );
            }
            Err(error) => {
                return inspection.invalid(
                    path_code(&error),
                    format!("cannot read vault directory: {error}"),
                );
            }
        };
        let state_db = config.state_db_path();
        let db_meta = match std::fs::symlink_metadata(&state_db) {
            Ok(meta) => Some(meta),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return inspection.invalid(
                    path_code(&error),
                    format!("cannot inspect state database: {error}"),
                );
            }
        };
        if db_meta.is_none() {
            let state_nonempty = state_entries
                .as_ref()
                .is_some_and(|entries| !entries.is_empty());
            let vault_partial = match vault_looks_initialized(&config.vault_path) {
                Ok(value) => {
                    value
                        && vault_entries
                            .as_ref()
                            .is_some_and(|entries| !entries.is_empty())
                }
                Err(error) => {
                    return inspection.invalid(
                        path_code(&error),
                        format!("cannot read vault directory: {error}"),
                    );
                }
            };
            if state_nonempty || vault_partial {
                inspection.state = UiMindSpaceInitializationState::InitializationIncomplete;
                inspection.error_code = Some("STATE_INCOMPLETE");
                inspection.error = Some(format!(
                    "state directory {} has residual initialization data without state.sqlite",
                    config.state_path.display()
                ));
            }
            inspection.config = Some(config);
            return inspection;
        }
        let db_meta = db_meta.expect("checked above");
        if db_meta.file_type().is_symlink() || !db_meta.is_file() {
            return inspection.invalid(
                "STATE_UNAVAILABLE",
                format!("state.sqlite is not a regular file: {}", state_db.display()),
            );
        }
        let store = match StateStore::inspect_existing(&state_db) {
            Ok(store) => store,
            Err(error) => {
                let code = match &error {
                    leveler_mindspace::MindSpaceError::Io { source, .. } => path_code(source),
                    _ => "STATE_UNAVAILABLE",
                };
                return inspection.invalid(code, format!("MindSpace state unavailable: {error}"));
            }
        };
        let spaces = match store.list_spaces() {
            Ok(spaces) => spaces,
            Err(error) => {
                return inspection.invalid(
                    "STATE_UNAVAILABLE",
                    format!("MindSpace state unavailable: {error}"),
                );
            }
        };
        if spaces.is_empty() {
            inspection.state = UiMindSpaceInitializationState::InitializationIncomplete;
            inspection.error_code = Some("STATE_INCOMPLETE");
            inspection.error = Some("state database contains no initialized Space".to_owned());
            inspection.config = Some(config);
            return inspection;
        }
        let workspace_binding = match store.find_space_by_workspace(&self.workspace_key()) {
            Ok(space) => space,
            Err(error) => {
                return inspection.invalid(
                    "STATE_UNAVAILABLE",
                    format!("MindSpace workspace binding unavailable: {error}"),
                );
            }
        };
        let selected = match (workspace_binding, settings.space_id.as_deref()) {
            (Some(bound), Some(requested)) if bound.space_id != requested => {
                return inspection.invalid(
                    "SPACE_MISMATCH",
                    format!(
                        "workspace is bound to Space {}, but [mindspace].space_id requests {requested}",
                        bound.space_id
                    ),
                );
            }
            (Some(bound), _) => Some(bound),
            (None, Some(requested)) => {
                match spaces.iter().find(|space| space.space_id == requested) {
                    Some(space) => Some(space.clone()),
                    None => {
                        return inspection.invalid(
                            "SPACE_NOT_FOUND",
                            format!("configured Space {requested} does not exist in state"),
                        );
                    }
                }
            }
            (None, None) if spaces.len() == 1 => Some(spaces[0].clone()),
            (None, None) => {
                return inspection.invalid(
                    "SPACE_AMBIGUOUS",
                    "multiple Spaces exist and no configured space_id or workspace binding selects one"
                        .to_owned(),
                );
            }
        };
        let Some(space) = selected else {
            return inspection.invalid("SPACE_NOT_FOUND", "no usable Space was resolved");
        };
        inspection.space_id = Some(space.space_id.clone());
        inspection.space_name = Some(space.name.clone());
        let vault_meta = match std::fs::symlink_metadata(&config.vault_path) {
            Ok(meta) => meta,
            Err(error) => {
                let code = if error.kind() == std::io::ErrorKind::NotFound {
                    "VAULT_MISSING"
                } else {
                    path_code(&error)
                };
                return inspection.invalid(
                    code,
                    format!(
                        "MindSpace Vault is unavailable at {}: {error}",
                        config.vault_path.display()
                    ),
                );
            }
        };
        if vault_meta.file_type().is_symlink() || !vault_meta.is_dir() {
            return inspection.invalid(
                "VAULT_MISSING",
                format!(
                    "MindSpace Vault is not a directory at {}",
                    config.vault_path.display()
                ),
            );
        }
        if canonical_compare(&config.vault_path)
            != canonical_compare(std::path::Path::new(&space.vault_path))
        {
            return inspection.invalid(
                "SPACE_MISMATCH",
                format!(
                    "configured Vault {} does not match Space {} Vault {}",
                    config.vault_path.display(),
                    space.space_id,
                    space.vault_path
                ),
            );
        }
        inspection.state = if settings.enabled {
            UiMindSpaceInitializationState::InitializedEnabled
        } else {
            UiMindSpaceInitializationState::InitializedDisabled
        };
        inspection.config = Some(config);
        inspection
    }
}
