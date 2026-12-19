//! Hold directory identities throughout capture. Bind the finalized inode
//! before media inspection and keep it through publication and cleanup.
use super::RecordingStatus;
use rustix::fs::{
    AtFlags, CloneFlags, Mode, OFlags, fclonefileat, mkdirat, open, openat, statat, unlinkat,
};
use std::{
    fs::{self, File, Metadata},
    hash::{BuildHasher, RandomState},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Instant,
};

const NAME: &str = "capture.mp4";
const DIR: OFlags = OFlags::DIRECTORY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);

pub(super) struct Stage {
    pub(super) file: PathBuf,
    parent: File,
    directory: File,
    name: String,
    output: PathBuf,
    source: Option<(File, Metadata)>,
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

fn named_file(dir: &File, name: &str, fd: &File) -> bool {
    let Ok(info) = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) else {
        return false;
    };
    fd.metadata()
        .is_ok_and(|m| (m.dev(), m.ino()) == (info.st_dev as u64, info.st_ino))
}

impl Stage {
    pub(super) fn new(output: &Path) -> Result<Self, String> {
        if !output.is_absolute()
            || output
                .extension()
                .is_none_or(|x| !x.eq_ignore_ascii_case("mp4"))
        {
            return Err("recording requires an absolute .mp4 output path".into());
        }
        let base = output.parent().ok_or("invalid output parent")?;
        let leaf = output.file_name().ok_or("invalid recording output")?;
        let parent = File::from(
            open(base, DIR, Mode::empty())
                .map_err(|e| format!("cannot open recording destination: {e}"))?,
        );
        match statat(&parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => {}
            Err(e) => return Err(format!("cannot check recording output: {e}")),
            Ok(_) => return Err("recording output already exists".into()),
        }
        let nonce = RandomState::new().hash_one(Instant::now());
        let name = format!(".leveler-record-{nonce:016x}");
        mkdirat(&parent, name.as_str(), Mode::RWXU)
            .map_err(|e| format!("cannot stage recording: {e}"))?;
        let directory = File::from(
            openat(&parent, name.as_str(), DIR, Mode::empty())
                .map_err(|e| format!("cannot open staging directory: {e}"))?,
        );
        Ok(Self {
            file: base.join(&name).join(NAME),
            output: output.to_owned(),
            parent,
            directory,
            name,
            source: None,
        })
    }

    // SCRecordingOutput requires a URL. Recheck its binding immediately
    // before submitting that URL to the OS, including after enumeration.
    pub(super) fn ready(&self) -> bool {
        self.matches_directories()
            && matches!(
                statat(&self.directory, NAME, AtFlags::SYMLINK_NOFOLLOW),
                Err(rustix::io::Errno::NOENT)
            )
    }

    fn matches_directories(&self) -> bool {
        [(&self.output, &self.parent), (&self.file, &self.directory)]
            .into_iter()
            .all(|(path, fd)| {
                let Some(path) = path.parent() else {
                    return false;
                };
                let (Ok(named), Ok(bound)) = (path.symlink_metadata(), fd.metadata()) else {
                    return false;
                };
                named.is_dir() && same_file(&named, &bound)
            })
    }

    pub(super) fn bind(&mut self) -> Result<(), String> {
        let source = File::from(
            openat(
                &self.directory,
                NAME,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| format!("cannot bind recording output: {e}"))?,
        );
        let stat = source
            .metadata()
            .map_err(|e| format!("cannot stat staged recording: {e}"))?;
        if !stat.is_file() || stat.nlink() != 1 {
            return Err("invalid recording file".into());
        }
        self.source = Some((source, stat));
        Ok(())
    }

    pub(super) fn source(&self) -> Result<&File, String> {
        let (source, bound) = self.source.as_ref().ok_or("missing recording file")?;
        if !self.matches_directories()
            || !named_file(&self.directory, NAME, source)
            || !source.metadata().is_ok_and(|m| {
                m.nlink() == 1
                    && m.len() == bound.len()
                    && m.mtime() == bound.mtime()
                    && m.mtime_nsec() == bound.mtime_nsec()
                    && m.ctime() == bound.ctime()
                    && m.ctime_nsec() == bound.ctime_nsec()
            })
        {
            return Err("recording file or destination changed".into());
        }
        Ok(source)
    }

    pub(super) fn publish(&self, state: &mut RecordingStatus) -> Result<(), String> {
        let source = self.source()?;
        let stat = source
            .metadata()
            .map_err(|e| format!("recording file unavailable: {e}"))?;
        if stat.len() == 0 {
            return Err("empty recording".into());
        }
        source
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot protect recording: {e}"))?;
        // Darwin's fclonefileat is atomic, takes a source descriptor, and
        // never replaces an existing destination. Fail closed on unsupported volumes.
        let leaf = self.output.file_name().ok_or("invalid recording output")?;
        fclonefileat(source, &self.parent, leaf, CloneFlags::NOOWNERCOPY)
            .map_err(|e| format!("cannot publish recording (requires file cloning): {e}"))?;
        state.path = Some(self.output.clone());
        state.bytes = stat.len();
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Some((source, _)) = &self.source
            && named_file(&self.directory, NAME, source)
            && let Err(error) = unlinkat(&self.directory, NAME, AtFlags::empty())
        {
            tracing::warn!(%error, "could not remove staged video");
        }
        // Only remove our own empty directory. Never walk a replacement.
        if named_file(&self.parent, &self.name, &self.directory)
            && let Err(error) = unlinkat(&self.parent, self.name.as_str(), AtFlags::REMOVEDIR)
        {
            tracing::warn!(%error, "could not remove recording staging directory");
        }
    }
}
