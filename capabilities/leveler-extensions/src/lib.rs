//! Explicit-root skill packages and content binding. Callers supply roots,
//! precedence and authority. An admitted procedure grants no tool permissions.
#![forbid(unsafe_code)]
use sha2::{Digest as _, Sha256};
pub mod frontmatter;

/// The digest form for a rule document or a skill's `SKILL.md`.
pub fn single_digest(bytes: &[u8]) -> String {
    digest_with_domain(b"definition-v1\0rule-or-skill\0", &[bytes])
}

/// The composite digest of an agent definition. Both files are part of the
/// identity, so a trusted manifest plus an untrusted instructions file can
/// never run.
pub fn agent_digest(manifest: &[u8], instructions: &[u8]) -> String {
    digest_with_domain(b"definition-v1\0agent\0", &[manifest, instructions])
}

/// The composite digest of a skill package: `SKILL.md` and every file under
/// its `references/` tree.
///
/// The single-file digest is deliberately NOT used for skills. The loader
/// hands reference text to the model as part of the skill's procedure, so a
/// reference edit after approval must invalidate the approval exactly like a
/// `SKILL.md` edit. Scripts and assets stay ordinary tool resources: content
/// binding says what the model may trust as procedure, not what may execute.
pub fn skill_package_digest(parts: &[SkillPackagePart]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"definition-v1\0skill-package\0");
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by(|&left, &right| parts[left].relative.cmp(&parts[right].relative));
    for index in order {
        let part = &parts[index];
        hasher.update((part.relative.len() as u64).to_le_bytes());
        hasher.update(part.relative.as_bytes());
        hasher.update((part.bytes.len() as u64).to_le_bytes());
        hasher.update(&part.bytes);
    }
    let hex = hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        });
    format!("sha256:{hex}")
}

/// One file that contributes to a skill package approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPackagePart {
    /// Package-relative path with `/` separators (`SKILL.md`,
    /// `references/guide.md`).
    pub relative: String,
    pub path: std::path::PathBuf,
    pub bytes: Vec<u8>,
}

/// Longest reference tree the trust gate will hash or hand to the model.
///
/// A package is human-approved instruction text, not an asset store. Bounding
/// it keeps one skill from exhausting the tool result budget while still
/// leaving room for the long references real skills ship. Scripts and assets
/// are excluded from the bound because they are not content-admitted.
pub const MAX_SKILL_PACKAGE_FILES: usize = 512;
pub const MAX_SKILL_PACKAGE_BYTES: usize = 32 * 1024 * 1024;

/// Read the exact bytes that make up a skill's approval: `SKILL.md` plus every
/// regular file under `references/`, recursively.
///
/// The walk is deterministic (sorted by package-relative path), never follows a
/// symlink, and rejects anything that is not a regular UTF-8 file. A symlinked
/// or dangling reference would otherwise let the approved manifest name bytes
/// that can change behind the digest. The result always contains `SKILL.md`
/// first.
pub fn read_skill_package(skill_md: &std::path::Path) -> Result<Vec<SkillPackagePart>, String> {
    let Some(dir) = skill_md.parent() else {
        return Err("the skill path has no package directory".into());
    };
    let mut parts = Vec::new();
    let mut total = 0usize;

    // A symlinked SKILL.md may name a real file inside the package (the
    // existing loader supports that), but it may not point outside: the digest
    // must bind a file this package owns.
    let skill_meta =
        std::fs::symlink_metadata(skill_md).map_err(|error| format!("SKILL.md: {error}"))?;
    if skill_meta.file_type().is_symlink()
        && let (Ok(target), Ok(base)) = (skill_md.canonicalize(), dir.canonicalize())
        && !target.starts_with(&base)
    {
        return Err("SKILL.md is a symlink that points outside the skill directory".into());
    }
    let skill_bytes = read_regular_utf8(skill_md, "SKILL.md")?;
    total = total.saturating_add(skill_bytes.len());
    parts.push(SkillPackagePart {
        relative: "SKILL.md".to_string(),
        path: skill_md.to_path_buf(),
        bytes: skill_bytes,
    });

    let references = dir.join("references");
    match std::fs::symlink_metadata(&references) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err("the skill `references` directory is a symlink".into());
            }
            if !metadata.is_dir() {
                return Err("the skill `references` path is not a directory".into());
            }
            walk_skill_references(&references, &references, &mut parts, &mut total)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", references.display())),
    }

    parts.sort_by(|left, right| left.relative.cmp(&right.relative));
    if parts.first().is_none_or(|part| part.relative != "SKILL.md") {
        return Err("the skill package has no readable SKILL.md".into());
    }
    Ok(parts)
}

