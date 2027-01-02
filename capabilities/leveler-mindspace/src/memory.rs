//! Unified long-term memory notes stored as MindSpace Vault Markdown.
//!
//! Memory facts live under the fixed English directory `06-Memory/` and use
//! the existing MKP frontmatter and commit authority. Scope and category are
//! derived from the Vault path; file content never grants access.
//!
//! Scope layout:
//!   `06-Memory/<Category>/…`                              Global
//!   `06-Memory/Projects/<project-key>/<Category>/…`       Project
//!   `06-Memory/Bots/<bot-id>/<Category>/…`                Bot
//!   `06-Memory/Bots/<bot-id>/Projects/<key>/<Category>/…` Bot × Project
//!
//! Host writes go through a low-risk proposal that the commit authority
//! applies immediately (explicit remembers and stated capture facts need no
//! knowledge-approval round). Automatic capture/Dream writes stay subject to
//! forget suppression; an explicit user re-provide may release it.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::model::{
    BaseTarget, Change, EvidenceLevel, Node, NodeStatus, NodeTrust, ProposalKind, ProposalOrigin,
    ProposalRisk, RelationStatus, RelationType, Source, SourceKind, SourceStatus,
    validate_markdown_path,
};
use crate::proposal::ProposalDraft;
use crate::secret::ensure_no_secret;
use crate::service::{MindSpaceService, RecallResult};

/// Fixed top-level Vault directory for long-term memory notes.
pub const MEMORY_DIR: &str = "06-Memory";

const MAX_SEGMENT_CHARS: usize = 64;
const MAX_STEM_CHARS: usize = 80;
const MAX_TITLE_CHARS: usize = 200;
const MAX_BODY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCategory {
    Profile,
    Preferences,
    Relationships,
    Experiences,
    Decisions,
    Daily,
    Archive,
    General,
}

impl MemoryCategory {
    pub const ALL: [Self; 8] = [
        Self::Profile,
        Self::Preferences,
        Self::Relationships,
        Self::Experiences,
        Self::Decisions,
        Self::Daily,
        Self::Archive,
        Self::General,
    ];

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::Preferences => "Preferences",
            Self::Relationships => "Relationships",
            Self::Experiences => "Experiences",
            Self::Decisions => "Decisions",
            Self::Daily => "Daily",
            Self::Archive => "Archive",
            Self::General => "General",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Preferences => "preferences",
            Self::Relationships => "relationships",
            Self::Experiences => "experiences",
            Self::Decisions => "decisions",
            Self::Daily => "daily",
            Self::Archive => "archive",
            Self::General => "general",
        }
    }

    pub fn from_dir_segment(segment: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|category| category.dir_name() == segment)
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        Self::ALL
            .into_iter()
            .find(|category| category.as_str() == value)
            .ok_or_else(|| {
                MindSpaceError::InvalidModel(format!("unknown memory category: {value}"))
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    Project { project_key: String },
    Bot { bot_id: String },
    BotProject { bot_id: String, project_key: String },
}

impl MemoryScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project { .. } => "project",
            Self::Bot { .. } => "bot",
            Self::BotProject { .. } => "bot_project",
        }
    }

    fn validate_segments(&self) -> MindSpaceResult<()> {
        match self {
            Self::Global => Ok(()),
            Self::Project { project_key } => validate_segment(project_key, "project_key"),
            Self::Bot { bot_id } => validate_segment(bot_id, "bot_id"),
            Self::BotProject {
                bot_id,
                project_key,
            } => {
                validate_segment(bot_id, "bot_id")?;
                validate_segment(project_key, "project_key")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryPathInfo {
    pub scope: MemoryScope,
    pub category: MemoryCategory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryNoteDraft {
    pub scope: MemoryScope,
    pub category: MemoryCategory,
    pub title: String,
    pub filename: Option<String>,
    pub body: String,
    pub status: NodeStatus,
    pub trust: NodeTrust,
    pub source_ids: Vec<String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub node_id: Option<String>,
    pub supersedes: Option<String>,
}

impl MemoryNoteDraft {
    pub fn new(scope: MemoryScope, category: MemoryCategory, title: &str, body: &str) -> Self {
        Self {
            scope,
            category,
            title: title.to_owned(),
            filename: None,
            body: body.to_owned(),
            status: NodeStatus::Active,
            trust: NodeTrust::UserAuthored,
            source_ids: Vec::new(),
            valid_from: None,
            valid_until: None,
            tags: Vec::new(),
            aliases: Vec::new(),
            node_id: None,
            supersedes: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryActor {
    pub principal: String,
    pub actor: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
}

impl MemoryActor {
    pub fn user() -> Self {
        Self {
            principal: "usr_local".to_owned(),
            actor: "user".to_owned(),
            session_id: None,
            model: None,
        }
    }

    pub fn new(actor: &str, principal: &str) -> Self {
        Self {
            principal: principal.to_owned(),
            actor: actor.to_owned(),
            session_id: None,
            model: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryNoteOutcome {
    pub status: String,
    pub node_id: Option<String>,
    pub path: String,
    pub revision_id: Option<String>,
    pub content_hash: Option<String>,
    pub reason: Option<String>,
}

impl MemoryNoteOutcome {
    pub fn applied(&self) -> bool {
        self.status == "applied" || self.status == "unchanged" || self.status == "existing"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryNode {
    pub node: Node,
    pub scope: MemoryScope,
    pub category: MemoryCategory,
}

fn validate_segment(segment: &str, field: &str) -> MindSpaceResult<()> {
    if segment.is_empty() || segment == "." || segment == ".." {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} contains an empty or traversal segment"
        )));
    }
    if segment.starts_with('.') || segment.ends_with('.') {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} must not start or end with a dot"
        )));
    }
    if segment.chars().count() > MAX_SEGMENT_CHARS {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} exceeds {MAX_SEGMENT_CHARS} characters"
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
            "{field} contains a path separator, control or platform-illegal character"
        )));
    }
    if segment.nfc().collect::<String>() != segment {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} must be Unicode NFC normalized"
        )));
    }
    Ok(())
}

fn validate_stem(stem: &str) -> MindSpaceResult<()> {
    if stem.is_empty() || stem.chars().count() > MAX_STEM_CHARS {
        return Err(MindSpaceError::InvalidModel(format!(
            "memory filename stem must be non-empty and within {MAX_STEM_CHARS} characters"
        )));
    }
    if stem.starts_with('.') || stem.ends_with('.') || stem.contains("..") {
        return Err(MindSpaceError::InvalidModel(
            "memory filename stem must not start/end with a dot or contain `..`".to_owned(),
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
            "memory filename stem contains a path separator, control or platform-illegal character"
                .to_owned(),
        ));
    }
    if stem.nfc().collect::<String>() != stem {
        return Err(MindSpaceError::InvalidModel(
            "memory filename stem must be Unicode NFC normalized".to_owned(),
        ));
    }
    Ok(())
}

/// Derive a readable filename stem from a memory title. Keeps CJK/Unicode
/// alphanumerics, collapses everything else into single dashes and bounds the
/// length so a long sentence still yields a stable, valid filename.
pub fn derive_memory_stem(title: &str) -> String {
    let mut stem = String::new();
    let mut last_dash = false;
    for character in title.chars() {
        if character.is_alphanumeric() || character == '_' {
            stem.push(character);
            last_dash = false;
        } else if !last_dash {
            stem.push('-');
            last_dash = true;
        }
    }
    let normalized: String = stem.nfc().collect();
    let trimmed = normalized.trim_matches(['-', '.', ' ']);
    let bounded: String = trimmed.chars().take(48).collect();
    let bounded = bounded.trim_end_matches(['-', '.', ' ']).to_owned();
    if bounded.is_empty() {
        "memory".to_owned()
    } else {
        bounded
    }
}

pub fn is_memory_tree(path: &str) -> bool {
    path == MEMORY_DIR || path.starts_with("06-Memory/")
}

