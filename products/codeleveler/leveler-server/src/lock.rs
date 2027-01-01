//! Server-instance exclusive home lock (`<LEVELER_HOME>/run/server.lock`).
//!
//! Two `leveler server` instances must never share one home: schedules.db,
//! memory, config and project state are all home-scoped and their writers do
//! not coordinate across processes.

use std::fs::File;

use leveler_core::LevelerHome;

/// Holds the exclusive advisory lock for the lifetime of the server process.
#[derive(Debug)]
pub struct HomeLock {
    _file: File,
}

#[derive(Debug, thiserror::Error)]
pub enum HomeLockError {
    #[error("another leveler server instance already owns this LEVELER_HOME")]
    AlreadyRunning,
    #[error("cannot prepare server lock: {0}")]
    Io(#[from] std::io::Error),
}

impl HomeLock {
    pub fn acquire(home: &LevelerHome) -> Result<Self, HomeLockError> {
        let run_dir = home.run_dir();
        match std::fs::symlink_metadata(&run_dir) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                    return Err(HomeLockError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "the server run directory is not a directory",
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(&run_dir)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            Err(error) => return Err(HomeLockError::Io(error)),
        }
        let path = home.server_lock();
        let mut options = std::fs::OpenOptions::new();
        options.create(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => Ok(Self { _file: file }),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(11)
                    || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))) =>
            {
                Err(HomeLockError::AlreadyRunning)
            }
            Err(error) => Err(HomeLockError::Io(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquisition_fails_and_drop_releases_the_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let home = LevelerHome::from_root(tmp.path().join("home"));
        let first = HomeLock::acquire(&home).unwrap();
        let error = HomeLock::acquire(&home).unwrap_err();
        assert!(matches!(error, HomeLockError::AlreadyRunning), "{error}");
        drop(first);
        let second = HomeLock::acquire(&home).unwrap();
        assert_eq!(home.server_lock(), tmp.path().join("home/run/server.lock"));
        drop(second);
    }

    #[cfg(unix)]
    #[test]
    fn lock_file_and_run_directory_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let home = LevelerHome::from_root(tmp.path().join("home"));
        let _lock = HomeLock::acquire(&home).unwrap();
        let run_meta = std::fs::symlink_metadata(home.run_dir()).unwrap();
        assert_eq!(run_meta.permissions().mode() & 0o777, 0o700);
        let lock_meta = std::fs::symlink_metadata(home.server_lock()).unwrap();
        assert_eq!(lock_meta.permissions().mode() & 0o777, 0o600);
    }
}
