//! Controlled user file operations on the Vault tree.
//!
//! Renderers never touch the filesystem. Every operation validates names and
//! paths, checks write authorization and CAS state, performs symlink-safe
//! renames/writes under the Vault root, and converges state/index through the
//! shared reconcile pipeline. Deletion moves entries into the Vault-local
//! `.mindspace/trash` area; it is distinct from Forget and can be restored.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::markdown::parse_document;
use crate::model::validate_markdown_path;
use crate::service::MindSpaceService;
use crate::state::ScopeLease;
use crate::user::{
    authorize_write, segment_is_safe, validate_user_directory, validate_user_filename_stem,
};
use crate::vault::Vault;

/// Serialize a Vault mutation and its convergence on the same per-Space scope
/// lease used by proposal commit, reconcile, forget, asset import and backup.
fn with_file_lease<T>(
    service: &MindSpaceService,
    f: impl FnOnce(&ScopeLease) -> MindSpaceResult<T>,
) -> MindSpaceResult<T> {
    let (lease, _, _) = service.acquire_file_lease()?;
    let result = f(&lease);
    service.release_file_lease(&lease);
    result
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOperationOutcome {
    /// `applied`, `unchanged`, `conflicted` or `failed`.
    pub status: String,
    pub action: String,
    pub path: Option<String>,
    pub node_id: Option<String>,
    pub revision_id: Option<String>,
    pub content_hash: Option<String>,
    pub expected_hash: Option<String>,
    pub expected_revision_id: Option<String>,
    pub actual_revision_id: Option<String>,
    pub reason: Option<String>,
    pub affected_paths: Vec<String>,
    pub trash_id: Option<String>,
}

impl FileOperationOutcome {
    fn applied(action: &str, path: Option<String>) -> Self {
        Self {
            status: "applied".to_owned(),
            action: action.to_owned(),
            path,
            ..Self::default()
        }
    }
}

fn validate_folder_name(raw: &str) -> MindSpaceResult<String> {
    let name = raw.trim();
    segment_is_safe(name, "folder")?;
    if name.eq_ignore_ascii_case("home") {
        return Err(MindSpaceError::InvalidModel(
            "folder name collides with the Vault home file".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

fn relative_dir(raw: Option<&str>) -> MindSpaceResult<Option<String>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(value) => validate_user_directory(value).map(Some),
    }
}

fn join_relative(parent: Option<&str>, leaf: &str) -> String {
    match parent {
        Some(parent) if !parent.is_empty() => format!("{parent}/{leaf}"),
        _ => leaf.to_owned(),
    }
}

fn parent_of(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(parent, _)| parent)
}

fn stem_of(path: &str) -> &str {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    leaf.strip_suffix(".md").unwrap_or(leaf)
}

fn path_exists_no_follow(absolute: &Path) -> MindSpaceResult<bool> {
    match std::fs::symlink_metadata(absolute) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(MindSpaceError::InvalidModel(format!(
                    "refusing symbolic link at {}",
                    absolute.display()
                )));
            }
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(MindSpaceError::Io {
            path: absolute.to_path_buf(),
            source,
        }),
    }
}

fn directory_absolute(vault: &Vault, directory: Option<&str>) -> MindSpaceResult<PathBuf> {
    match directory {
        Some(dir) => vault.absolute_for_relative(dir),
        None => vault.canonical_root(),
    }
}

fn sync_parent(path: &Path) {
    let _ = leveler_memory::path_safety::sync_parent_dir(path);
}