/// Scope + category derived from a Vault path. Returns `None` for invalid,
/// traversal or malformed `06-Memory/` layouts so callers fail closed instead
/// of exposing them through recall or listing.
pub fn classify_memory_path(path: &str) -> Option<MemoryPathInfo> {
    if validate_markdown_path(path).is_err() {
        return None;
    }
    let rest = path.strip_prefix("06-Memory/")?;
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.is_empty() || segments.len() > 8 {
        return None;
    }
    let first = segments[0];
    match first {
        "Projects" => {
            if segments.len() < 3 {
                return None;
            }
            let project_key = segments[1];
            if validate_segment(project_key, "project_key").is_err() {
                return None;
            }
            let after = &segments[2..];
            let category = memory_category_from(after);
            Some(MemoryPathInfo {
                scope: MemoryScope::Project {
                    project_key: project_key.to_owned(),
                },
                category,
            })
        }
        "Bots" => {
            if segments.len() < 3 {
                return None;
            }
            let bot_id = segments[1];
            if validate_segment(bot_id, "bot_id").is_err() {
                return None;
            }
            let after_bot = &segments[2..];
            if after_bot.first() == Some(&"Projects") {
                if after_bot.len() >= 3 {
                    let project_key = after_bot[1];
                    if validate_segment(project_key, "project_key").is_err() {
                        return None;
                    }
                    let after = &after_bot[2..];
                    Some(MemoryPathInfo {
                        scope: MemoryScope::BotProject {
                            bot_id: bot_id.to_owned(),
                            project_key: project_key.to_owned(),
                        },
                        category: memory_category_from(after),
                    })
                } else {
                    Some(MemoryPathInfo {
                        scope: MemoryScope::Bot {
                            bot_id: bot_id.to_owned(),
                        },
                        category: MemoryCategory::General,
                    })
                }
            } else {
                Some(MemoryPathInfo {
                    scope: MemoryScope::Bot {
                        bot_id: bot_id.to_owned(),
                    },
                    category: memory_category_from(after_bot),
                })
            }
        }
        _ => Some(MemoryPathInfo {
            scope: MemoryScope::Global,
            category: memory_category_from(&segments),
        }),
    }
}

/// Category from the directory segments beneath a scope root: the first
/// segment counts only when it is a known category directory AND there is at
/// least one further segment (the note file). Unknown directories are General.
fn memory_category_from(segments: &[&str]) -> MemoryCategory {
    if segments.len() >= 2
        && let Some(category) = MemoryCategory::from_dir_segment(segments[0])
    {
        return category;
    }
    MemoryCategory::General
}

pub fn memory_scope_prefix(scope: &MemoryScope) -> String {
    match scope {
        MemoryScope::Global => MEMORY_DIR.to_owned(),
        MemoryScope::Project { project_key } => {
            format!("{MEMORY_DIR}/Projects/{project_key}")
        }
        MemoryScope::Bot { bot_id } => format!("{MEMORY_DIR}/Bots/{bot_id}"),
        MemoryScope::BotProject {
            bot_id,
            project_key,
        } => format!("{MEMORY_DIR}/Bots/{bot_id}/Projects/{project_key}"),
    }
}

pub fn memory_note_path(
    scope: &MemoryScope,
    category: MemoryCategory,
    stem: &str,
) -> MindSpaceResult<String> {
    scope.validate_segments()?;
    validate_stem(stem)?;
    let path = format!(
        "{}/{}/{stem}.md",
        memory_scope_prefix(scope),
        category.dir_name()
    );
    validate_markdown_path(&path)?;
    let info = classify_memory_path(&path)
        .ok_or_else(|| MindSpaceError::InvalidModel(format!("invalid memory path {path}")))?;
    if &info.scope != scope || info.category != category {
        return Err(MindSpaceError::InvalidModel(format!(
            "memory path {path} does not round-trip its scope/category"
        )));
    }
    Ok(path)
}

pub fn node_memory_info(node: &Node) -> Option<MemoryPathInfo> {
    classify_memory_path(&node.path)
}

/// Whether an actor may write memory notes in `scope`.
///
/// - `user` is the Vault owner and may manage every memory scope.
/// - `bot:<id>` may write only its own Bot and Bot × Project scopes; a Bot
///   never writes global user memory or another Bot's scope.
/// - `agent`, `capture` and `dream` write only Global/Project memory; Bot
///   session capture uses the Bot actor.
pub fn actor_may_write_scope(actor: &str, scope: &MemoryScope) -> bool {
    if actor == "user" {
        return true;
    }
    if let Some(bot_id) = actor.strip_prefix("bot:") {
        return match scope {
            MemoryScope::Bot { bot_id: owner } | MemoryScope::BotProject { bot_id: owner, .. } => {
                owner == bot_id
            }
            MemoryScope::Global | MemoryScope::Project { .. } => false,
        };
    }
    matches!(actor, "agent" | "capture" | "dream" | "policy" | "system")
        && matches!(scope, MemoryScope::Global | MemoryScope::Project { .. })
}

fn validate_title(title: &str) -> MindSpaceResult<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "memory title must not be empty".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(MindSpaceError::InvalidModel(format!(
            "memory title exceeds {MAX_TITLE_CHARS} characters"
        )));
    }
    if trimmed
        .chars()
        .any(|character| character.is_control() && character != '\t')
    {
        return Err(MindSpaceError::InvalidModel(
            "memory title must not contain control characters".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Render one memory note in MKP frontmatter form. Reuses the existing
/// MindSpace identity fields plus the memory lifecycle/trust/validity fields;
/// unknown user fields are not relevant for a fresh note.
pub fn render_memory_note(
    space_id: &str,
    node_id: &str,
    draft: &MemoryNoteDraft,
    now: &str,
) -> MindSpaceResult<String> {
    let title = validate_title(&draft.title)?;
    let body = draft.body.trim();
    if body.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "memory content must not be empty".to_owned(),
        ));
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(MindSpaceError::InvalidModel(format!(
            "memory content exceeds {MAX_BODY_BYTES} bytes"
        )));
    }
    if !matches!(draft.status, NodeStatus::Active | NodeStatus::Draft) {
        return Err(MindSpaceError::InvalidModel(format!(
            "memory notes are created active or candidate, not {}",
            draft.status.as_str()
        )));
    }
    let mut mapping = serde_yaml::Mapping::new();
    let mut insert = |key: &str, value: serde_yaml::Value| {
        mapping.insert(serde_yaml::Value::String(key.to_owned()), value);
    };
    insert("mkp_version", serde_yaml::Value::Number(1.into()));
    insert("mkp_space", serde_yaml::Value::String(space_id.to_owned()));
    insert("mkp_node", serde_yaml::Value::String(node_id.to_owned()));
    insert("mkp_type", serde_yaml::Value::String("memory".to_owned()));
    insert("mkp_title", serde_yaml::Value::String(title.clone()));
    insert(
        "mkp_status",
        serde_yaml::Value::String(draft.status.as_str().to_owned()),
    );
    insert(
        "mkp_trust",
        serde_yaml::Value::String(draft.trust.as_str().to_owned()),
    );
    insert("mkp_created", serde_yaml::Value::String(now.to_owned()));
    insert("mkp_updated", serde_yaml::Value::String(now.to_owned()));
    if let Some(from) = &draft.valid_from {
        insert("mkp_valid_from", serde_yaml::Value::String(from.clone()));
    }
    if let Some(until) = &draft.valid_until {
        insert("mkp_valid_until", serde_yaml::Value::String(until.clone()));
    }
    if !draft.source_ids.is_empty() {
        insert(
            "mkp_sources",
            serde_yaml::Value::Sequence(
                draft
                    .source_ids
                    .iter()
                    .map(|id| serde_yaml::Value::String(id.clone()))
                    .collect(),
            ),
        );
    }
    if !draft.tags.is_empty() {
        insert(
            "mkp_tags",
            serde_yaml::Value::Sequence(
                draft
                    .tags
                    .iter()
                    .map(|tag| serde_yaml::Value::String(tag.clone()))
                    .collect(),
            ),
        );
    }
    if !draft.aliases.is_empty() {
        insert(
            "mkp_aliases",
            serde_yaml::Value::Sequence(
                draft
                    .aliases
                    .iter()
                    .map(|alias| serde_yaml::Value::String(alias.clone()))
                    .collect(),
            ),
        );
    }
    let yaml = crate::markdown::serialize_mapping(&mapping)
        .map_err(|error| MindSpaceError::InvalidModel(format!("frontmatter encode: {error}")))?;
    let body_text = if body.starts_with('#') {
        format!("{body}\n")
    } else {
        format!("# {title}\n\n{body}\n")
    };
    let content = format!("---\n{yaml}---\n{body_text}");
    ensure_no_secret(&content)
        .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
    crate::markdown::parse_document(&content)?;
    Ok(content)
}

