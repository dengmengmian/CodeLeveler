//! Size-bounded file output for local diagnostics. Each file keeps its previous
//! generation, using one advisory lock across processes sharing that log.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const DIAGNOSTIC_LOG_MAX_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct DiagnosticLog {
    active: PathBuf,
    previous: PathBuf,
    lock: File,
    limit: usize,
}

impl DiagnosticLog {
    pub(crate) fn open(path: PathBuf) -> io::Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("diagnostic log needs a parent directory"))?;
        fs::create_dir_all(parent)?;
        if !fs::symlink_metadata(parent)?.is_dir() {
            return Err(io::Error::other(
                "diagnostic log directory must be a real directory",
            ));
        }
        leveler_core::private_fs::restrict_dir(parent)?;
        let lock = private_file(&path.with_extension("log.lock"), false)?;
        Ok(Self {
            previous: path.with_extension("log.1"),
            active: path,
            lock,
            limit: DIAGNOSTIC_LOG_MAX_BYTES,
        })
    }

    fn append(&self, entry: &[u8]) -> io::Result<()> {
        let bounded = &entry[..entry.len().min(self.limit)];
        let mut file = private_file(&self.active, true)?;
        let length = file.metadata()?.len();
        if length > 0 && length.saturating_add(bounded.len() as u64) > self.limit as u64 {
            drop(file);
            if length > self.limit as u64 {
                private_file(&self.active, false)?.set_len(self.limit as u64)?;
            }
            fs::rename(&self.active, &self.previous)?;
            file = private_file(&self.active, true)?;
        }
        file.write_all(bounded)
    }
}

fn private_file(path: &Path, append: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::other("diagnostic file must be a regular file"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let file = OpenOptions::new()
        .append(append)
        .write(!append)
        .create(true)
        .truncate(false)
        .open(path)?;
    leveler_core::private_fs::restrict_file(path)?;
    Ok(file)
}

impl Write for DiagnosticLog {
    fn write(&mut self, entry: &[u8]) -> io::Result<usize> {
        self.lock.lock()?;
        let result = self.append(entry);
        let unlock = self.lock.unlock();
        result.and(unlock).map(|()| entry.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Each record is written directly to its file before the lease releases.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_traces_keep_two_bounded_generations_across_writers() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("test.log");
        let mut a = DiagnosticLog::open(path.clone()).unwrap();
        let mut b = DiagnosticLog::open(path.clone()).unwrap();
        a.limit = 6;
        b.limit = 6;
        a.write_all(b"old\n").unwrap();
        b.write_all(b"new\n").unwrap();
        a.write_all(b"final\n").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"final\n");
        assert_eq!(fs::read(path.with_extension("log.1")).unwrap(), b"new\n");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 3);
    }
}
