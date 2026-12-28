//! Direct user note creation, editing and revision restore.
//!
//! User-authored changes do not pass through AI proposal approval, but they
//! still enter the single `KnowledgeCommitAuthority` as an already-approved
//! user proposal: same path/secret/forget gates, CAS, durable commit intent,
//! revision blobs, audit and index convergence. No Vault path is ever accepted
//! from a client; only a validated directory, filename stem and Markdown body.

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::model::{BaseTarget, Change, ProposalKind, ProposalOrigin};
use crate::proposal::{CommitOutcome, ProposalDraft, create_user_proposal};
use crate::service::MindSpaceService;

const MAX_DIRECTORY_DEPTH: usize = 6;
const MAX_SEGMENT_CHARS: usize = 64;
const MAX_STEM_CHARS: usize = 80;
const MAX_TITLE_CHARS: usize = 200;
const MAX_CONTENT_BYTES: usize = 256 * 1024;
const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserNoteDraft {
    /// Relative Vault directory. `None` means the canonical Inbox directory.
    pub directory: Option<String>,
    /// Preferred filename stem (without `.md`). `None` derives one from title.
    pub filename: Option<String>,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserNoteOutcome {
    /// `applied`, `unchanged` or `conflicted`.
    pub status: String,
    pub node_id: Option<String>,
    pub path: String,
    /// New revision id when applied.
    pub revision_id: Option<String>,
    /// Resulting content hash for applied/unchanged, actual hash on conflict.
    pub content_hash: Option<String>,
    pub expected_hash: Option<String>,
    pub expected_revision_id: Option<String>,
    pub actual_revision_id: Option<String>,
    /// Resulting content when applied, or the current Vault content on conflict.
    pub content: Option<String>,
    pub reason: Option<String>,
}

impl UserNoteOutcome {
    pub fn is_applied(&self) -> bool {
        self.status == "applied"
    }

    pub fn is_conflicted(&self) -> bool {
        self.status == "conflicted"
    }
}

pub(crate) fn segment_is_safe(segment: &str, field: &str) -> MindSpaceResult<()> {
    if segment.is_empty() || segment == "." || segment == ".." {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} contains an empty or traversal segment"
        )));
    }
    if segment.starts_with('.') || segment.ends_with('.') {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} segment must not start or end with a dot"
        )));
    }
    if segment.chars().count() > MAX_SEGMENT_CHARS {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} segment exceeds {MAX_SEGMENT_CHARS} characters"
        )));
    }
    if segment.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
    }) {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} segment contains a path separator, control or platform-illegal character"
        )));
    }
    if segment.nfc().collect::<String>() != segment {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} segment must be Unicode NFC normalized"
        )));
    }
    let upper = segment.to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&upper.as_str()) {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} segment `{segment}` is a reserved platform name"
        )));
    }
    Ok(())
}

/// Validate a user-chosen relative directory (never an absolute path).
pub fn validate_user_directory(raw: &str) -> MindSpaceResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "directory must not be empty".to_owned(),
        ));
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') {
        return Err(MindSpaceError::InvalidModel(
            "directory must be a relative Vault path with `/` separators".to_owned(),
        ));
    }
    let trimmed = trimmed.trim_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.is_empty() || segments.len() > MAX_DIRECTORY_DEPTH {
        return Err(MindSpaceError::InvalidModel(format!(
            "directory must contain 1..={MAX_DIRECTORY_DEPTH} segments"
        )));
    }
    for segment in &segments {
        segment_is_safe(segment, "directory")?;
    }
    Ok(segments.join("/"))
}