/// Retry a commit that lost the Space scope lease to a short concurrent
/// operation (for example the Vault watcher's reconcile right after setup).
/// Busy is raised before any state change, so retrying is safe; bounded so a
/// genuinely stuck holder still surfaces.
fn retry_busy<T>(mut operation: impl FnMut() -> MindSpaceResult<T>) -> MindSpaceResult<T> {
    let mut last = None;
    for attempt in 0..8u64 {
        match operation() {
            Ok(value) => return Ok(value),
            Err(MindSpaceError::Busy(message)) => {
                last = Some(message);
                std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
            }
            Err(error) => return Err(error),
        }
    }
    Err(MindSpaceError::Busy(
        last.unwrap_or_else(|| "scope lease busy".to_owned()),
    ))
}

fn ensure_writer_source(
    service: &MindSpaceService,
    actor: &MemoryActor,
    scope: &MemoryScope,
    content_hash: String,
    now: &str,
) -> MindSpaceResult<String> {
    let space_id = service.space().space_id.clone();
    let source_id = crate::ids::new_id("src")?;
    let source = Source {
        schema_version: 1,
        source_id: source_id.clone(),
        space_id,
        kind: if actor.actor == "user" {
            SourceKind::UserNote
        } else {
            SourceKind::Manual
        },
        locator: serde_json::json!({
            "kind": "memory_write",
            "actor": actor.actor,
            "session_id": actor.session_id,
            "scope": scope.as_str(),
        }),
        content_hash: Some(content_hash),
        artifact_ref: None,
        captured_at: now.to_owned(),
        evidence_level: EvidenceLevel::Observed,
        verification_note: None,
        status: SourceStatus::Active,
    };
    service.state().insert_source(&source)?;
    Ok(source_id)
}

// A Markdown-only restore preserves historical references, but cannot
// reconstruct the original evidence ledger. Only the present owner's explicit
// edit can supply new evidence for references that were absent at adoption.
// Leave provenance in the Markdown intact and never recreate a missing ID.
fn edit_sources(
    service: &MindSpaceService,
    node: &Node,
    actor: &MemoryActor,
    scope: &MemoryScope,
    now: &str,
) -> MindSpaceResult<Vec<String>> {
    let ids = &node.source_ids;
    let writer = || ensure_writer_source(service, actor, scope, node.content_hash.clone(), now);
    if ids.is_empty() {
        return Ok(vec![writer()?]);
    }
    if actor.actor != "user"
        || actor.session_id.is_some()
        || actor.model.is_some()
        || actor.principal != service.principal_id()
        || service.space().owner_id.as_deref() != Some(actor.principal.as_str())
    {
        return Ok(ids.clone());
    }
    let state = service.state();
    let mut evidence = Vec::new();
    let mut missing = Vec::new();
    for id in ids {
        match state.get_source(&node.space_id, id)? {
            Some(source) if source.status != SourceStatus::Forgotten => evidence.push(id.clone()),
            Some(_) => return Ok(ids.clone()),
            None if state.is_fingerprint_suppressed(&node.space_id, "source_id", id)? => {
                return Ok(ids.clone());
            }
            None => missing.push(id),
        }
    }
    if missing.is_empty()
        || state
            .list_audit_entries(&node.space_id, &["markdown_recovery"], 1)?
            .is_empty()
        || !state
            .list_revisions_for_node(&node.space_id, &node.node_id)?
            .iter()
            .any(|rev| {
                rev.reason == crate::model::RevisionReason::Adopt
                    && rev.parent_revision_id.is_none()
                    && missing.iter().all(|id| rev.source_ids.contains(id))
            })
    {
        return Ok(ids.clone());
    }
    evidence.push(writer()?);
    Ok(evidence)
}

fn outcome_from_node(node: &Node, status: &str) -> MemoryNoteOutcome {
    MemoryNoteOutcome {
        status: status.to_owned(),
        node_id: Some(node.node_id.clone()),
        path: node.path.clone(),
        revision_id: Some(node.current_revision_id.clone()),
        content_hash: Some(node.content_hash.clone()),
        reason: None,
    }
}

fn conflict_outcome(node_id: Option<String>, path: String, reason: String) -> MemoryNoteOutcome {
    MemoryNoteOutcome {
        status: "conflict".to_owned(),
        node_id,
        path,
        revision_id: None,
        content_hash: None,
        reason: Some(reason),
    }
}

fn unique_memory_path(
    service: &MindSpaceService,
    scope: &MemoryScope,
    category: MemoryCategory,
    stem: &str,
) -> MindSpaceResult<String> {
    let space_id = service.space().space_id.clone();
    let state = service.state();
    let existing: HashSet<String> = state
        .list_nodes(&space_id, true)?
        .into_iter()
        .map(|node| node.path)
        .collect();
    for suffix in 1..=200usize {
        let candidate_stem = if suffix == 1 {
            stem.to_owned()
        } else {
            format!("{stem}-{suffix}")
        };
        let path = memory_note_path(scope, category, &candidate_stem)?;
        if existing.contains(&path) {
            continue;
        }
        if state.is_fingerprint_suppressed(&space_id, "path", &path)? {
            continue;
        }
        let absolute = service.vault().absolute_for_node_path(&path)?;
        if absolute.exists() {
            continue;
        }
        return Ok(path);
    }
    Err(MindSpaceError::Conflict(format!(
        "no free memory path for {stem} in scope {}",
        scope.as_str()
    )))
}

/// Persist the replacement relationship in Markdown as a typed `supersedes`
/// relation on the new note (`mkp_relations`). The old note's `superseded`
/// status alone does not say which note replaced it; with this relation a
/// Markdown-only recovery can restore the full replacement chain.
fn persist_supersedes_relation(
    service: &MindSpaceService,
    space_id: &str,
    node_id: &str,
    superseded_id: &str,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<()> {
    let existing = service.state().list_relations(space_id)?;
    if existing.iter().any(|relation| {
        relation.from_node_id == node_id
            && relation.to_node_id == superseded_id
            && relation.relation_type == RelationType::Supersedes
            && relation.status == RelationStatus::Active
    }) {
        return Ok(());
    }
    let node = service
        .state()
        .get_node(space_id, node_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("memory node {node_id}")))?;
    let info = node_memory_info(&node).ok_or_else(|| {
        MindSpaceError::InvalidModel(format!("node {node_id} is not a memory note"))
    })?;
    let source_ids = edit_sources(service, &node, actor, &info.scope, now)?;
    let draft = ProposalDraft {
        kind: ProposalKind::CreateRelation,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::AddRelation {
            relation_id: None,
            from: node.node_id.clone(),
            to: superseded_id.to_owned(),
            relation_type: RelationType::Supersedes,
            target_space_id: None,
            sources: source_ids.clone(),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    let proposal = crate::proposal::create_proposal(service.state(), space_id, draft, now, false)?;
    match retry_busy(|| service.commit_proposal(&proposal.proposal_id))? {
        crate::proposal::CommitOutcome::Applied { .. }
        | crate::proposal::CommitOutcome::AlreadyApplied { .. } => Ok(()),
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => {
            Err(MindSpaceError::Conflict(
                proposal
                    .last_error
                    .unwrap_or_else(|| "supersedes relation commit conflict".to_owned()),
            ))
        }
    }
}

// The writer mirrors a one-line fact into the title and the leading H1.
// Never collapse two actual body lines or a different user-authored heading.
fn mirrored_heading(lines: &[&str], title: &str) -> Option<usize> {
    let first = lines.iter().position(|line| !line.trim().is_empty())?;
    (lines[first].trim().strip_prefix("# ") == Some(title)
        && lines[first + 1..].iter().any(|line| line.trim() == title))
    .then_some(first)
}

/// Locate the fact line(s) a fact-level selector addresses. Exact trimmed
/// line equality wins; a unique substring match applies only when no exact
/// line exists (for example a list item or table row written by the user).
fn locate_fact_lines(lines: &[&str], fact: &str, mirror: Option<usize>) -> Vec<usize> {
    let exact: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| (Some(index) != mirror && line.trim() == fact).then_some(index))
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            (Some(index) != mirror && line.trim().contains(fact)).then_some(index)
        })
        .collect()
}