fn walk_skill_references(
    root: &std::path::Path,
    current: &std::path::Path,
    parts: &mut Vec<SkillPackagePart>,
    total: &mut usize,
) -> Result<(), String> {
    let entries =
        std::fs::read_dir(current).map_err(|error| format!("{}: {error}", current.display()))?;
    let mut listed = Vec::new();
    for entry in entries {
        listed.push(entry.map_err(|error| format!("{}: {error}", current.display()))?);
    }
    listed.sort_by_key(|entry| entry.file_name());
    for entry in listed {
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(format!(
                "skill reference {} is a symlink; references must be regular files inside the package",
                path.display()
            ));
        }
        if file_type.is_dir() {
            walk_skill_references(root, &path, parts, total)?;
            continue;
        }
        if !file_type.is_file() {
            return Err(format!(
                "skill reference {} is not a regular file",
                path.display()
            ));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("{} escapes the references directory", path.display()))?
            .to_str()
            .ok_or_else(|| {
                format!(
                    "skill reference {} has a non-UTF-8 package-relative name",
                    path.display()
                )
            })?
            .replace('\\', "/");
        let relative = format!("references/{relative}");
        if parts.len() >= MAX_SKILL_PACKAGE_FILES {
            return Err(format!(
                "the skill has more than {MAX_SKILL_PACKAGE_FILES} approved files"
            ));
        }
        if metadata.len() as usize > MAX_SKILL_PACKAGE_BYTES.saturating_sub(*total) {
            return Err(format!(
                "the skill's approved content exceeds {MAX_SKILL_PACKAGE_BYTES} bytes"
            ));
        }
        let bytes = read_regular_utf8(&path, &relative)?;
        *total = total.saturating_add(bytes.len());
        if *total > MAX_SKILL_PACKAGE_BYTES {
            return Err(format!(
                "the skill's approved content exceeds {MAX_SKILL_PACKAGE_BYTES} bytes"
            ));
        }
        parts.push(SkillPackagePart {
            relative,
            path,
            bytes,
        });
    }
    Ok(())
}

fn read_regular_utf8(path: &std::path::Path, label: &str) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path).map_err(|error| format!("{label}: {}", error))?;
    if !metadata.is_file() {
        return Err(format!("{label}: not a regular file"));
    }
    if metadata.len() > MAX_SKILL_PACKAGE_BYTES as u64 {
        return Err(format!(
            "{label}: larger than the {MAX_SKILL_PACKAGE_BYTES}-byte package budget"
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{label}: {error}"))?;
    if std::str::from_utf8(&bytes).is_err() {
        return Err(format!("{label}: not valid UTF-8"));
    }
    Ok(bytes)
}

/// Normalize a workspace-relative path or name for use in a store key.
///
/// Rejects absolute paths, drive prefixes and `..`; collapses `.` and repeated
/// separators; uses `/` everywhere. On Windows the key is case-folded because
/// the filesystem is case-insensitive — the same file must not gain a second
/// identity by changing a letter's case.
pub fn normalize_relative(relative: &str) -> Option<String> {
    let clean = clean_relative(relative)?;
    Some(if cfg!(windows) {
        clean.to_lowercase()
    } else {
        clean
    })
}

/// Validate and collapse a relative path, preserving the author's case.
pub fn clean_relative(relative: &str) -> Option<String> {
    let relative = relative.replace('\\', "/");
    // A leading separator is absolute on POSIX, and the two-separator form is
    // a UNC share on Windows. Neither is a workspace-relative name.
    if relative.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {
                if part.contains('\0') {
                    return None;
                }
                parts.push(part);
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    // A Windows drive (`C:`) or UNC prefix is absolute, not relative.
    if joined.len() >= 2 && joined.as_bytes()[1] == b':' {
        return None;
    }
    Some(joined)
}

fn digest_with_domain(domain: &[u8], parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    let hex = hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        });
    format!("sha256:{hex}")
}

/// Refresh from an explicit root. Only registered directories and the exact
/// approved bytes are returned. Unknown packages cannot shadow a trusted name.
pub fn load_approved(
    root: &std::path::Path,
    name: &str,
    approved_digest: &str,
) -> Result<frontmatter::Parsed, String> {
    if clean_relative(name).as_deref() != Some(name) || name.contains('/') {
        return Err("invalid package name".into());
    }
    let dir = root.join(name).canonicalize().map_err(|e| e.to_string())?;
    if !dir.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("package outside root".into());
    }
    let parts = read_skill_package(&dir.join("SKILL.md"))?;
    if skill_package_digest(&parts) != approved_digest {
        return Err("unapproved package content".into());
    }
    let manifest = parts.first().ok_or("missing manifest")?;
    frontmatter::parse(std::str::from_utf8(&manifest.bytes).map_err(|e| e.to_string())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn refresh_binds_instructions_and_references_without_a_project() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("invoice");
        fs::create_dir_all(dir.join("references")).unwrap();
        let file = dir.join("SKILL.md");
        fs::write(
            &file,
            frontmatter::render("invoice", "Tax lookup", "Check tax"),
        )
        .unwrap();
        let rates = dir.join("references/rates.md");
        fs::write(&rates, "5%").unwrap();
        let approved = skill_package_digest(&read_skill_package(&file).unwrap());
        let read = |name| load_approved(tmp.path(), name, &approved);
        assert_eq!(read("invoice").unwrap().body.trim(), "Check tax");
        assert!(read("../invoice").is_err());
        fs::write(&rates, "9%").unwrap();
        assert!(read("invoice").is_err());
    }
}