pub fn validate_user_filename_stem(raw: &str) -> MindSpaceResult<String> {
    let trimmed = raw.trim();
    let stem = trimmed.strip_suffix(".md").unwrap_or(trimmed);
    if stem.is_empty() || stem.len() > 200 || stem.chars().count() > MAX_STEM_CHARS {
        return Err(MindSpaceError::InvalidModel(format!(
            "filename stem must be non-empty and within {MAX_STEM_CHARS} characters"
        )));
    }
    if stem.nfc().collect::<String>() != stem {
        return Err(MindSpaceError::InvalidModel(
            "filename stem must be Unicode NFC normalized".to_owned(),
        ));
    }
    if stem.starts_with('.') || stem.ends_with('.') || stem.contains("..") {
        return Err(MindSpaceError::InvalidModel(
            "filename stem must not start/end with a dot or contain `..`".to_owned(),
        ));
    }
    if stem.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
    }) {
        return Err(MindSpaceError::InvalidModel(
            "filename stem contains a path separator, control or platform-illegal character"
                .to_owned(),
        ));
    }
    let base = stem
        .split('.')
        .next()
        .unwrap_or(stem)
        .trim()
        .to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&base.as_str()) {
        return Err(MindSpaceError::InvalidModel(format!(
            "filename stem `{stem}` is a reserved platform name"
        )));
    }
    if stem.eq_ignore_ascii_case("home") || stem == "首页" {
        return Err(MindSpaceError::InvalidModel(
            "filename stem collides with the Vault home file".to_owned(),
        ));
    }
    Ok(stem.to_owned())
}

fn validate_title(title: &str) -> MindSpaceResult<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "note title must not be empty".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(MindSpaceError::InvalidModel(format!(
            "note title exceeds {MAX_TITLE_CHARS} characters"
        )));
    }
    if trimmed
        .chars()
        .any(|character| character.is_control() && character != '\t')
    {
        return Err(MindSpaceError::InvalidModel(
            "note title must not contain control characters".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Render a new note document with authoritative MKP identity frontmatter.
/// The user's body text is preserved verbatim beneath the title heading.
pub fn render_user_note(
    space_id: &str,
    node_id: &str,
    title: &str,
    body: &str,
    now: &str,
) -> MindSpaceResult<String> {
    let title = validate_title(title)?;
    if body.trim().is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "note content must not be empty".to_owned(),
        ));
    }
    if body.len() > MAX_CONTENT_BYTES {
        return Err(MindSpaceError::InvalidModel(format!(
            "note content exceeds {MAX_CONTENT_BYTES} bytes"
        )));
    }
    let mut mapping = serde_yaml::Mapping::new();
    let mut insert = |key: &str, value: serde_yaml::Value| {
        mapping.insert(serde_yaml::Value::String(key.to_owned()), value);
    };
    insert("mkp_version", serde_yaml::Value::Number(1.into()));
    insert("mkp_space", serde_yaml::Value::String(space_id.to_owned()));
    insert("mkp_node", serde_yaml::Value::String(node_id.to_owned()));
    insert("mkp_type", serde_yaml::Value::String("note".to_owned()));
    insert("mkp_title", serde_yaml::Value::String(title.clone()));
    insert("mkp_status", serde_yaml::Value::String("active".to_owned()));
    insert("mkp_created", serde_yaml::Value::String(now.to_owned()));
    insert("mkp_updated", serde_yaml::Value::String(now.to_owned()));
    let yaml = serde_yaml::to_string(&mapping)
        .map_err(|error| MindSpaceError::InvalidModel(format!("frontmatter encode: {error}")))?;
    let trimmed = body.trim_end();
    let content = if trimmed.trim_start().starts_with('#') {
        format!("---\n{yaml}---\n{trimmed}\n")
    } else {
        format!("---\n{yaml}---\n# {title}\n\n{trimmed}\n")
    };
    crate::secret::ensure_no_secret(&content)
        .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
    crate::markdown::parse_document(&content)?;
    Ok(content)
}

pub(crate) fn authorize_write(
    service: &MindSpaceService,
    principal: &str,
    path: &str,
) -> MindSpaceResult<()> {
    let space = service.space();
    let policy = match space.default_policy_id.as_deref() {
        Some(policy_id) => service.state().get_access_policy(policy_id)?,
        None => None,
    };
    let Some(policy) = policy else {
        return Err(MindSpaceError::Forbidden(
            "space has no access policy for write authorization".to_owned(),
        ));
    };
    if !policy.allows(principal, "write", Some(path)) {
        return Err(MindSpaceError::Forbidden(format!(
            "principal {principal} may not write {path} in space {}",
            space.space_id
        )));
    }
    Ok(())
}