/// Deterministic check that a partial-line forget keeps the rest of the line:
/// every non-separator fragment before/after the removed span must still be
/// present in the replacement (whitespace-normalized). This is structural
/// string validation of the caller-supplied edit, not semantic matching.
fn normalized_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn residual_fragment(raw: &str) -> String {
    let trimmed = raw.trim_matches(|character: char| {
        character.is_whitespace()
            || matches!(
                character,
                '，' | ','
                    | '。'
                    | '.'
                    | ';'
                    | '；'
                    | '、'
                    | '|'
                    | ':'
                    | '：'
                    | '·'
                    | '-'
                    | '*'
                    | '>'
            )
    });
    normalized_ws(trimmed)
}

/// Create one memory note in Vault Markdown and apply it immediately through
/// the commit authority.
///
/// `allow_resupply` is the explicit user re-provide path: it releases the
/// automatic forget suppression that blocks capture/Dream from resurrecting
/// forgotten text. Automatic callers always pass `false`.
pub fn create_memory_note(
    service: &MindSpaceService,
    mut draft: MemoryNoteDraft,
    actor: &MemoryActor,
    now: &str,
    allow_resupply: bool,
) -> MindSpaceResult<MemoryNoteOutcome> {
    draft.scope.validate_segments()?;
    if !actor_may_write_scope(&actor.actor, &draft.scope) {
        return Err(MindSpaceError::Forbidden(format!(
            "actor {} may not write memory scope {}",
            actor.actor,
            draft.scope.as_str()
        )));
    }
    let space_id = service.space().space_id.clone();
    let node_id = match draft.node_id.clone() {
        Some(id) => {
            crate::ids::validate_id("nd", &id).map_err(|error| {
                MindSpaceError::InvalidModel(format!("invalid memory node id: {error}"))
            })?;
            id
        }
        None => crate::ids::new_id("nd")?,
    };
    if let Some(existing) = service.state().get_node(&space_id, &node_id)? {
        return Ok(outcome_from_node(&existing, "existing"));
    }
    // Pre-validate supersede target BEFORE committing the new active note so an
    // invalid, deleted, cross-scope, or externally-edited target never leaves an
    // orphaned active replacement alongside an un-superseded old fact.
    let validated_supersedes = if let Some(old_ref) = draft.supersedes.as_deref() {
        if old_ref == node_id {
            None
        } else {
            let old_node = resolve_memory_node(service, old_ref)?;
            let old_info = node_memory_info(&old_node).ok_or_else(|| {
                MindSpaceError::InvalidModel(format!("{old_ref} is not a memory note"))
            })?;
            if !actor_may_write_scope(&actor.actor, &old_info.scope) {
                return Err(MindSpaceError::Forbidden(format!(
                    "actor {} may not supersede memory scope {}",
                    actor.actor,
                    old_info.scope.as_str()
                )));
            }
            if old_info.scope != draft.scope {
                return Err(MindSpaceError::Forbidden(format!(
                    "cannot supersede {} note {} from scope {}",
                    old_info.scope.as_str(),
                    old_node.node_id,
                    draft.scope.as_str()
                )));
            }
            if old_node.status == NodeStatus::Deleted {
                return Err(MindSpaceError::NotFound(format!(
                    "cannot supersede deleted memory node {}",
                    old_node.node_id
                )));
            }
            let (_, disk_hash) = service.vault().read_node_file(&old_node.path)?;
            if disk_hash != old_node.content_hash {
                return Ok(conflict_outcome(
                    Some(old_node.node_id),
                    old_node.path,
                    "superseded target was modified externally; reconcile before correcting"
                        .to_owned(),
                ));
            }
            let canonical_id = old_node.node_id.clone();
            draft.supersedes = Some(canonical_id.clone());
            Some((canonical_id, old_node.current_revision_id))
        }
    } else {
        None
    };
    let title = validate_title(&draft.title)?;
    let stem = match draft.filename.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let stem = raw.trim().strip_suffix(".md").unwrap_or(raw.trim());
            validate_stem(stem)?;
            stem.to_owned()
        }
        _ => derive_memory_stem(&title),
    };
    let path = unique_memory_path(service, &draft.scope, draft.category, &stem)?;

    if draft.source_ids.is_empty() {
        let source_id = ensure_writer_source(
            service,
            actor,
            &draft.scope,
            crate::exchange::hash_bytes(draft.body.trim().as_bytes()),
            now,
        )?;
        draft.source_ids.push(source_id);
    }
    let content = render_memory_note(&space_id, &node_id, &draft, now)?;
    let draft_proposal = ProposalDraft {
        kind: ProposalKind::CreateNode,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(node_id.clone()),
            path: Some(path.clone()),
            base_revision_id: None,
            base_content_hash: None,
        }],
        changes: vec![Change::WriteNode {
            node_id: Some(node_id.clone()),
            path: path.clone(),
            content,
            base_hash: None,
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: draft.source_ids.clone(),
        supersedes: draft.supersedes.clone(),
    };
    let proposal = if allow_resupply {
        crate::proposal::create_proposal_allowing_resupply(
            service.state(),
            &space_id,
            draft_proposal,
            now,
            true,
        )?
    } else {
        crate::proposal::create_proposal(service.state(), &space_id, draft_proposal, now, false)?
    };
    let outcome = match retry_busy(|| service.commit_proposal(&proposal.proposal_id))? {
        crate::proposal::CommitOutcome::Applied { revision_id, .. } => {
            let node = service.state().get_node(&space_id, &node_id)?;
            match node {
                Some(node) => outcome_from_node(&node, "applied"),
                None => MemoryNoteOutcome {
                    status: "applied".to_owned(),
                    node_id: Some(node_id.clone()),
                    path: path.clone(),
                    revision_id: Some(revision_id),
                    content_hash: None,
                    reason: None,
                },
            }
        }
        crate::proposal::CommitOutcome::AlreadyApplied { .. } => {
            let node = service.state().get_node(&space_id, &node_id)?;
            match node {
                Some(node) => outcome_from_node(&node, "unchanged"),
                None => conflict_outcome(
                    Some(node_id.clone()),
                    path.clone(),
                    "proposal was already applied".to_owned(),
                ),
            }
        }
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => conflict_outcome(
            Some(node_id.clone()),
            path.clone(),
            proposal
                .last_error
                .unwrap_or_else(|| "commit conflict".to_owned()),
        ),
    };
    if outcome.status != "applied" {
        return Ok(outcome);
    }
    // A supersede is a separate transition on the old note so the new fact is
    // durable first; the old note stays as history with its terminal status.
    // The replacement link itself is persisted on the new note as Markdown.
    if let Some((old_id, expected_old_rev)) = validated_supersedes {
        persist_supersedes_relation(service, &space_id, &node_id, &old_id, actor, now)?;
        let transition = transition_memory_note(
            service,
            &old_id,
            Some(&expected_old_rev),
            NodeStatus::Superseded,
            actor,
            now,
        )?;
        if transition.status != "applied" && transition.status != "unchanged" {
            return Err(MindSpaceError::Conflict(format!(
                "failed to supersede old memory note {old_id}: {}",
                transition
                    .reason
                    .unwrap_or_else(|| transition.status.clone())
            )));
        }
    }
    Ok(outcome)
}

