//! Content-addressed immutable revision blobs under `<state>/revisions/objects`.
//!
//! Blobs are sharded by the first two hash characters. Every read verifies the
//! BLAKE3 digest; writes are synced temporary files published without
//! clobbering an existing object and verified if the object already exists.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::memory_engine::path_safety::read_regular_nofollow;

use crate::error::{MindSpaceError, MindSpaceResult};

pub const MAX_BLOB_BYTES: u64 = 16 * 1024 * 1024;
const OBJECTS_SUBDIR: &str = "objects";

#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// Open a blob store rooted at `<state>/revisions`. Creates the objects
    /// directory only when a blob is written.
    pub fn new(revisions_dir: &Path) -> Self {
        Self {
            root: revisions_dir.join(OBJECTS_SUBDIR),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn hash_bytes(bytes: &[u8]) -> String {
        blake3::hash(bytes).to_hex().to_string()
    }

    pub fn path_for(&self, hash: &str) -> PathBuf {
        let shard = hash.get(..2).unwrap_or("xx");
        self.root.join(shard).join(hash)
    }

    pub fn blob_ref(hash: &str) -> String {
        let shard = hash.get(..2).unwrap_or("xx");
        format!("revisions/{OBJECTS_SUBDIR}/{shard}/{hash}")
    }

    pub fn put_if_absent(&self, bytes: &[u8]) -> MindSpaceResult<String> {
        if bytes.len() as u64 > MAX_BLOB_BYTES {
            return Err(MindSpaceError::Blob(format!(
                "blob exceeds maximum size ({} > {MAX_BLOB_BYTES})",
                bytes.len()
            )));
        }
        let hash = Self::hash_bytes(bytes);
        let path = self.path_for(&hash);
        let parent = path
            .parent()
            .ok_or_else(|| MindSpaceError::Blob("blob path has no parent".to_owned()))?;
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                self.verify_existing(&path, &hash)?;
                return Ok(hash);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(MindSpaceError::Io {
                    path: path.clone(),
                    source,
                });
            }
        }

        let mut temporary = tempfile::Builder::new()
            .prefix(".mkp-blob-")
            .tempfile_in(parent)
            .map_err(|source| MindSpaceError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        temporary
            .write_all(bytes)
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|source| MindSpaceError::Io {
                path: path.clone(),
                source,
            })?;
        match temporary.persist_noclobber(&path) {
            Ok(_) => {
                let _ = crate::memory_engine::path_safety::sync_parent_dir(&path);
                Ok(hash)
            }
            Err(error) => {
                if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                    self.verify_existing(&path, &hash)?;
                    Ok(hash)
                } else {
                    Err(MindSpaceError::Io {
                        path: path.clone(),
                        source: error.error,
                    })
                }
            }
        }
    }

    fn verify_existing(&self, path: &Path, expected_hash: &str) -> MindSpaceResult<()> {
        let bytes = read_regular_nofollow(path, MAX_BLOB_BYTES).map_err(|error| {
            MindSpaceError::Blob(format!("failed to read blob {}: {error}", path.display()))
        })?;
        let actual = Self::hash_bytes(&bytes);
        if actual != expected_hash {
            return Err(MindSpaceError::Blob(format!(
                "blob corruption at {}: expected {expected_hash}, got {actual}",
                path.display()
            )));
        }
        Ok(())
    }

    pub fn get(&self, hash: &str) -> MindSpaceResult<Vec<u8>> {
        let path = self.path_for(hash);
        let bytes = read_regular_nofollow(&path, MAX_BLOB_BYTES).map_err(|error| {
            MindSpaceError::Blob(format!(
                "missing or unreadable revision blob {hash}: {error}"
            ))
        })?;
        let actual = Self::hash_bytes(&bytes);
        if actual != hash {
            return Err(MindSpaceError::Blob(format!(
                "revision blob {hash} is corrupted (computed {actual})"
            )));
        }
        Ok(bytes)
    }

    pub fn exists(&self, hash: &str) -> bool {
        self.path_for(hash).is_file()
    }

    /// Verify a blob's presence and digest. Returns `Ok(false)` when missing,
    /// `Err` when present but corrupted.
    pub fn verify(&self, hash: &str) -> MindSpaceResult<bool> {
        let path = self.path_for(hash);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                self.verify_existing(&path, hash)?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Ok(false),
        }
    }

    pub fn remove(&self, hash: &str) -> MindSpaceResult<bool> {
        let path = self.path_for(hash);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                let _ = crate::memory_engine::path_safety::sync_parent_dir(&path);
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(MindSpaceError::Io { path, source }),
        }
    }

    pub fn list_hashes(&self) -> MindSpaceResult<Vec<String>> {
        let mut hashes = Vec::new();
        let shards = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(hashes),
            Err(source) => {
                return Err(MindSpaceError::Io {
                    path: self.root.clone(),
                    source,
                });
            }
        };
        for shard in shards {
            let shard = shard.map_err(|source| MindSpaceError::Io {
                path: self.root.clone(),
                source,
            })?;
            if !shard.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let entries = std::fs::read_dir(shard.path()).map_err(|source| MindSpaceError::Io {
                path: shard.path(),
                source,
            })?;
            for entry in entries {
                let entry = entry.map_err(|source| MindSpaceError::Io {
                    path: shard.path(),
                    source,
                })?;
                if let Some(name) = entry.file_name().to_str()
                    && name.len() == 64
                    && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    hashes.push(name.to_owned());
                }
            }
        }
        hashes.sort();
        Ok(hashes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_and_verifies_hash() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path());
        let hash = store.put_if_absent(b"hello").unwrap();
        assert_eq!(hash, blake3::hash(b"hello").to_hex().to_string());
        let path = store.path_for(&hash);
        assert!(path.is_file());
        assert_eq!(store.get(&hash).unwrap(), b"hello");
        assert_eq!(store.put_if_absent(b"hello").unwrap(), hash);
        assert!(store.verify(&hash).unwrap());
    }

    #[test]
    fn detects_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path());
        let hash = store.put_if_absent(b"hello").unwrap();
        std::fs::write(store.path_for(&hash), b"tampered").unwrap();
        assert!(store.get(&hash).is_err());
        assert!(store.verify(&hash).is_err());
        assert!(store.put_if_absent(b"hello").is_err());
    }

    #[test]
    fn remove_reports_missing_as_false() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path());
        let hash = store.put_if_absent(b"x").unwrap();
        assert!(store.remove(&hash).unwrap());
        assert!(!store.remove(&hash).unwrap());
        assert!(!store.exists(&hash));
    }
}