fn read_current_content(service: &MindSpaceService, path: &str) -> Option<String> {
    let bytes = service.vault().read_node_file(path).ok()?.0;
    if bytes.len() as u64 > service.config().max_markdown_bytes {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn current_file_hash(service: &MindSpaceService, path: &str) -> Option<String> {
    service.vault().file_hash(path).ok().flatten()
}

fn conflicted(
    node_id: Option<String>,
    path: String,
    expected_hash: Option<String>,
    expected_revision_id: Option<String>,
    actual_hash: Option<String>,
    actual_revision_id: Option<String>,
    current_content: Option<String>,
    reason: String,
) -> UserNoteOutcome {
    UserNoteOutcome {
        status: "conflicted".to_owned(),
        node_id,
        path,
        revision_id: None,
        content_hash: actual_hash,
        expected_hash,
        expected_revision_id,
        actual_revision_id,
        content: current_content,
        reason: Some(reason),
    }
}

fn map_commit_outcome(
    service: &MindSpaceService,
    outcome: CommitOutcome,
    node_id: Option<&str>,
    path: &str,
    expected_hash: Option<&str>,
    expected_revision_id: Option<&str>,
) -> UserNoteOutcome {
    match outcome {
        CommitOutcome::Applied {
            proposal,
            revision_id,
        } => {
            let resolved_node_id = match &proposal.changes[0] {
                Change::WriteNode { node_id, .. } => node_id.clone().unwrap_or_default(),
                Change::ReplaceNode { node_id, .. } => node_id.clone(),
                _ => node_id.unwrap_or_default().to_owned(),
            };
            let node = service
                .state()
                .get_node(&service.space().space_id, &resolved_node_id)
                .ok()
                .flatten();
            let content_hash = node
                .as_ref()
                .map(|node| node.content_hash.clone())
                .unwrap_or_default();
            let content = read_current_content(service, path);
            UserNoteOutcome {
                status: "applied".to_owned(),
                node_id: Some(resolved_node_id),
                path: path.to_owned(),
                revision_id: Some(revision_id),
                content_hash: Some(content_hash),
                expected_hash: expected_hash.map(str::to_owned),
                expected_revision_id: expected_revision_id.map(str::to_owned),
                actual_revision_id: node.map(|node| node.current_revision_id),
                content,
                reason: None,
            }
        }
        CommitOutcome::AlreadyApplied { .. } => {
            let node = node_id.and_then(|id| {
                service
                    .state()
                    .get_node(&service.space().space_id, id)
                    .ok()
                    .flatten()
            });
            UserNoteOutcome {
                status: "unchanged".to_owned(),
                node_id: node_id.map(str::to_owned),
                path: path.to_owned(),
                revision_id: node.as_ref().map(|node| node.current_revision_id.clone()),
                content_hash: node.as_ref().map(|node| node.content_hash.clone()),
                expected_hash: expected_hash.map(str::to_owned),
                expected_revision_id: expected_revision_id.map(str::to_owned),
                actual_revision_id: node.as_ref().map(|node| node.current_revision_id.clone()),
                content: read_current_content(service, path),
                reason: None,
            }
        }
        CommitOutcome::Conflicted {
            proposal,
            actual_hash,
        } => {
            let node = node_id.and_then(|id| {
                service
                    .state()
                    .get_node(&service.space().space_id, id)
                    .ok()
                    .flatten()
            });
            let reason = proposal
                .last_error
                .clone()
                .unwrap_or_else(|| "commit conflict".to_owned());
            let actual = actual_hash.or_else(|| current_file_hash(service, path));
            conflicted(
                node_id
                    .map(str::to_owned)
                    .or_else(|| proposal.changes[0].target_node_id().map(str::to_owned)),
                path.to_owned(),
                expected_hash.map(str::to_owned),
                expected_revision_id.map(str::to_owned),
                actual.clone(),
                node.as_ref().map(|node| node.current_revision_id.clone()),
                read_current_content(service, path),
                reason,
            )
        }
    }
}

fn commit_user_proposal(
    service: &MindSpaceService,
    draft: ProposalDraft,
    principal: &str,
    now: &str,
) -> MindSpaceResult<UserNoteOutcome> {
    let space_id = service.space().space_id.clone();
    let expected_hash = match draft.changes.first() {
        Some(Change::ReplaceNode { base_hash, .. }) => base_hash.clone(),
        _ => None,
    };
    let expected_revision = match draft.changes.first() {
        Some(Change::ReplaceNode { base_revision, .. }) => base_revision.clone(),
        _ => None,
    };
    let path = match draft.changes.first() {
        Some(Change::WriteNode { path, .. }) => path.clone(),
        Some(Change::ReplaceNode { node_id, .. }) => service
            .state()
            .get_node(&space_id, node_id)?
            .map(|node| node.path)
            .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?,
        _ => String::new(),
    };
    let node_id = match draft.changes.first() {
        Some(Change::WriteNode { node_id, .. }) => node_id.clone(),
        Some(Change::ReplaceNode { node_id, .. }) => Some(node_id.clone()),
        _ => None,
    };
    let proposal = create_user_proposal(service.state(), &space_id, draft, principal, now)?;
    let outcome = service.commit_proposal(&proposal.proposal_id)?;
    let mapped = map_commit_outcome(
        service,
        outcome,
        node_id.as_deref(),
        &path,
        expected_hash.as_deref(),
        expected_revision.as_deref(),
    );
    let audit_action = match draft_kind_label(&proposal.kind) {
        "create_node" => "user_note_created",
        "restore_revision" => "revision_restored",
        _ => "user_note_updated",
    };
    service.state().record_audit(
        Some(&space_id),
        Some("user"),
        audit_action,
        Some("node"),
        mapped.node_id.as_deref(),
        Some(&serde_json::json!({
            "path": mapped.path,
            "status": mapped.status,
            "revision_id": mapped.revision_id,
            "content_hash": mapped.content_hash,
            "proposal_id": proposal.proposal_id,
            "reason": mapped.reason,
        })),
        now,
    )?;
    Ok(mapped)
}

fn draft_kind_label(kind: &ProposalKind) -> &'static str {
    kind.as_str()
}

/// Create a new Markdown note directly as the user. Directory/filename are
/// validated host-side; no absolute Vault path is accepted.
pub fn create_user_note(
    service: &MindSpaceService,
    draft: UserNoteDraft,
    principal: &str,
    session_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<UserNoteOutcome> {
    create_user_note_inner(service, draft, principal, principal, session_id, now)
}

/// Create a user note on behalf of a trusted non-owner principal that inherits
/// the ordinary Agent's effective knowledge authority in this Space.
///
/// Authorization is the Space owner's policy (the same authority an ordinary
/// interactive Chat uses); the actor recorded on the proposal and revision
/// stays `actor_principal`, so provenance is not disguised as the human user.
pub fn create_user_note_as(
    service: &MindSpaceService,
    draft: UserNoteDraft,
    actor_principal: &str,
    session_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<UserNoteOutcome> {
    let authorized_as = service.space().principal_id.clone();
    create_user_note_inner(
        service,
        draft,
        &authorized_as,
        actor_principal,
        session_id,
        now,
    )
}

fn create_user_note_inner(
    service: &MindSpaceService,
    draft: UserNoteDraft,
    auth_principal: &str,
    actor_principal: &str,
    session_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<UserNoteOutcome> {
    let layout = service.layout();
    let directory = match draft.directory.as_deref() {
        Some(directory) if !directory.trim().is_empty() => validate_user_directory(directory)?,
        _ => crate::layout::VaultSystemDir::Inbox
            .dir_name(layout)
            .to_owned(),
    };
    let title = validate_title(&draft.title)?;
    let stem = match draft.filename.as_deref() {
        Some(filename) if !filename.trim().is_empty() => validate_user_filename_stem(filename)?,
        _ => validate_user_filename_stem(&title)?,
    };
    let path = format!("{directory}/{stem}.md");
    crate::model::validate_markdown_path(&path)?;
    authorize_write(service, auth_principal, &path)?;

    let space_id = service.space().space_id.clone();
    let existing_node = service.state().get_node_by_path(&space_id, &path)?;
    let absolute = service.vault().absolute_for_node_path(&path)?;
    let normalized_key = path.nfc().collect::<String>().to_lowercase();
    let normalized_collision = service
        .state()
        .list_nodes(&space_id, false)?
        .into_iter()
        .find(|node| node.path.nfc().collect::<String>().to_lowercase() == normalized_key);
    if let Some(node) = existing_node.or(normalized_collision) {
        return Ok(conflicted(
            Some(node.node_id.clone()),
            path.clone(),
            None,
            None,
            current_file_hash(service, &node.path),
            Some(node.current_revision_id.clone()),
            read_current_content(service, &node.path),
            format!(
                "target path {path} is already owned by node {}",
                node.node_id
            ),
        ));
    }
    if absolute.exists() {
        return Ok(conflicted(
            None,
            path.clone(),
            None,
            None,
            current_file_hash(service, &path),
            None,
            read_current_content(service, &path),
            format!("target path {path} already exists in the Vault"),
        ));
    }

    let node_id = crate::ids::new_id("nd")?;
    let content = render_user_note(&space_id, &node_id, &title, &draft.content, now)?;
    if content.len() as u64 > service.config().max_markdown_bytes {
        return Err(MindSpaceError::InvalidModel(format!(
            "note exceeds maximum markdown size {}",
            service.config().max_markdown_bytes
        )));
    }
    let draft = ProposalDraft {
        kind: ProposalKind::CreateNode,
        origin: ProposalOrigin {
            actor: "user".to_owned(),
            operation_id: None,
            session_id: session_id.map(str::to_owned),
            model: None,
        },
        risk: crate::model::ProposalRisk::RequiresApproval,
        base_targets: vec![BaseTarget {
            node_id: Some(node_id.clone()),
            path: Some(path.clone()),
            base_revision_id: None,
            base_content_hash: None,
        }],
        changes: vec![Change::WriteNode {
            node_id: Some(node_id),
            path,
            content,
            base_hash: None,
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: Vec::new(),
        supersedes: None,
    };
    commit_user_proposal(service, draft, actor_principal, now)
}

fn verify_base(
    service: &MindSpaceService,
    node: &crate::model::Node,
    expected_hash: Option<&str>,
    expected_revision: Option<&str>,
) -> MindSpaceResult<Option<UserNoteOutcome>> {
    let actual_file_hash = current_file_hash(service, &node.path);
    let content = read_current_content(service, &node.path);
    let conflict = |reason: String, actual_hash: Option<String>, expected_hash: Option<String>| {
        Ok(Some(conflicted(
            Some(node.node_id.clone()),
            node.path.clone(),
            expected_hash,
            expected_revision.map(str::to_owned),
            actual_hash,
            Some(node.current_revision_id.clone()),
            content.clone(),
            reason,
        )))
    };
    if let Some(expected) = expected_hash
        && expected != node.content_hash
    {
        return conflict(
            format!(
                "note content hash {} does not match expected {expected}",
                node.content_hash
            ),
            Some(node.content_hash.clone()),
            expected_hash.map(str::to_owned),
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
            Some(node.content_hash.clone()),
            expected_hash.map(str::to_owned),
        );
    }
    if actual_file_hash.as_deref() != Some(node.content_hash.as_str()) {
        return conflict(
            "Vault file bytes no longer match the recorded node hash".to_owned(),
            actual_file_hash,
            Some(node.content_hash.clone()),
        );
    }
    Ok(None)
}

/// Replace an existing note's content with user-authored Markdown. Requires
/// the inspected base hash + revision; a changed file or state is reported as
/// a conflict and never overwritten.
pub fn update_user_note(
    service: &MindSpaceService,
    node_id: &str,
    expected_hash: &str,
    expected_revision_id: &str,
    content: &str,
    principal: &str,
    session_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<UserNoteOutcome> {
    let space_id = service.space().space_id.clone();
    let node = service
        .state()
        .get_node(&space_id, node_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
    authorize_write(service, principal, &node.path)?;
    if node.status == crate::model::NodeStatus::Deleted {
        return Err(MindSpaceError::Conflict(format!(
            "node {node_id} is deleted"
        )));
    }
    if let Some(conflict) = verify_base(
        service,
        &node,
        Some(expected_hash),
        Some(expected_revision_id),
    )? {
        return Ok(conflict);
    }
    if content.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "note content must not be empty".to_owned(),
        ));
    }
    if content.len() as u64 > service.config().max_markdown_bytes {
        return Err(MindSpaceError::InvalidModel(format!(
            "note exceeds maximum markdown size {}",
            service.config().max_markdown_bytes
        )));
    }
    let new_hash = crate::exchange::hash_bytes(content.as_bytes());
    if new_hash == node.content_hash {
        return Ok(UserNoteOutcome {
            status: "unchanged".to_owned(),
            node_id: Some(node.node_id.clone()),
            path: node.path.clone(),
            revision_id: Some(node.current_revision_id.clone()),
            content_hash: Some(node.content_hash.clone()),
            expected_hash: Some(expected_hash.to_owned()),
            expected_revision_id: Some(expected_revision_id.to_owned()),
            actual_revision_id: Some(node.current_revision_id.clone()),
            content: read_current_content(service, &node.path),
            reason: None,
        });
    }
    let draft = ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: "user".to_owned(),
            operation_id: None,
            session_id: session_id.map(str::to_owned),
            model: None,
        },
        risk: crate::model::ProposalRisk::RequiresApproval,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::ReplaceNode {
            node_id: node.node_id.clone(),
            content: content.to_owned(),
            base_hash: Some(node.content_hash.clone()),
            base_revision: Some(node.current_revision_id.clone()),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: Vec::new(),
        supersedes: None,
    };
    commit_user_proposal(service, draft, principal, now)
}

/// Restore an earlier revision's content as a new revision (never rewrites
/// history). Requires the same base CAS as an edit.
#[allow(clippy::too_many_arguments)]
pub fn restore_user_revision(
    service: &MindSpaceService,
    node_id: &str,
    revision_id: &str,
    expected_hash: &str,
    expected_revision_id: &str,
    principal: &str,
    session_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<UserNoteOutcome> {
    let space_id = service.space().space_id.clone();
    let node = service
        .state()
        .get_node(&space_id, node_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("node {node_id}")))?;
    authorize_write(service, principal, &node.path)?;
    if node.status == crate::model::NodeStatus::Deleted {
        return Err(MindSpaceError::Conflict(format!(
            "node {node_id} is deleted"
        )));
    }
    let revision = service
        .state()
        .get_revision(&space_id, revision_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("revision {revision_id}")))?;
    if revision.node_id != node.node_id {
        return Err(MindSpaceError::Conflict(format!(
            "revision {revision_id} belongs to node {}, not {node_id}",
            revision.node_id
        )));
    }
    if let Some(conflict) = verify_base(
        service,
        &node,
        Some(expected_hash),
        Some(expected_revision_id),
    )? {
        return Ok(conflict);
    }
    let bytes = service.blobs().get(&revision.content_hash)?;
    let content = String::from_utf8(bytes).map_err(|_| {
        MindSpaceError::Blob(format!("revision {revision_id} blob is not valid UTF-8"))
    })?;
    let new_hash = crate::exchange::hash_bytes(content.as_bytes());
    if new_hash == node.content_hash {
        return Ok(UserNoteOutcome {
            status: "unchanged".to_owned(),
            node_id: Some(node.node_id.clone()),
            path: node.path.clone(),
            revision_id: Some(node.current_revision_id.clone()),
            content_hash: Some(node.content_hash.clone()),
            expected_hash: Some(expected_hash.to_owned()),
            expected_revision_id: Some(expected_revision_id.to_owned()),
            actual_revision_id: Some(node.current_revision_id.clone()),
            content: read_current_content(service, &node.path),
            reason: Some("selected revision matches current content".to_owned()),
        });
    }
    let draft = ProposalDraft {
        kind: ProposalKind::RestoreRevision,
        origin: ProposalOrigin {
            actor: "user".to_owned(),
            operation_id: None,
            session_id: session_id.map(str::to_owned),
            model: None,
        },
        risk: crate::model::ProposalRisk::RequiresApproval,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::ReplaceNode {
            node_id: node.node_id.clone(),
            content,
            base_hash: Some(node.content_hash.clone()),
            base_revision: Some(node.current_revision_id.clone()),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: Vec::new(),
        supersedes: None,
    };
    let _ = revision;
    commit_user_proposal(service, draft, principal, now)
}

/// Shared read-only check used by callers that need to verify a note's
/// inspected base before offering an action.
pub fn note_base_is_current(
    service: &MindSpaceService,
    node: &crate::model::Node,
) -> MindSpaceResult<bool> {
    let actual = current_file_hash(service, &node.path);
    Ok(actual.as_deref() == Some(node.content_hash.as_str()))
}