/// Move a memory note to another lifecycle state through the same commit
/// authority (CAS on the current revision). Deletion is rejected here and
/// must go through the forget authority.
pub fn transition_memory_note(
    service: &MindSpaceService,
    node_id: &str,
    expected_revision: Option<&str>,
    status: NodeStatus,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<MemoryNoteOutcome> {
    if status == NodeStatus::Deleted {
        return Err(MindSpaceError::InvalidModel(
            "memory notes cannot transition to deleted; use the forget authority".to_owned(),
        ));
    }
    let space_id = service.space().space_id.clone();
    let node = service
        .state()
        .get_node(&space_id, node_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("memory node {node_id}")))?;
    let info = node_memory_info(&node).ok_or_else(|| {
        MindSpaceError::InvalidModel(format!("node {node_id} is not a memory note"))
    })?;
    if !actor_may_write_scope(&actor.actor, &info.scope) {
        return Err(MindSpaceError::Forbidden(format!(
            "actor {} may not write memory scope {}",
            actor.actor,
            info.scope.as_str()
        )));
    }
    if node.status == NodeStatus::Deleted {
        return Err(MindSpaceError::Conflict(format!(
            "memory node {node_id} is deleted"
        )));
    }
    if node.status == status {
        return Ok(outcome_from_node(&node, "unchanged"));
    }
    if let Some(expected) = expected_revision
        && expected != node.current_revision_id
    {
        return Ok(conflict_outcome(
            Some(node_id.to_owned()),
            node.path.clone(),
            format!(
                "base revision {expected} is stale; current is {}",
                node.current_revision_id
            ),
        ));
    }
    let source_ids = edit_sources(service, &node, actor, &info.scope, now)?;
    let draft = ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::SetStatus {
            node_id: node.node_id.clone(),
            status,
            base_revision: Some(node.current_revision_id.clone()),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    let proposal = crate::proposal::create_proposal(service.state(), &space_id, draft, now, false)?;
    match retry_busy(|| service.commit_proposal(&proposal.proposal_id))? {
        crate::proposal::CommitOutcome::Applied { revision_id, .. } => {
            let updated = service.state().get_node(&space_id, node_id)?;
            let mut outcome = updated
                .as_ref()
                .map(|node| outcome_from_node(node, "applied"))
                .unwrap_or_else(|| MemoryNoteOutcome {
                    status: "applied".to_owned(),
                    node_id: Some(node_id.to_owned()),
                    path: node.path.clone(),
                    revision_id: None,
                    content_hash: None,
                    reason: None,
                });
            if outcome.revision_id.is_none() {
                outcome.revision_id = Some(revision_id);
            }
            Ok(outcome)
        }
        crate::proposal::CommitOutcome::AlreadyApplied { .. } => Ok(outcome_from_node(
            &service
                .state()
                .get_node(&space_id, node_id)?
                .unwrap_or(node),
            "unchanged",
        )),
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => Ok(conflict_outcome(
            Some(node_id.to_owned()),
            node.path.clone(),
            proposal
                .last_error
                .unwrap_or_else(|| "commit conflict".to_owned()),
        )),
    }
}

/// List memory notes in the requested scopes (empty `scopes` means every
/// scope) optionally filtered by lifecycle state and category.
pub fn list_memory_nodes(
    service: &MindSpaceService,
    scopes: &[MemoryScope],
    states: Option<&[NodeStatus]>,
    category: Option<MemoryCategory>,
) -> MindSpaceResult<Vec<MemoryNode>> {
    let space_id = service.space().space_id.clone();
    let mut nodes = Vec::new();
    for node in service.state().list_memory_nodes_sql(&space_id, states)? {
        let Some(info) = node_memory_info(&node) else {
            continue;
        };
        if !scopes.is_empty() && !scopes.contains(&info.scope) {
            continue;
        }
        if let Some(states) = states
            && !states.contains(&node.status)
        {
            continue;
        }
        if let Some(category) = category
            && info.category != category
        {
            continue;
        }
        nodes.push(MemoryNode {
            node,
            scope: info.scope,
            category: info.category,
        });
    }
    nodes.sort_by(|left, right| left.node.path.cmp(&right.node.path));
    Ok(nodes)
}

/// Scope-filtered recall over active memory notes. Only `active` notes whose
/// validity window covers the current time are returned; candidates
/// (`draft`), superseded, expired, archived, rejected and deleted notes never
/// enter the ordinary recall path.
pub fn recall_memory(
    service: &MindSpaceService,
    query: &str,
    scopes: &[MemoryScope],
    limit: usize,
    max_item_bytes: usize,
    max_total_bytes: usize,
) -> MindSpaceResult<RecallResult> {
    if scopes.is_empty() {
        return Ok(RecallResult {
            query: query.to_owned(),
            items: Vec::new(),
            total_bytes: 0,
            truncated: false,
        });
    }
    service.recall_filtered(query, limit, max_item_bytes, max_total_bytes, &|node| {
        node.status == NodeStatus::Active
            && node_memory_info(node).is_some_and(|info| scopes.contains(&info.scope))
    })
}

/// Resolve a memory note reference (node id or Vault-relative path) to its
/// node. Rejects paths outside `06-Memory/` so model/UI forget cannot target
/// knowledge documents through the memory command surface.
pub fn resolve_memory_node(service: &MindSpaceService, reference: &str) -> MindSpaceResult<Node> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "memory reference must not be empty".to_owned(),
        ));
    }
    let space_id = service.space().space_id.clone();
    let node = if reference.starts_with("nd_") {
        service.state().get_node(&space_id, reference)?
    } else {
        let path = reference.trim_start_matches('/').replace('\\', "/");
        let path = validate_markdown_path(&path)?;
        service.state().get_node_by_path(&space_id, &path)?
    };
    let node = node.ok_or_else(|| MindSpaceError::NotFound(format!("memory node {reference}")))?;
    if node_memory_info(&node).is_none() {
        return Err(MindSpaceError::InvalidModel(format!(
            "{reference} is not a memory note"
        )));
    }
    Ok(node)
}

/// Forget one memory note through the tombstone authority, bound to the
/// current content hash (or the caller-supplied preview hash).
pub fn forget_memory_note(
    service: &MindSpaceService,
    reference: &str,
    expected_hash: Option<&str>,
    actor: &MemoryActor,
    reason: crate::forget::ForgetReason,
) -> MindSpaceResult<crate::forget::ForgetOutcome> {
    let node = resolve_memory_node(service, reference)?;
    let info = node_memory_info(&node)
        .ok_or_else(|| MindSpaceError::InvalidModel(format!("{reference} is not a memory note")))?;
    if !actor_may_write_scope(&actor.actor, &info.scope) {
        return Err(MindSpaceError::Forbidden(format!(
            "actor {} may not forget memory scope {}",
            actor.actor,
            info.scope.as_str()
        )));
    }
    if node.status == NodeStatus::Deleted {
        return Err(MindSpaceError::NotFound(format!(
            "memory node {reference} is already deleted"
        )));
    }
    let hash = match expected_hash {
        Some(expected) => {
            if expected != node.content_hash {
                return Err(MindSpaceError::HashMismatch(
                    "memory note changed since it was previewed".to_owned(),
                ));
            }
            expected.to_owned()
        }
        None => node.content_hash.clone(),
    };
    retry_busy(|| {
        service.forget(
            crate::forget::ForgetTarget::Node {
                node_id: node.node_id.clone(),
            },
            &hash,
            reason,
            true,
        )
    })
}