fn read_file_bounded(vault: &Vault, absolute: &Path) -> MindSpaceResult<Vec<u8>> {
    leveler_memory::path_safety::read_regular_nofollow(absolute, vault.max_markdown_bytes())
        .map_err(MindSpaceError::from)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> MindSpaceResult<()> {
    leveler_memory::path_safety::persist_atomically(path, bytes, false).map_err(|source| {
        MindSpaceError::Io {
            path: path.to_path_buf(),
            source,
        }
    })
}

fn verify_node_base(
    service: &MindSpaceService,
    node: &crate::model::Node,
    expected_hash: Option<&str>,
    expected_revision: Option<&str>,
) -> MindSpaceResult<Option<FileOperationOutcome>> {
    let absolute = service.vault().absolute_for_node_path(&node.path)?;
    let bytes = read_file_bounded(service.vault(), &absolute)?;
    let actual_hash = hash_bytes(&bytes);
    let conflict = |reason: String, actual_revision: String| {
        Ok(Some(FileOperationOutcome {
            status: "conflicted".to_owned(),
            reason: Some(reason),
            path: Some(node.path.clone()),
            node_id: Some(node.node_id.clone()),
            content_hash: Some(actual_hash.clone()),
            expected_hash: expected_hash.map(str::to_owned),
            expected_revision_id: expected_revision.map(str::to_owned),
            actual_revision_id: Some(actual_revision),
            ..FileOperationOutcome::default()
        }))
    };
    if let Some(expected) = expected_hash
        && expected != node.content_hash
    {
        return conflict(
            format!(
                "note content hash {} does not match expected {expected}",
                node.content_hash
            ),
            node.current_revision_id.clone(),
        );
    }
    if let Some(expected) = expected_revision
        && expected != node.current_revision_id
    {
        return conflict(
            format!(
                "note revision {} does not match expected {expected}",
                node.current_revision_id
            ),
            node.current_revision_id.clone(),
        );
    }
    if actual_hash != node.content_hash {
        return conflict(
            "Vault file bytes no longer match the recorded node hash".to_owned(),
            node.current_revision_id.clone(),
        );
    }
    Ok(None)
}

fn update_title_in_document(content: &str, title: &str) -> MindSpaceResult<String> {
    let document = parse_document(content)?;
    let mut updated =
        document.with_fields(&[("mkp_title".to_owned(), Value::String(title.to_owned()))])?;
    if let Some(rest) = updated
        .strip_prefix("---\n")
        .or_else(|| updated.strip_prefix("---\r\n"))
    {
        let close = rest
            .find("\n---\n")
            .map(|index| index + 5)
            .or_else(|| rest.find("\r\n---\r\n").map(|index| index + 7));
        if let Some(body_start) = close {
            let mut body = rest[body_start..].to_owned();
            let mut replaced = false;
            let mut offset = 0usize;
            for line in body.split_inclusive('\n') {
                let content_line = line.trim_end_matches(['\r', '\n']);
                if content_line.trim().is_empty() {
                    offset += line.len();
                    continue;
                }
                if let Some(after) = content_line.strip_prefix("# ") {
                    let _ = after;
                    let eol = if line.ends_with("\r\n") {
                        "\r\n"
                    } else if line.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    let replacement = format!("# {title}{eol}");
                    body.replace_range(offset..offset + line.len(), &replacement);
                    replaced = true;
                }
                break;
            }
            let _ = replaced;
            updated = format!(
                "{}{}",
                &updated[..updated.len() - rest[body_start..].len()],
                body
            );
        }
    }
    parse_document(&updated)?;
    Ok(updated)
}

pub fn create_directory(
    service: &MindSpaceService,
    parent: Option<&str>,
    name: &str,
    principal: &str,
) -> MindSpaceResult<FileOperationOutcome> {
    let parent = relative_dir(parent)?;
    let name = validate_folder_name(name)?;
    let relative = join_relative(parent.as_deref(), &name);
    authorize_write(service, principal, &format!("{relative}/"))?;
    let parent_abs = directory_absolute(service.vault(), parent.as_deref())?;
    if !parent_abs.is_dir() {
        return Err(MindSpaceError::NotFound(format!(
            "parent directory does not exist: {}",
            parent.as_deref().unwrap_or("(vault root)")
        )));
    }
    with_file_lease(service, |_lease| {
        let target = parent_abs.join(&name);
        if path_exists_no_follow(&target)? {
            return Ok(FileOperationOutcome {
                status: "conflicted".to_owned(),
                action: "create_directory".to_owned(),
                path: Some(relative),
                reason: Some("target directory already exists".to_owned()),
                ..FileOperationOutcome::default()
            });
        }
        std::fs::create_dir(&target).map_err(|source| MindSpaceError::Io {
            path: target.clone(),
            source,
        })?;
        sync_parent(&target);
        Ok(FileOperationOutcome::applied(
            "create_directory",
            Some(relative),
        ))
    })
}

fn rename_or_move_node_inner(
    service: &MindSpaceService,
    node_id: &str,
    new_path: &str,
    title_override: Option<String>,
    expected_hash: Option<&str>,
    expected_revision: Option<&str>,
    principal: &str,
    session_id: Option<&str>,
    _now: &str,
    action: &str,
    lease: &ScopeLease,
) -> MindSpaceResult<FileOperationOutcome> {
    let space_id = service.space().space_id.clone();
    let node = service
        .state()
        .get_node(&space_id, node_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
    if node.status == crate::model::NodeStatus::Deleted {
        return Err(MindSpaceError::Conflict(format!(
            "node {node_id} is deleted"
        )));
    }
    authorize_write(service, principal, &node.path)?;
    authorize_write(service, principal, new_path)?;
    let new_path = validate_markdown_path(new_path)?;
    let old_abs = service.vault().absolute_for_node_path(&node.path)?;
    let new_abs = service.vault().absolute_for_node_path(&new_path)?;
    if new_path == node.path {
        return Ok(FileOperationOutcome {
            status: "unchanged".to_owned(),
            action: action.to_owned(),
            path: Some(node.path),
            node_id: Some(node.node_id),
            revision_id: Some(node.current_revision_id),
            content_hash: Some(node.content_hash),
            ..FileOperationOutcome::default()
        });
    }
    if let Some(conflict) = verify_node_base(service, &node, expected_hash, expected_revision)? {
        let mut conflict = conflict;
        conflict.action = action.to_owned();
        return Ok(conflict);
    }
    if path_exists_no_follow(&new_abs)? {
        return Ok(FileOperationOutcome {
            status: "conflicted".to_owned(),
            action: action.to_owned(),
            path: Some(new_path),
            node_id: Some(node.node_id),
            reason: Some("target path already exists".to_owned()),
            ..FileOperationOutcome::default()
        });
    }
    if let Some(parent) = new_abs.parent()
        && !parent.is_dir()
    {
        return Err(MindSpaceError::NotFound(format!(
            "target directory does not exist: {}",
            parent.display()
        )));
    }
    let original_bytes = read_file_bounded(service.vault(), &old_abs)?;
    let mut new_bytes = original_bytes.clone();
    if let Some(title) = title_override {
        let content = String::from_utf8(original_bytes.clone())
            .map_err(|_| MindSpaceError::InvalidModel("note is not valid UTF-8".to_owned()))?;
        let updated = update_title_in_document(&content, &title)?;
        crate::secret::ensure_no_secret(&updated)
            .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
        if updated.len() as u64 > service.vault().max_markdown_bytes() {
            return Err(MindSpaceError::InvalidModel(
                "renamed note exceeds maximum markdown size".to_owned(),
            ));
        }
        new_bytes = updated.into_bytes();
    }
    std::fs::rename(&old_abs, &new_abs).map_err(|source| MindSpaceError::Io {
        path: old_abs.clone(),
        source,
    })?;
    if new_bytes != original_bytes
        && let Err(error) = write_bytes_atomic(&new_abs, &new_bytes)
    {
        let _ = std::fs::rename(&new_abs, &old_abs);
        return Err(error);
    }
    sync_parent(&new_abs);
    sync_parent(&old_abs);
    let report = service.reconcile_holding_lease(
        lease,
        chrono::Utc::now().timestamp(),
        &crate::model::now_utc_rfc3339(),
    )?;
    if !report.warnings.is_empty() {
        // Reconcile warnings are informative; state convergence still decides
        // the authoritative result below.
    }
    let updated_node = service
        .state()
        .get_node(&space_id, node_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
    let result = FileOperationOutcome {
        status: "applied".to_owned(),
        action: action.to_owned(),
        path: Some(updated_node.path.clone()),
        node_id: Some(updated_node.node_id.clone()),
        revision_id: Some(updated_node.current_revision_id.clone()),
        content_hash: Some(updated_node.content_hash.clone()),
        expected_hash: expected_hash.map(str::to_owned),
        expected_revision_id: expected_revision.map(str::to_owned),
        actual_revision_id: Some(updated_node.current_revision_id.clone()),
        affected_paths: vec![node.path.clone(), updated_node.path.clone()],
        ..FileOperationOutcome::default()
    };
    let _ = session_id;
    let _ = _now;
    service.state().record_audit(
        Some(&space_id),
        Some("user"),
        if action == "rename_node" {
            "user_node_renamed"
        } else {
            "user_node_moved"
        },
        Some("node"),
        Some(&updated_node.node_id),
        Some(&serde_json::json!({
            "old_path": node.path,
            "new_path": updated_node.path,
            "revision_id": updated_node.current_revision_id,
        })),
        &crate::model::now_utc_rfc3339(),
    )?;
    Ok(result)
}

pub fn rename_node(
    service: &MindSpaceService,
    node_id: &str,
    new_name: &str,
    expected_hash: Option<&str>,
    expected_revision: Option<&str>,
    principal: &str,
    session_id: Option<&str>,
) -> MindSpaceResult<FileOperationOutcome> {
    let stem = validate_user_filename_stem(new_name)?;
    with_file_lease(service, |lease| {
        let space_id = service.space().space_id.clone();
        let node = service
            .state()
            .get_node(&space_id, node_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
        let new_path = join_relative(parent_of(&node.path), &format!("{stem}.md"));
        let now = crate::model::now_utc_rfc3339();
        rename_or_move_node_inner(
            service,
            node_id,
            &new_path,
            Some(stem.clone()),
            expected_hash,
            expected_revision,
            principal,
            session_id,
            &now,
            "rename_node",
            lease,
        )
    })
}

pub fn move_node(
    service: &MindSpaceService,
    node_id: &str,
    target_directory: &str,
    expected_hash: Option<&str>,
    expected_revision: Option<&str>,
    principal: &str,
    session_id: Option<&str>,
) -> MindSpaceResult<FileOperationOutcome> {
    let directory = validate_user_directory(target_directory)?;
    with_file_lease(service, |lease| {
        let space_id = service.space().space_id.clone();
        let node = service
            .state()
            .get_node(&space_id, node_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
        let stem = stem_of(&node.path);
        let new_path = format!("{directory}/{stem}.md");
        let now = crate::model::now_utc_rfc3339();
        rename_or_move_node_inner(
            service,
            node_id,
            &new_path,
            None,
            expected_hash,
            expected_revision,
            principal,
            session_id,
            &now,
            "move_node",
            lease,
        )
    })
}

fn rewrite_target_path(
    path: &str,
    old_dir: &str,
    new_dir: &str,
    old_prefix: &str,
    new_prefix: &str,
) -> Option<String> {
    if let Some(suffix) = path.strip_prefix(old_prefix) {
        return Some(format!("{new_prefix}{suffix}"));
    }
    if let Some(suffix) = path.strip_prefix(&format!("./{old_prefix}")) {
        return Some(format!("./{new_prefix}{suffix}"));
    }
    if path == old_dir {
        return Some(new_dir.to_owned());
    }
    if path == format!("./{old_dir}") {
        return Some(format!("./{new_dir}"));
    }
    let marker = format!("/{old_dir}/");
    if let Some(index) = path.find(&marker) {
        let end = index + marker.len();
        return Some(format!("{}/{new_dir}/{}", &path[..index], &path[end..]));
    }
    if path.ends_with(&format!("/{old_dir}")) {
        return Some(format!("{}{new_dir}", &path[..path.len() - old_dir.len()]));
    }
    None
}

fn normalize_join(base_file: &str, target: &str) -> Option<String> {
    if target.starts_with('/') || target.contains('\\') {
        return None;
    }
    let base_dir = base_file.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let joined = if base_dir.is_empty() {
        target.to_owned()
    } else {
        format!("{base_dir}/{target}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => continue,
            ".." => {
                parts.pop()?;
            }
            value => parts.push(value),
        }
    }
    Some(parts.join("/"))
}

fn relative_between(from_file: &str, to_path: &str) -> String {
    let from_dir = from_file.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let from_parts: Vec<&str> = from_dir
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let to_parts: Vec<&str> = to_path.split('/').filter(|part| !part.is_empty()).collect();
    let mut common = 0usize;
    while common < from_parts.len()
        && common < to_parts.len()
        && from_parts[common] == to_parts[common]
    {
        common += 1;
    }
    let mut out: Vec<&str> = vec![".."; from_parts.len() - common];
    for part in &to_parts[common..] {
        out.push(part);
    }
    out.join("/")
}

fn mapped_path_for_file(file_path: &str, old_dir: &str, new_dir: &str) -> Option<String> {
    if file_path == old_dir {
        Some(new_dir.to_owned())
    } else {
        file_path
            .strip_prefix(&format!("{old_dir}/"))
            .map(|suffix| format!("{new_dir}/{suffix}"))
    }
}

fn rewrite_link_target(
    target: &str,
    file_path: &str,
    old_dir: &str,
    new_dir: &str,
    old_prefix: &str,
    new_prefix: &str,
) -> Option<String> {
    if target.is_empty() || target.starts_with('#') {
        return None;
    }
    let had_dot_slash = target.starts_with("./");
    // Root-qualified targets (vault-relative, including Obsidian wikilinks
    // such as [[03-Knowledge/Sub/Note]]) are rewritten directly before any
    // relative resolution is attempted.
    if target == old_dir
        || target == format!("./{old_dir}")
        || target.starts_with(old_prefix)
        || target.starts_with(&format!("./{old_prefix}"))
    {
        return rewrite_target_path(target, old_dir, new_dir, old_prefix, new_prefix);
    }
    let mapped_file = mapped_path_for_file(file_path, old_dir, new_dir);
    let resolved = normalize_join(file_path, target);
    if let Some(resolved) = resolved.as_deref() {
        let mapped_resolved = if resolved == old_dir {
            Some(new_dir.to_owned())
        } else {
            resolved
                .strip_prefix(&format!("{old_dir}/"))
                .map(|suffix| format!("{new_dir}/{suffix}"))
        };
        if let Some(mapped_resolved) = mapped_resolved {
            let new_file = mapped_file.as_deref().unwrap_or(file_path);
            let relative = relative_between(new_file, &mapped_resolved);
            if relative != target {
                return Some(if had_dot_slash && !relative.starts_with('.') {
                    format!("./{relative}")
                } else {
                    relative
                });
            }
            return None;
        }
        if mapped_file.is_some() {
            // File moved and target is outside the moved directory: recompute
            // the relative path so the link still resolves after the move.
            let new_file = mapped_file.as_deref().unwrap();
            let relative = relative_between(new_file, resolved);
            if relative != target {
                return Some(if had_dot_slash && !relative.starts_with('.') {
                    format!("./{relative}")
                } else {
                    relative
                });
            }
            return None;
        }
    }
    rewrite_target_path(target, old_dir, new_dir, old_prefix, new_prefix)
}

fn rewrite_links_in_text(
    text: &str,
    file_path: &str,
    old_dir: &str,
    new_dir: &str,
) -> (String, bool) {
    let old_prefix = format!("{old_dir}/");
    let new_prefix = format!("{new_dir}/");
    let mut changed = false;
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"[[")
            && let Some(end_rel) = text[index + 2..].find("]]")
        {
            let end = index + 2 + end_rel;
            let inner = &text[index + 2..end];
            let (target, rest) = match inner.split_once('|') {
                Some((target, alias)) => (target, Some(alias)),
                None => (inner, None),
            };
            let (target_path, anchor) = match target.split_once('#') {
                Some((path, anchor)) => (path, Some(anchor)),
                None => (target, None),
            };
            let trimmed = target_path.trim();
            let rewritten = rewrite_link_target(
                trimmed,
                file_path,
                old_dir,
                new_dir,
                &old_prefix,
                &new_prefix,
            )
            .unwrap_or_else(|| trimmed.to_owned());
            if rewritten != trimmed {
                changed = true;
            }
            out.push_str("[[");
            out.push_str(&rewritten);
            if let Some(anchor) = anchor {
                out.push('#');
                out.push_str(anchor);
            }
            if let Some(alias) = rest {
                out.push('|');
                out.push_str(alias);
            }
            out.push_str("]]");
            index = end + 2;
            continue;
        }
        if bytes[index..].starts_with(b"](")
            && let Some(end_rel) = text[index + 2..].find(')')
        {
            let end = index + 2 + end_rel;
            let target = text[index + 2..end].trim();
            let (before_title, title) = match target.split_once(' ') {
                Some((path, title)) => (path, Some(title)),
                None => (target, None),
            };
            let (path_part, anchor) = match before_title.split_once('#') {
                Some((path, anchor)) => (path, Some(anchor)),
                None => (before_title, None),
            };
            let rewritten = rewrite_link_target(
                path_part,
                file_path,
                old_dir,
                new_dir,
                &old_prefix,
                &new_prefix,
            )
            .unwrap_or_else(|| path_part.to_owned());
            if rewritten != path_part {
                changed = true;
            }
            out.push_str("](");
            out.push_str(&rewritten);
            if let Some(anchor) = anchor {
                out.push('#');
                out.push_str(anchor);
            }
            if let Some(title) = title {
                out.push(' ');
                out.push_str(title);
            }
            out.push(')');
            index = end + 1;
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or_default();
        out.push(ch);
        index += ch.len_utf8();
    }
    (out, changed)
}

struct RewrittenFile {
    old_abs: PathBuf,
    new_abs: Option<PathBuf>,
    original: Vec<u8>,
    rewritten: Vec<u8>,
}

fn directory_has_managed_assets(
    service: &MindSpaceService,
    directory: &str,
) -> MindSpaceResult<bool> {
    let prefix = format!("{directory}/");
    let assets = service
        .state()
        .list_assets(&service.space().space_id, false)?;
    Ok(assets.iter().any(|asset| {
        asset
            .storage_path
            .as_deref()
            .is_some_and(|path| path == directory || path.starts_with(&prefix))
    }))
}

fn move_directory_inner(
    service: &MindSpaceService,
    directory: &str,
    new_directory: &str,
    principal: &str,
    session_id: Option<&str>,
    action: &str,
    lease: &ScopeLease,
) -> MindSpaceResult<FileOperationOutcome> {
    let old_dir = validate_user_directory(directory)?;
    let new_dir = validate_user_directory(new_directory)?;
    if old_dir == new_dir {
        return Ok(FileOperationOutcome {
            status: "unchanged".to_owned(),
            action: action.to_owned(),
            path: Some(old_dir),
            ..FileOperationOutcome::default()
        });
    }
    if new_dir.starts_with(&format!("{old_dir}/")) {
        return Err(MindSpaceError::InvalidModel(
            "cannot move a directory into itself".to_owned(),
        ));
    }
    authorize_write(service, principal, &format!("{old_dir}/"))?;
    authorize_write(service, principal, &format!("{new_dir}/"))?;
    if directory_has_managed_assets(service, &old_dir)? {
        return Err(MindSpaceError::InvalidModel(
            "directory contains managed asset originals; moving it would break Asset ID storage paths"
                .to_owned(),
        ));
    }
    let vault = service.vault();
    let root = vault.canonical_root()?;
    let old_abs = vault.absolute_for_relative(&old_dir)?;
    let new_abs = vault.absolute_for_relative(&new_dir)?;
    if !old_abs.is_dir() {
        return Err(MindSpaceError::NotFound(format!(
            "directory does not exist: {old_dir}"
        )));
    }
    if path_exists_no_follow(&new_abs)? {
        return Ok(FileOperationOutcome {
            status: "conflicted".to_owned(),
            action: action.to_owned(),
            path: Some(new_dir),
            reason: Some("target directory already exists".to_owned()),
            ..FileOperationOutcome::default()
        });
    }
    let old_prefix = format!("{old_dir}/");
    let new_prefix = format!("{new_dir}/");
    let scan = vault.scan_markdown()?;
    let mut rewrites: Vec<RewrittenFile> = Vec::new();
    let mut outside_updates: Vec<RewrittenFile> = Vec::new();
    let mut affected_paths = Vec::new();
    for file in scan.files {
        let crate::vault::ScannedContent::Read { bytes, .. } = file.content else {
            continue;
        };
        let text = match String::from_utf8(bytes.clone()) {
            Ok(text) => text,
            Err(_) => continue,
        };
        let (rewritten, changed) = rewrite_links_in_text(&text, &file.path, &old_dir, &new_dir);
        let old_path_abs = root.join(&file.path);
        if let Some(suffix) = file.path.strip_prefix(&old_prefix) {
            affected_paths.push(file.path.clone());
            let new_file_abs = new_abs.join(suffix);
            let new_file_rel = format!("{new_prefix}{suffix}");
            if changed {
                rewrites.push(RewrittenFile {
                    old_abs: old_path_abs,
                    new_abs: Some(new_file_abs),
                    original: bytes,
                    rewritten: rewritten.into_bytes(),
                });
            }
            let _ = new_file_rel;
        } else if changed {
            outside_updates.push(RewrittenFile {
                old_abs: old_path_abs,
                new_abs: None,
                original: bytes,
                rewritten: rewritten.into_bytes(),
            });
        }
    }
    if let Some(parent) = new_abs.parent() {
        std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    std::fs::rename(&old_abs, &new_abs).map_err(|source| MindSpaceError::Io {
        path: old_abs.clone(),
        source,
    })?;
    let mut written: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let apply_writes = |rewrites: &[RewrittenFile],
                        written: &mut Vec<(PathBuf, Vec<u8>)>|
     -> MindSpaceResult<()> {
        for item in rewrites {
            let target = item.new_abs.clone().unwrap_or_else(|| item.old_abs.clone());
            write_bytes_atomic(&target, &item.rewritten)?;
            written.push((target.clone(), item.original.clone()));
            sync_parent(&target);
        }
        for item in &outside_updates {
            write_bytes_atomic(&item.old_abs, &item.rewritten)?;
            written.push((item.old_abs.clone(), item.original.clone()));
            sync_parent(&item.old_abs);
        }
        Ok(())
    };
    if let Err(error) = apply_writes(&rewrites, &mut written) {
        for (path, original) in written.iter().rev() {
            let _ = write_bytes_atomic(path, original);
        }
        let _ = std::fs::rename(&new_abs, &old_abs);
        sync_parent(&old_abs);
        return Err(error);
    }
    sync_parent(&new_abs);
    sync_parent(&old_abs);
    let report = service.reconcile_holding_lease(
        lease,
        chrono::Utc::now().timestamp(),
        &crate::model::now_utc_rfc3339(),
    )?;
    let result = FileOperationOutcome {
        status: "applied".to_owned(),
        action: action.to_owned(),
        path: Some(new_dir.clone()),
        affected_paths,
        ..FileOperationOutcome::default()
    };
    let _ = report;
    let _ = session_id;
    service.state().record_audit(
        Some(&service.space().space_id),
        Some("user"),
        if action == "rename_directory" {
            "user_directory_renamed"
        } else {
            "user_directory_moved"
        },
        Some("directory"),
        None,
        Some(&serde_json::json!({
            "old_path": old_dir,
            "new_path": new_dir,
            "affected": result.affected_paths,
        })),
        &crate::model::now_utc_rfc3339(),
    )?;
    Ok(result)
}

pub fn rename_directory(
    service: &MindSpaceService,
    directory: &str,
    new_name: &str,
    principal: &str,
    session_id: Option<&str>,
) -> MindSpaceResult<FileOperationOutcome> {
    let directory = validate_user_directory(directory)?;
    let name = validate_folder_name(new_name)?;
    let new_dir = join_relative(parent_of(&directory), &name);
    with_file_lease(service, |lease| {
        move_directory_inner(
            service,
            &directory,
            &new_dir,
            principal,
            session_id,
            "rename_directory",
            lease,
        )
    })
}

pub fn move_directory(
    service: &MindSpaceService,
    directory: &str,
    target_parent: &str,
    principal: &str,
    session_id: Option<&str>,
) -> MindSpaceResult<FileOperationOutcome> {
    let directory = validate_user_directory(directory)?;
    let parent = validate_user_directory(target_parent)?;
    let name = directory
        .rsplit('/')
        .next()
        .unwrap_or(&directory)
        .to_owned();
    let new_dir = format!("{parent}/{name}");
    with_file_lease(service, |lease| {
        move_directory_inner(
            service,
            &directory,
            &new_dir,
            principal,
            session_id,
            "move_directory",
            lease,
        )
    })
}

fn trash_paths(
    vault: &Vault,
    trash_id: &str,
    directory: bool,
) -> MindSpaceResult<(PathBuf, PathBuf)> {
    let root = vault.canonical_root()?;
    let area = if directory {
        root.join(".mindspace").join("trash").join("dirs")
    } else {
        root.join(".mindspace").join("trash").join("nodes")
    };
    std::fs::create_dir_all(&area).map_err(|source| MindSpaceError::Io {
        path: area.clone(),
        source,
    })?;
    let payload = if directory {
        area.join(trash_id)
    } else {
        area.join(format!("{trash_id}.md"))
    };
    let meta = area.join(format!("{trash_id}.json"));
    Ok((payload, meta))
}

pub fn delete_node(
    service: &MindSpaceService,
    node_id: &str,
    expected_hash: Option<&str>,
    expected_revision: Option<&str>,
    principal: &str,
    session_id: Option<&str>,
) -> MindSpaceResult<FileOperationOutcome> {
    with_file_lease(service, |lease| {
        let space_id = service.space().space_id.clone();
        let node = service
            .state()
            .get_node(&space_id, node_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
        if node.status == crate::model::NodeStatus::Deleted {
            return Ok(FileOperationOutcome {
                status: "unchanged".to_owned(),
                action: "delete_node".to_owned(),
                path: Some(node.path),
                node_id: Some(node.node_id),
                ..FileOperationOutcome::default()
            });
        }
        authorize_write(service, principal, &node.path)?;
        if let Some(conflict) = verify_node_base(service, &node, expected_hash, expected_revision)? {
            let mut conflict = conflict;
            conflict.action = "delete_node".to_owned();
            return Ok(conflict);
        }
        let absolute = service.vault().absolute_for_node_path(&node.path)?;
        let trash_id = crate::ids::new_id("op")?;
        let (payload, meta) = trash_paths(service.vault(), &trash_id, false)?;
        std::fs::rename(&absolute, &payload).map_err(|source| MindSpaceError::Io {
            path: absolute.clone(),
            source,
        })?;
        let now = crate::model::now_utc_rfc3339();
        let metadata = serde_json::json!({
            "kind": "node",
            "node_id": node.node_id,
            "original_path": node.path,
            "deleted_at": now,
            "session_id": session_id,
        });
        write_bytes_atomic(&meta, serde_json::to_string_pretty(&metadata)?.as_bytes())?;
        sync_parent(&payload);
        let report = service.reconcile_holding_lease(
            lease,
            chrono::Utc::now().timestamp(),
            &crate::model::now_utc_rfc3339(),
        )?;
        let _ = report;
        service.state().record_audit(
            Some(&space_id),
            Some("user"),
            "user_node_trashed",
            Some("node"),
            Some(&node.node_id),
            Some(&serde_json::json!({"path": node.path, "trash_id": trash_id})),
            &now,
        )?;
        Ok(FileOperationOutcome {
            status: "applied".to_owned(),
            action: "delete_node".to_owned(),
            path: Some(node.path),
            node_id: Some(node.node_id),
            trash_id: Some(trash_id),
            ..FileOperationOutcome::default()
        })
    })
}

pub fn delete_directory(
    service: &MindSpaceService,
    directory: &str,
    principal: &str,
    session_id: Option<&str>,
) -> MindSpaceResult<FileOperationOutcome> {
    let directory = validate_user_directory(directory)?;
    authorize_write(service, principal, &format!("{directory}/"))?;
    with_file_lease(service, |lease| {
        if directory_has_managed_assets(service, &directory)? {
            return Err(MindSpaceError::InvalidModel(
                "directory contains managed asset originals; delete or move assets through their own authority first"
                    .to_owned(),
            ));
        }
        let vault = service.vault();
        let absolute = vault.absolute_for_relative(&directory)?;
        if !absolute.is_dir() {
            return Err(MindSpaceError::NotFound(format!(
                "directory does not exist: {directory}"
            )));
        }
        let trash_id = crate::ids::new_id("op")?;
        let (payload, meta) = trash_paths(vault, &trash_id, true)?;
        std::fs::rename(&absolute, &payload).map_err(|source| MindSpaceError::Io {
            path: absolute.clone(),
            source,
        })?;
        let now = crate::model::now_utc_rfc3339();
        let metadata = serde_json::json!({
            "kind": "directory",
            "original_path": directory,
            "deleted_at": now,
            "session_id": session_id,
        });
        write_bytes_atomic(&meta, serde_json::to_string_pretty(&metadata)?.as_bytes())?;
        sync_parent(&payload);
        let report = service.reconcile_holding_lease(
            lease,
            chrono::Utc::now().timestamp(),
            &crate::model::now_utc_rfc3339(),
        )?;
        let _ = report;
        service.state().record_audit(
            Some(&service.space().space_id),
            Some("user"),
            "user_directory_trashed",
            Some("directory"),
            None,
            Some(&serde_json::json!({"path": directory, "trash_id": trash_id})),
            &now,
        )?;
        Ok(FileOperationOutcome {
            status: "applied".to_owned(),
            action: "delete_directory".to_owned(),
            path: Some(directory.clone()),
            trash_id: Some(trash_id),
            ..FileOperationOutcome::default()
        })
    })
}

pub fn restore_trash(
    service: &MindSpaceService,
    trash_id: &str,
    principal: &str,
) -> MindSpaceResult<FileOperationOutcome> {
    if crate::ids::validate_id("op", trash_id).is_err() {
        return Err(MindSpaceError::InvalidModel("invalid trash_id".to_owned()));
    }
    with_file_lease(service, |lease| {
        let vault = service.vault();
        let root = vault.canonical_root()?;
        let mut found: Option<(bool, PathBuf, PathBuf, serde_json::Value)> = None;
        for directory in [false, true] {
            let (payload, meta) = trash_paths(vault, trash_id, directory)?;
            if meta.is_file() && payload.exists() {
                let bytes = read_file_bounded(vault, &meta)?;
                let parsed: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
                    MindSpaceError::InvalidModel(format!("trash metadata: {error}"))
                })?;
                found = Some((directory, payload, meta, parsed));
                break;
            }
        }
        let Some((is_directory, payload, meta, metadata)) = found else {
            return Err(MindSpaceError::NotFound(format!("trash entry {trash_id}")));
        };
        let original_path = metadata
            .get("original_path")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| MindSpaceError::InvalidModel("trash metadata missing path".to_owned()))?
            .to_owned();
        let relative = if is_directory {
            validate_user_directory(&original_path)?
        } else {
            validate_markdown_path(&original_path)?
        };
        authorize_write(service, principal, &relative)?;
        let target = if is_directory {
            vault.absolute_for_relative(&relative)?
        } else {
            vault.absolute_for_node_path(&relative)?
        };
        if path_exists_no_follow(&target)? {
            return Ok(FileOperationOutcome {
                status: "conflicted".to_owned(),
                action: "restore_trash".to_owned(),
                path: Some(relative),
                reason: Some("original path is occupied; restore refused".to_owned()),
                trash_id: Some(trash_id.to_owned()),
                ..FileOperationOutcome::default()
            });
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        std::fs::rename(&payload, &target).map_err(|source| MindSpaceError::Io {
            path: payload.clone(),
            source,
        })?;
        let _ = std::fs::remove_file(&meta);
        sync_parent(&target);
        let report = service.reconcile_holding_lease(
            lease,
            chrono::Utc::now().timestamp(),
            &crate::model::now_utc_rfc3339(),
        )?;
        let _ = report;
        let node_id = metadata
            .get("node_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let _ = root;
        service.state().record_audit(
            Some(&service.space().space_id),
            Some("user"),
            "user_trash_restored",
            Some(if is_directory { "directory" } else { "node" }),
            node_id.as_deref(),
            Some(&serde_json::json!({"path": relative, "trash_id": trash_id})),
            &crate::model::now_utc_rfc3339(),
        )?;
        Ok(FileOperationOutcome {
            status: "applied".to_owned(),
            action: "restore_trash".to_owned(),
            path: Some(relative),
            node_id,
            trash_id: Some(trash_id.to_owned()),
            ..FileOperationOutcome::default()
        })
    })
}
