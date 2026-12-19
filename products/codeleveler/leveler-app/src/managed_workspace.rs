//! The session owns a stable execution directory without acquiring project
//! identity, configuration, or the project's execution host.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use leveler_core::SessionId;
use leveler_execution::Workspace;

use crate::{AppError, Application};

pub(crate) fn plan_workspace(
    base: &str,
    private_home: &Path,
) -> Result<(SessionId, String), AppError> {
    let base = Path::new(base);
    if !base.is_absolute() || base.file_name().is_none() {
        return Err(AppError::UnsupportedCombination(
            "The managed workspace base must be an absolute directory path.".into(),
        ));
    }
    let resolved = planned_directory(base).map_err(|error| workspace_error(base, error))?;
    let private_home =
        planned_directory(private_home).unwrap_or_else(|_| private_home.to_path_buf());
    if resolved.starts_with(&private_home) {
        return Err(AppError::UnsupportedCombination(
            "The managed workspace base must be outside Leveler's application data.".into(),
        ));
    }
    let session = SessionId::generate();
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let path = resolved.join(date).join(format!("chat-{session}"));
    if private_home.starts_with(&path) {
        return Err(AppError::UnsupportedCombination(
            "The managed workspace must not contain Leveler's application data.".into(),
        ));
    }
    let path = path.to_str().ok_or_else(|| {
        AppError::UnsupportedCombination("The managed workspace path must be valid UTF-8.".into())
    })?;
    Ok((session, path.to_string()))
}

/// Resolve the existing prefix without allocating user-visible directories.
fn planned_directory(path: &Path) -> io::Result<PathBuf> {
    for ancestor in path.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(prefix) if prefix.is_dir() => {
                let suffix = path
                    .strip_prefix(ancestor)
                    .expect("an ancestor is a path prefix");
                if suffix
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
                {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                return Ok(prefix.join(suffix));
            }
            Ok(_) => return Err(io::ErrorKind::NotADirectory.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

fn workspace_error(path: &Path, source: io::Error) -> AppError {
    AppError::Io {
        path: path.display().to_string(),
        source,
    }
}

fn same_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || fs::canonicalize(path)? != path {
        return Err(io::Error::other("managed workspace path has changed"));
    }
    Ok(())
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    same_directory(path)
}

fn owner_marker(root: &Path, id: &SessionId) -> PathBuf {
    root.join(format!(".leveler-workspace-{id}"))
}

/// Check a durable managed-workspace binding before reading user files.
pub fn verify_managed_workspace(root: &Path, id: &SessionId) -> io::Result<()> {
    let valid_id = !id.as_str().is_empty()
        && id
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !valid_id || root.file_name().and_then(|name| name.to_str()) != Some(&format!("chat-{id}")) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid managed workspace identity",
        ));
    }
    same_directory(root)?;
    if !fs::symlink_metadata(owner_marker(root, id))?.is_file() {
        return Err(io::Error::other(
            "managed workspace owner marker is not a regular file",
        ));
    }
    Ok(())
}

pub(crate) async fn ready_path(
    db: &leveler_storage::Database,
    id: &SessionId,
) -> Result<Option<String>, leveler_storage::StorageError> {
    Ok(db
        .session_execution_workspace(id)
        .await?
        .and_then(|(path, ready)| {
            (ready && verify_managed_workspace(Path::new(&path), id).is_ok()).then_some(path)
        }))
}

fn provision_directory(root: &Path, id: &SessionId) -> io::Result<()> {
    let mut missing = Vec::new();
    for directory in root.ancestors() {
        match same_directory(directory) {
            Ok(()) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(directory),
            Err(error) => return Err(error),
        }
    }
    for directory in missing.into_iter().rev() {
        ensure_directory(directory)?;
    }
    let marker = owner_marker(root, id);
    if let Err(error) = verify_managed_workspace(root, id) {
        if error.kind() != io::ErrorKind::NotFound || fs::read_dir(root)?.next().is_some() {
            return Err(error);
        }
        // The random session path can survive an interrupted mkdir. Only an
        // empty directory with that path may receive its first owner marker.
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker)?;
    }
    ensure_directory(&root.join("outputs"))?;
    Ok(())
}

impl Application {
    /// Prepare the directory at the first admitted turn and commit readiness
    /// before the UI or any tool treats it as an execution root.
    pub(crate) async fn prepare_managed_workspace(&self, id: &SessionId) -> Result<bool, AppError> {
        if self.layout.primary_workspace().is_some() {
            return Ok(false);
        }
        let db = self.open_database().await?;
        let Some((path, ready)) = db.session_execution_workspace(id).await? else {
            return Ok(false);
        };
        let path = Path::new(&path);
        if ready {
            verify_managed_workspace(path, id).map_err(|error| workspace_error(path, error))?;
            return Ok(false);
        }
        provision_directory(path, id).map_err(|error| workspace_error(path, error))?;
        db.mark_session_execution_workspace_ready(id).await?;
        Ok(true)
    }

    pub(crate) async fn managed_execution_workspace(
        &self,
        scope: Option<&str>,
    ) -> Result<Option<Workspace>, AppError> {
        let Some(scope) = scope.filter(|_| self.layout.primary_workspace().is_none()) else {
            return Ok(None);
        };
        let id = SessionId::new(scope);
        let db = self.open_database().await?;
        let Some((path, ready)) = db.session_execution_workspace(&id).await? else {
            return Ok(None);
        };
        let path = Path::new(&path);
        if !ready {
            return Err(AppError::NotFound(
                "managed workspace has not been provisioned".into(),
            ));
        }
        verify_managed_workspace(path, &id).map_err(|error| workspace_error(path, error))?;
        let workspace = Workspace::new(path)?;
        if workspace.root() != path {
            return Err(workspace_error(
                path,
                io::Error::other("managed workspace path has changed"),
            ));
        }
        Ok(Some(workspace))
    }
}