/// Remove one fact from a memory note (topic document), keeping the rest of
/// the note and its history. `fact` may be a whole fact line or one contiguous
/// span inside a line; removing a span from a line that still holds unrelated
/// text requires `replacement` (see [`forget_memory_fact_with_replacement`]).
/// When the note held only this fact the whole note is forgotten. The removed
/// text's normalized fingerprint is recorded so automatic capture/Dream cannot
/// resurrect it.
pub fn forget_memory_fact(
    service: &MindSpaceService,
    reference: &str,
    fact: &str,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<MemoryNoteOutcome> {
    forget_memory_fact_with_replacement(service, reference, fact, None, actor, now)
}

/// Forget one fact while preserving unrelated facts that share the same
/// Markdown line. `replacement` is the complete surviving line content with
/// the forgotten span removed; the host verifies that every non-separator
/// fragment outside the span survives verbatim so a vague selector cannot
/// erase unrelated facts. Only the forgotten span's fingerprint is suppressed.
pub fn forget_memory_fact_with_replacement(
    service: &MindSpaceService,
    reference: &str,
    fact: &str,
    replacement: Option<&str>,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<MemoryNoteOutcome> {
    let node = resolve_memory_node(service, reference)?;
    let info = node_memory_info(&node)
        .ok_or_else(|| MindSpaceError::InvalidModel(format!("{reference} is not a memory note")))?;
    if !actor_may_write_scope(&actor.actor, &info.scope) {
        return Err(MindSpaceError::Forbidden(format!(
            "actor {} may not forget memory scope {}",
            actor.actor,
            info.scope.as_str()
        )));
    }
    if node.status == NodeStatus::Deleted {
        return Err(MindSpaceError::NotFound(format!(
            "memory node {reference} is already deleted"
        )));
    }
    let fact = fact.trim();
    if fact.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "forget fact text must not be empty".to_owned(),
        ));
    }
    let space_id = service.space().space_id.clone();
    let (bytes, _) = service.vault().read_node_file(&node.path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| MindSpaceError::InvalidModel("memory note is not UTF-8".to_owned()))?;
    let document = crate::markdown::parse_document(&text)?;
    let raw_lines: Vec<&str> = document.body.lines().collect();
    let mirror = mirrored_heading(&raw_lines, &node.title);
    let matches = locate_fact_lines(&raw_lines, fact, mirror);
    let index = match matches.len() {
        0 => {
            return Err(MindSpaceError::NotFound(format!(
                "no fact matching `{fact}` was found in {}",
                node.path
            )));
        }
        1 => matches[0],
        _ => {
            return Err(MindSpaceError::Conflict(format!(
                "fact `{fact}` matches {} lines in {}; narrow the selector",
                matches.len(),
                node.path
            )));
        }
    };
    let mut lines: Vec<String> = raw_lines.into_iter().map(str::to_owned).collect();
    let original_line = lines[index].clone();
    let removed_line = original_line.trim().to_owned();
    let exact_line = removed_line == fact;
    let leading: String = original_line
        .chars()
        .take_while(|character| character.is_whitespace())
        .collect();
    let replacement = replacement.map(str::trim);
    if exact_line && replacement.is_some() {
        return Err(MindSpaceError::InvalidModel(
            "fact is the whole line; omit replacement to remove the whole line".to_owned(),
        ));
    }
    let mut removed_text = removed_line.clone();
    let mut partial = false;
    let mut partial_replacement: Option<String> = None;
    if exact_line {
        lines.remove(index);
        // Also drop a trailing blank line left behind by removing the fact.
        while index < lines.len()
            && lines[index].trim().is_empty()
            && index > 0
            && lines[index - 1].trim().is_empty()
        {
            lines.remove(index);
        }
    } else {
        let occurrences = removed_line.match_indices(fact).count();
        if occurrences != 1 {
            return Err(MindSpaceError::Conflict(format!(
                "fact `{fact}` matches {occurrences} times inside one line in {}; narrow the selector",
                node.path
            )));
        }
        let (start, _) = removed_line.match_indices(fact).next().unwrap_or_default();
        let before_fragment = residual_fragment(&removed_line[..start]);
        let after_fragment = residual_fragment(&removed_line[start + fact.len()..]);
        if let Some(new_line) = replacement {
            if new_line.is_empty() {
                return Err(MindSpaceError::InvalidModel(
                    "replacement must not be empty; omit it to remove the whole line".to_owned(),
                ));
            }
            if new_line.contains(['\n', '\r']) {
                return Err(MindSpaceError::InvalidModel(
                    "replacement must stay on one line".to_owned(),
                ));
            }
            if new_line.len() > MAX_BODY_BYTES {
                return Err(MindSpaceError::InvalidModel(format!(
                    "replacement exceeds {MAX_BODY_BYTES} bytes"
                )));
            }
            if new_line == removed_line {
                return Err(MindSpaceError::InvalidModel(
                    "replacement is identical to the existing line".to_owned(),
                ));
            }
            let normalized_new = normalized_ws(new_line);
            for fragment in [&before_fragment, &after_fragment] {
                if !fragment.is_empty() && !normalized_new.contains(fragment.as_str()) {
                    return Err(MindSpaceError::InvalidModel(format!(
                        "replacement would drop unrelated text `{fragment}` that shares the same line; \
                         keep it or ask the user which fact to remove"
                    )));
                }
            }
            let composed = if new_line.starts_with(char::is_whitespace) || leading.is_empty() {
                new_line.to_owned()
            } else {
                format!("{leading}{new_line}")
            };
            removed_text = fact.to_owned();
            partial = true;
            lines[index] = composed.clone();
            partial_replacement = Some(composed);
        } else {
            // Removing a whole line must not silently discard unrelated facts
            // that share it. Full-line removal is safe only when nothing else
            // substantive would remain (the note held only this fact) or the
            // residuals are pure separators.
            let remaining_substantive = lines.iter().enumerate().any(|(line_index, line)| {
                line_index != index && {
                    let trimmed = line.trim();
                    !trimmed.is_empty() && !trimmed.starts_with('#')
                }
            });
            let has_unrelated_content = !before_fragment.is_empty() || !after_fragment.is_empty();
            // A note whose entire title is one single fact (no clause
            // separator, no other substantive line) may be forgotten as a
            // whole. Any shared line with unrelated fragments must use an
            // explicit replacement so the edit cannot erase them.
            let single_fact_title_line = node.title == removed_line
                && !remaining_substantive
                && !removed_line.chars().any(|character| {
                    matches!(character, '，' | ',' | ';' | '；' | '、' | '|' | '。')
                });
            if has_unrelated_content && !single_fact_title_line {
                return Err(MindSpaceError::InvalidModel(format!(
                    "`{fact}` matches only part of a line shared with other facts in {}; \
                     pass replacement with the complete remaining line content so unrelated \
                     facts are preserved",
                    node.path
                )));
            }
            lines.remove(index);
            while index < lines.len()
                && lines[index].trim().is_empty()
                && index > 0
                && lines[index - 1].trim().is_empty()
            {
                lines.remove(index);
            }
        }
    }
    let remaining_substantive = lines.iter().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('#')
    });
    if !remaining_substantive {
        let outcome = forget_memory_note(
            service,
            &node.node_id,
            Some(&node.content_hash),
            actor,
            crate::forget::ForgetReason::UserRequest,
        )?;
        return Ok(MemoryNoteOutcome {
            status: "applied".to_owned(),
            node_id: Some(node.node_id),
            path: node.path,
            revision_id: None,
            content_hash: None,
            reason: Some(if outcome.already_forgotten {
                "the note was already forgotten".to_owned()
            } else {
                "the note held only this fact and was forgotten".to_owned()
            }),
        });
    }
    let mut fields = vec![(
        "mkp_updated".to_owned(),
        serde_yaml::Value::String(now.to_owned()),
    )];
    if let Some(heading) = mirror
        && node.title == removed_line
    {
        if let Some(new_line) = &partial_replacement {
            let title = new_line.trim().to_owned();
            validate_title(&title)?;
            lines[heading] = format!("# {title}");
            fields.push(("mkp_title".to_owned(), serde_yaml::Value::String(title)));
        } else {
            let title = info.category.as_str();
            lines[heading] = format!("# {title}");
            fields.push((
                "mkp_title".to_owned(),
                serde_yaml::Value::String(title.to_owned()),
            ));
        }
    }
    let new_body = lines.join("\n").trim_end().to_owned();
    let updated = document.with_fields(&fields)?;
    let prefix = updated
        .strip_suffix(document.body.as_str())
        .ok_or_else(|| MindSpaceError::InvalidModel("memory note rewrite failed".to_owned()))?;
    let new_content = format!("{prefix}{new_body}\n");
    crate::markdown::parse_document(&new_content)?.parse_mkp()?;
    let source_ids = edit_sources(service, &node, actor, &info.scope, now)?;
    let draft = ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::ReplaceNode {
            node_id: node.node_id.clone(),
            content: new_content,
            base_hash: Some(node.content_hash.clone()),
            base_revision: Some(node.current_revision_id.clone()),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    let proposal = crate::proposal::create_proposal(service.state(), &space_id, draft, now, false)?;
    match retry_busy(|| service.commit_proposal(&proposal.proposal_id))? {
        crate::proposal::CommitOutcome::Applied { revision_id, .. } => {
            if let Some(fingerprint) = crate::forget::normalized_text_fingerprint(&removed_text) {
                let tombstone_id = crate::ids::new_id("op")?;
                let detail = if partial {
                    serde_json::json!({"fact_removed": true, "partial": true, "span": removed_text})
                } else {
                    serde_json::json!({"fact_removed": true})
                };
                let tombstone = crate::state::Tombstone {
                    tombstone_id: tombstone_id.clone(),
                    space_id: space_id.clone(),
                    target_kind: "fact".to_owned(),
                    target_id: node.node_id.clone(),
                    target_path: Some(node.path.clone()),
                    content_hash: crate::exchange::hash_bytes(removed_text.as_bytes()),
                    reason: "user_request".to_owned(),
                    purge_revisions: false,
                    status: "completed".to_owned(),
                    purge_blobs: Vec::new(),
                    detail: Some(detail),
                    created_at: now.to_owned(),
                    updated_at: now.to_owned(),
                };
                service.state().insert_tombstone(&tombstone)?;
                service.state().add_suppressed_fingerprint(
                    &space_id,
                    "normalized_text",
                    &fingerprint,
                    &tombstone_id,
                    now,
                )?;
            }
            let updated_node = service.state().get_node(&space_id, &node.node_id)?;
            Ok(updated_node
                .map(|node| outcome_from_node(&node, "applied"))
                .unwrap_or(MemoryNoteOutcome {
                    status: "applied".to_owned(),
                    node_id: Some(node.node_id),
                    path: node.path,
                    revision_id: Some(revision_id),
                    content_hash: None,
                    reason: Some("fact removed".to_owned()),
                }))
        }
        crate::proposal::CommitOutcome::AlreadyApplied { .. } => {
            Ok(outcome_from_node(&node, "unchanged"))
        }
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => Ok(conflict_outcome(
            Some(node.node_id.clone()),
            node.path.clone(),
            proposal
                .last_error
                .unwrap_or_else(|| "commit conflict".to_owned()),
        )),
    }
}

/// Preserve the value a whole-line fact update replaced as a `Superseded`
/// history note in the same scope and category. The note is invisible to
/// ordinary active recall and search; history search can still open it.
fn record_replaced_fact_history(
    service: &MindSpaceService,
    original: &Node,
    info: &MemoryPathInfo,
    old_fact: &str,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<String> {
    let title: String = old_fact.chars().take(MAX_TITLE_CHARS).collect();
    let mut draft = MemoryNoteDraft::new(info.scope.clone(), info.category, title.trim(), old_fact);
    draft.trust = original.trust;
    let created = create_memory_note(service, draft, actor, now, false)?;
    if !created.applied() {
        return Err(MindSpaceError::Conflict(format!(
            "history note was not created: {}",
            created
                .reason
                .clone()
                .unwrap_or_else(|| created.status.clone())
        )));
    }
    let history_id = created
        .node_id
        .ok_or_else(|| MindSpaceError::InvalidModel("history note has no node id".to_owned()))?;
    if let Err(error) = transition_memory_note(
        service,
        &history_id,
        None,
        NodeStatus::Superseded,
        actor,
        now,
    ) {
        let cleanup = forget_memory_note(
            service,
            &history_id,
            None,
            actor,
            crate::forget::ForgetReason::Obsolete,
        );
        return Err(MindSpaceError::Conflict(format!(
            "history note {history_id} could not be moved to superseded: {error}; cleanup={cleanup:?}"
        )));
    }
    Ok(history_id)
}

/// Replace one fact within a topic note in place, keeping the note identity,
/// frontmatter, other facts and history. The replaced fact's normalized
/// fingerprint is recorded so automatic capture/Dream cannot reintroduce the
/// stale fact; an explicit re-provide can still restore it. A whole-line
/// replacement also leaves the previous value as a Superseded history note.
pub fn update_memory_fact(
    service: &MindSpaceService,
    reference: &str,
    old_fact: &str,
    new_fact: &str,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<MemoryNoteOutcome> {
    let node = resolve_memory_node(service, reference)?;
    let info = node_memory_info(&node)
        .ok_or_else(|| MindSpaceError::InvalidModel(format!("{reference} is not a memory note")))?;
    if !actor_may_write_scope(&actor.actor, &info.scope) {
        return Err(MindSpaceError::Forbidden(format!(
            "actor {} may not update memory scope {}",
            actor.actor,
            info.scope.as_str()
        )));
    }
    if node.status == NodeStatus::Deleted {
        return Err(MindSpaceError::NotFound(format!(
            "memory node {reference} is already deleted"
        )));
    }
    let old_fact = old_fact.trim();
    let new_fact = new_fact.trim();
    if old_fact.is_empty() || new_fact.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "old and new fact text must not be empty".to_owned(),
        ));
    }
    if new_fact.contains(['\n', '\r']) {
        return Err(MindSpaceError::InvalidModel(
            "a fact-level update must stay on one line".to_owned(),
        ));
    }
    if old_fact == new_fact {
        return Err(MindSpaceError::InvalidModel(
            "old and new fact text are identical".to_owned(),
        ));
    }
    let space_id = service.space().space_id.clone();
    let (bytes, _) = service.vault().read_node_file(&node.path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| MindSpaceError::InvalidModel("memory note is not UTF-8".to_owned()))?;
    let document = crate::markdown::parse_document(&text)?;
    let lines: Vec<&str> = document.body.lines().collect();
    let mirror = mirrored_heading(&lines, &node.title);
    let matches = locate_fact_lines(&lines, old_fact, mirror);
    match matches.len() {
        0 => {
            return Err(MindSpaceError::NotFound(format!(
                "no fact matching `{old_fact}` was found in {}",
                node.path
            )));
        }
        1 => {}
        _ => {
            return Err(MindSpaceError::Conflict(format!(
                "fact `{old_fact}` matches {} lines in {}; narrow the selector",
                matches.len(),
                node.path
            )));
        }
    }
    let index = matches[0];
    let old_line = lines[index].trim().to_owned();
    let leading: String = lines[index]
        .chars()
        .take_while(|character| character.is_whitespace())
        .collect();
    let body = lines[index].trim();
    if old_fact != old_line {
        let occurrences = old_line.match_indices(old_fact).count();
        if occurrences != 1 {
            return Err(MindSpaceError::Conflict(format!(
                "fact `{old_fact}` matches {occurrences} times inside one line in {}; narrow the selector",
                node.path
            )));
        }
    }
    let removed_text = if old_fact == old_line {
        old_line.clone()
    } else {
        old_fact.to_owned()
    };
    let next_body = body.replacen(old_fact, new_fact, 1);
    if next_body == body {
        return Err(MindSpaceError::InvalidModel(
            "the fact text did not change".to_owned(),
        ));
    }
    // A note titled after the replaced fact keeps a matching heading and
    // mkp_title; a user-authored title unrelated to the fact is preserved.
    let title_derived_from_fact = node.title == old_line;
    let mut title_replaced = false;
    let mut new_lines: Vec<String> = Vec::with_capacity(lines.len());
    for (line_index, line) in lines.iter().enumerate() {
        if line_index == index {
            new_lines.push(format!("{leading}{next_body}"));
        } else if title_derived_from_fact && Some(line_index) == mirror {
            validate_title(&next_body)?;
            new_lines.push(format!("# {next_body}"));
            title_replaced = true;
        } else {
            new_lines.push((*line).to_owned());
        }
    }

    let new_body = new_lines.join("\n").trim_end().to_owned();
    let mut fields = vec![(
        "mkp_updated".to_owned(),
        serde_yaml::Value::String(now.to_owned()),
    )];
    if title_replaced {
        fields.push(("mkp_title".to_owned(), serde_yaml::Value::String(next_body)));
    }
    let updated = document.with_fields(&fields)?;
    let prefix = updated
        .strip_suffix(document.body.as_str())
        .ok_or_else(|| MindSpaceError::InvalidModel("memory note rewrite failed".to_owned()))?;
    let new_content = format!("{prefix}{new_body}\n");
    crate::markdown::parse_document(&new_content)?.parse_mkp()?;
    let source_ids = edit_sources(service, &node, actor, &info.scope, now)?;
    let draft = ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::ReplaceNode {
            node_id: node.node_id.clone(),
            content: new_content,
            base_hash: Some(node.content_hash.clone()),
            base_revision: Some(node.current_revision_id.clone()),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    // An explicit user correction is a re-provide: it may release a prior
    // forget suppression on the replacement text.
    let proposal = crate::proposal::create_proposal_allowing_resupply(
        service.state(),
        &space_id,
        draft,
        now,
        true,
    )?;
    match retry_busy(|| service.commit_proposal(&proposal.proposal_id))? {
        crate::proposal::CommitOutcome::Applied { revision_id, .. } => {
            // A whole-line fact is a complete statement: keep the previous
            // value as a Superseded history note so explicit history queries
            // can reach it without returning it to ordinary active recall.
            // Partial-line edits stay in the note together with the unrelated
            // facts they share a line with.
            let mut history_warning = None;
            if old_fact == old_line {
                match record_replaced_fact_history(service, &node, &info, &old_line, actor, now) {
                    Ok(history_id) => {
                        if let Err(error) = persist_supersedes_relation(
                            service,
                            &space_id,
                            &node.node_id,
                            &history_id,
                            actor,
                            now,
                        ) {
                            history_warning =
                                Some(format!("history relation not recorded: {error}"));
                        }
                    }
                    Err(error) => {
                        history_warning = Some(format!("history note not recorded: {error}"));
                    }
                }
            }
            if let Some(fingerprint) = crate::forget::normalized_text_fingerprint(&removed_text) {
                let tombstone_id = crate::ids::new_id("op")?;
                let tombstone = crate::state::Tombstone {
                    tombstone_id: tombstone_id.clone(),
                    space_id: space_id.clone(),
                    target_kind: "fact".to_owned(),
                    target_id: node.node_id.clone(),
                    target_path: Some(node.path.clone()),
                    content_hash: crate::exchange::hash_bytes(removed_text.as_bytes()),
                    reason: "user_correction".to_owned(),
                    purge_revisions: false,
                    status: "completed".to_owned(),
                    purge_blobs: Vec::new(),
                    detail: Some(serde_json::json!({
                        "fact_updated": true,
                        "partial": old_fact != old_line
                    })),
                    created_at: now.to_owned(),
                    updated_at: now.to_owned(),
                };
                service.state().insert_tombstone(&tombstone)?;
                service.state().add_suppressed_fingerprint(
                    &space_id,
                    "normalized_text",
                    &fingerprint,
                    &tombstone_id,
                    now,
                )?;
            }
            let updated_node = service.state().get_node(&space_id, &node.node_id)?;
            let mut outcome = updated_node
                .map(|node| outcome_from_node(&node, "applied"))
                .unwrap_or(MemoryNoteOutcome {
                    status: "applied".to_owned(),
                    node_id: Some(node.node_id),
                    path: node.path,
                    revision_id: Some(revision_id),
                    content_hash: None,
                    reason: Some("fact updated".to_owned()),
                });
            if let Some(warning) = history_warning {
                outcome.reason = Some(warning);
            }
            Ok(outcome)
        }
        crate::proposal::CommitOutcome::AlreadyApplied { .. } => {
            Ok(outcome_from_node(&node, "unchanged"))
        }
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => Ok(conflict_outcome(
            Some(node.node_id.clone()),
            node.path.clone(),
            proposal
                .last_error
                .unwrap_or_else(|| "commit conflict".to_owned()),
        )),
    }
}

/// Replace a memory note's Markdown body while preserving its MKP frontmatter,
/// identity and user-written fields. Updates `mkp_updated` and commits through
/// the same CAS proposal authority. Explicit user edits may re-provide
/// forgotten text (`allow_resupply`).
#[allow(clippy::too_many_arguments)]
pub fn update_memory_note_body(
    service: &MindSpaceService,
    reference: &str,
    content: &str,
    actor: &MemoryActor,
    now: &str,
    allow_resupply: bool,
) -> MindSpaceResult<MemoryNoteOutcome> {
    let node = resolve_memory_node(service, reference)?;
    let info = node_memory_info(&node)
        .ok_or_else(|| MindSpaceError::InvalidModel(format!("{reference} is not a memory note")))?;
    if !actor_may_write_scope(&actor.actor, &info.scope) {
        return Err(MindSpaceError::Forbidden(format!(
            "actor {} may not update memory scope {}",
            actor.actor,
            info.scope.as_str()
        )));
    }
    if node.status == NodeStatus::Deleted {
        return Err(MindSpaceError::Conflict(format!(
            "memory node {reference} is deleted"
        )));
    }
    let content = content.trim();
    if content.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "memory content must not be empty".to_owned(),
        ));
    }
    if content.len() > MAX_BODY_BYTES {
        return Err(MindSpaceError::InvalidModel(format!(
            "memory content exceeds {MAX_BODY_BYTES} bytes"
        )));
    }
    let space_id = service.space().space_id.clone();
    let (bytes, _) = service.vault().read_node_file(&node.path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| MindSpaceError::InvalidModel("memory note is not UTF-8".to_owned()))?;
    let document = crate::markdown::parse_document(&text)?;
    let body_text = if content.starts_with('#') {
        format!("{content}\n")
    } else {
        format!("# {}\n\n{content}\n", node.title)
    };
    let updated = document.with_fields(&[(
        "mkp_updated".to_owned(),
        serde_yaml::Value::String(now.to_owned()),
    )])?;
    let prefix = updated
        .strip_suffix(document.body.as_str())
        .ok_or_else(|| MindSpaceError::InvalidModel("memory note rewrite failed".to_owned()))?;
    let new_content = format!("{prefix}{body_text}");
    crate::markdown::parse_document(&new_content)?.parse_mkp()?;
    ensure_no_secret(&new_content)
        .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
    let new_hash = crate::exchange::hash_bytes(new_content.as_bytes());
    if new_hash == node.content_hash {
        return Ok(outcome_from_node(&node, "unchanged"));
    }
    let source_ids = edit_sources(service, &node, actor, &info.scope, now)?;
    let draft = ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::ReplaceNode {
            node_id: node.node_id.clone(),
            content: new_content,
            base_hash: Some(node.content_hash.clone()),
            base_revision: Some(node.current_revision_id.clone()),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    let proposal = if allow_resupply {
        crate::proposal::create_proposal_allowing_resupply(
            service.state(),
            &space_id,
            draft,
            now,
            true,
        )?
    } else {
        crate::proposal::create_proposal(service.state(), &space_id, draft, now, false)?
    };
    match retry_busy(|| service.commit_proposal(&proposal.proposal_id))? {
        crate::proposal::CommitOutcome::Applied { revision_id, .. } => {
            let updated_node = service.state().get_node(&space_id, &node.node_id)?;
            Ok(updated_node
                .map(|node| outcome_from_node(&node, "applied"))
                .unwrap_or(MemoryNoteOutcome {
                    status: "applied".to_owned(),
                    node_id: Some(node.node_id),
                    path: node.path,
                    revision_id: Some(revision_id),
                    content_hash: None,
                    reason: None,
                }))
        }
        crate::proposal::CommitOutcome::AlreadyApplied { .. } => {
            Ok(outcome_from_node(&node, "unchanged"))
        }
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => Ok(conflict_outcome(
            Some(node.node_id.clone()),
            node.path.clone(),
            proposal
                .last_error
                .unwrap_or_else(|| "commit conflict".to_owned()),
        )),
    }
}
