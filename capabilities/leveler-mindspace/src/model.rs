//! MKP V1 object model and validation.
//!
//! Field names and enum spellings follow `docs/dev/mindspace-r0/mkp-v1-spec.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::ids::{is_valid_id, validate_id};

pub const MKP_VERSION: u32 = 1;
pub const MAX_TITLE_BYTES: usize = 512;
pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_SHORT_FIELD_BYTES: usize = 1024;

pub fn now_utc_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn validate_markdown_path(rel: &str) -> MindSpaceResult<String> {
    let normalized = crate::memory_engine::path_safety::validate_relative_path(rel)
        .map_err(MindSpaceError::from)?;
    let text = normalized.to_string_lossy().replace('\\', "/");
    if !text.ends_with(".md") {
        return Err(MindSpaceError::InvalidModel(format!(
            "node path must end with .md: {rel}"
        )));
    }
    if text.len() > MAX_PATH_BYTES {
        return Err(MindSpaceError::InvalidModel(format!(
            "node path is too long: {rel}"
        )));
    }
    if text.chars().any(|ch| ch == '\0' || ch.is_control()) {
        return Err(MindSpaceError::InvalidModel(
            "node path contains control characters".to_owned(),
        ));
    }
    if text.split('/').any(|segment| segment.starts_with('.')) {
        return Err(MindSpaceError::InvalidModel(format!(
            "node path is inside an ignored/protected dot directory: {rel}"
        )));
    }
    Ok(text)
}

pub fn is_ignored_relative_path(rel: &str, extra_ignored: &[String]) -> bool {
    let normalized = rel.replace('\\', "/");
    let mut segments = normalized.split('/');
    let Some(first) = segments.next() else {
        return true;
    };
    if first.starts_with('.') {
        return true;
    }
    if extra_ignored
        .iter()
        .any(|ignored| ignored == first || ignored == &normalized)
    {
        return true;
    }
    normalized
        .split('/')
        .any(|segment| segment == ".obsidian" || segment == ".mindspace" || segment == ".trash")
}

fn check_id(prefix: &str, value: &str, field: &str) -> MindSpaceResult<()> {
    validate_id(prefix, value)
        .map_err(|error| MindSpaceError::InvalidModel(format!("{field}: {error}")))
}

pub fn check_optional_id(prefix: &str, value: Option<&str>, field: &str) -> MindSpaceResult<()> {
    if let Some(value) = value {
        check_id(prefix, value, field)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceKind {
    Personal,
    Project,
    Organization,
}

impl SpaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Project => "project",
            Self::Organization => "organization",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "personal" => Ok(Self::Personal),
            "project" => Ok(Self::Project),
            "organization" => Ok(Self::Organization),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown space kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceStatus {
    Active,
    Archived,
}

impl SpaceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "active" => Ok(Self::Active),
            "archived" => Ok(Self::Archived),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown space status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub schema_version: u32,
    pub space_id: String,
    pub tenant_id: String,
    pub principal_id: String,
    pub owner_id: Option<String>,
    pub project_id: Option<String>,
    pub name: String,
    pub kind: SpaceKind,
    pub vault_path: String,
    pub status: SpaceStatus,
    pub default_policy_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Space {
    pub fn validate(&self) -> MindSpaceResult<()> {
        if self.schema_version != 1 {
            return Err(MindSpaceError::InvalidModel(format!(
                "unsupported space schema_version: {}",
                self.schema_version
            )));
        }
        check_id("sp", &self.space_id, "space_id")?;
        check_optional_id(
            "pol",
            self.default_policy_id.as_deref(),
            "default_policy_id",
        )?;
        if self.name.trim().is_empty() || self.name.len() > MAX_TITLE_BYTES {
            return Err(MindSpaceError::InvalidModel(
                "space name must be non-empty and bounded".to_owned(),
            ));
        }
        if self.tenant_id.trim().is_empty() || self.principal_id.trim().is_empty() {
            return Err(MindSpaceError::InvalidModel(
                "tenant_id and principal_id are required".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Active,
    Draft,
    Archived,
    Superseded,
    Expired,
    Rejected,
    Deleted,
}

impl NodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Draft => "draft",
            Self::Archived => "archived",
            Self::Superseded => "superseded",
            Self::Expired => "expired",
            Self::Rejected => "rejected",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "active" => Ok(Self::Active),
            "draft" => Ok(Self::Draft),
            "archived" => Ok(Self::Archived),
            "superseded" => Ok(Self::Superseded),
            "expired" => Ok(Self::Expired),
            "rejected" => Ok(Self::Rejected),
            "deleted" => Ok(Self::Deleted),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown node status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeTrust {
    UserAuthored,
    EvidenceBacked,
    Claimed,
    Disputed,
    Unknown,
}

impl NodeTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserAuthored => "user_authored",
            Self::EvidenceBacked => "evidence_backed",
            Self::Claimed => "claimed",
            Self::Disputed => "disputed",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "user_authored" => Ok(Self::UserAuthored),
            "evidence_backed" => Ok(Self::EvidenceBacked),
            "claimed" => Ok(Self::Claimed),
            "disputed" => Ok(Self::Disputed),
            "unknown" => Ok(Self::Unknown),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown node trust: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub schema_version: u32,
    pub tenant_id: String,
    pub principal_id: String,
    pub space_id: String,
    pub owner_id: Option<String>,
    pub project_id: Option<String>,
    pub node_id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub title: String,
    pub status: NodeStatus,
    pub path: String,
    pub content_hash: String,
    pub current_revision_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub trust: NodeTrust,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub memberships: Vec<String>,
}

impl Node {
    pub fn validate(&self) -> MindSpaceResult<()> {
        if self.schema_version != 1 {
            return Err(MindSpaceError::InvalidModel(
                "unsupported node schema_version".to_owned(),
            ));
        }
        check_id("sp", &self.space_id, "space_id")?;
        check_id("nd", &self.node_id, "node_id")?;
        check_id("rev", &self.current_revision_id, "current_revision_id")?;
        validate_markdown_path(&self.path)?;
        if !is_hex64(&self.content_hash) {
            return Err(MindSpaceError::InvalidModel(
                "node content_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if self.title.len() > MAX_TITLE_BYTES {
            return Err(MindSpaceError::InvalidModel(
                "node title is too long".to_owned(),
            ));
        }
        if self.node_type.trim().is_empty()
            || self.node_type.len() > MAX_SHORT_FIELD_BYTES
            || self.node_type.chars().any(char::is_control)
        {
            return Err(MindSpaceError::InvalidModel(
                "node type must be a bounded non-empty string".to_owned(),
            ));
        }
        for source in &self.source_ids {
            check_id("src", source, "source_ids")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationType {
    RelatedTo,
    BelongsTo,
    DependsOn,
    Supports,
    Contradicts,
    Supersedes,
    DerivedFrom,
    AppliesTo,
}

impl RelationType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RelatedTo => "related_to",
            Self::BelongsTo => "belongs_to",
            Self::DependsOn => "depends_on",
            Self::Supports => "supports",
            Self::Contradicts => "contradicts",
            Self::Supersedes => "supersedes",
            Self::DerivedFrom => "derived_from",
            Self::AppliesTo => "applies_to",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "related_to" => Ok(Self::RelatedTo),
            "belongs_to" => Ok(Self::BelongsTo),
            "depends_on" => Ok(Self::DependsOn),
            "supports" => Ok(Self::Supports),
            "contradicts" => Ok(Self::Contradicts),
            "supersedes" => Ok(Self::Supersedes),
            "derived_from" => Ok(Self::DerivedFrom),
            "applies_to" => Ok(Self::AppliesTo),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown relation type: {other}"
            ))),
        }
    }

    pub fn reverse_label(self) -> &'static str {
        match self {
            Self::RelatedTo => "related_to",
            Self::BelongsTo => "has_member",
            Self::DependsOn => "required_by",
            Self::Supports => "supported_by",
            Self::Contradicts => "contradicted_by",
            Self::Supersedes => "superseded_by",
            Self::DerivedFrom => "derived_into",
            Self::AppliesTo => "applied_by",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationStatus {
    Active,
    Proposed,
    Rejected,
    Superseded,
    Deleted,
}

impl RelationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Proposed => "proposed",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "active" => Ok(Self::Active),
            "proposed" => Ok(Self::Proposed),
            "rejected" => Ok(Self::Rejected),
            "superseded" => Ok(Self::Superseded),
            "deleted" => Ok(Self::Deleted),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown relation status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relation {
    pub relation_id: String,
    pub space_id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub target_space_id: Option<String>,
    #[serde(rename = "type")]
    pub relation_type: RelationType,
    pub status: RelationStatus,
    #[serde(default)]
    pub sources: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub confidence: Option<EvidenceLevel>,
}

impl Relation {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_id("rel", &self.relation_id, "relation_id")?;
        check_id("sp", &self.space_id, "space_id")?;
        check_id("nd", &self.from_node_id, "from_node_id")?;
        check_id("nd", &self.to_node_id, "to_node_id")?;
        check_optional_id("sp", self.target_space_id.as_deref(), "target_space_id")?;
        for source in &self.sources {
            check_id("src", source, "sources")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    Claimed,
    Observed,
    Verified,
    Unknown,
}

impl EvidenceLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claimed => "claimed",
            Self::Observed => "observed",
            Self::Verified => "verified",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "claimed" => Ok(Self::Claimed),
            "observed" => Ok(Self::Observed),
            "verified" => Ok(Self::Verified),
            "unknown" => Ok(Self::Unknown),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown evidence level: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    AgentSessionTurn,
    UserNote,
    GitCommit,
    ToolReceipt,
    TestReport,
    PdfPage,
    Image,
    Document,
    ExternalUrl,
    Manual,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentSessionTurn => "agent_session_turn",
            Self::UserNote => "user_note",
            Self::GitCommit => "git_commit",
            Self::ToolReceipt => "tool_receipt",
            Self::TestReport => "test_report",
            Self::PdfPage => "pdf_page",
            Self::Image => "image",
            Self::Document => "document",
            Self::ExternalUrl => "external_url",
            Self::Manual => "manual",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "agent_session_turn" => Ok(Self::AgentSessionTurn),
            "user_note" => Ok(Self::UserNote),
            "git_commit" => Ok(Self::GitCommit),
            "tool_receipt" => Ok(Self::ToolReceipt),
            "test_report" => Ok(Self::TestReport),
            "pdf_page" => Ok(Self::PdfPage),
            "image" => Ok(Self::Image),
            "document" => Ok(Self::Document),
            "external_url" => Ok(Self::ExternalUrl),
            "manual" => Ok(Self::Manual),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown source kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    Active,
    Superseded,
    Forgotten,
}

impl SourceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::Forgotten => "forgotten",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "active" => Ok(Self::Active),
            "superseded" => Ok(Self::Superseded),
            "forgotten" => Ok(Self::Forgotten),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown source status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub schema_version: u32,
    pub source_id: String,
    pub space_id: String,
    pub kind: SourceKind,
    pub locator: serde_json::Value,
    pub content_hash: Option<String>,
    pub artifact_ref: Option<String>,
    pub captured_at: String,
    pub evidence_level: EvidenceLevel,
    pub verification_note: Option<String>,
    pub status: SourceStatus,
}

impl Source {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_id("src", &self.source_id, "source_id")?;
        check_id("sp", &self.space_id, "space_id")?;
        if let Some(hash) = &self.content_hash
            && !is_hex64(hash)
        {
            return Err(MindSpaceError::InvalidModel(
                "source content_hash must be 64 hex characters".to_owned(),
            ));
        }
        if !self.locator.is_object() {
            return Err(MindSpaceError::InvalidModel(
                "source locator must be an object".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorActor {
    User,
    Agent,
    Policy,
    External,
    System,
}

impl AuthorActor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::Policy => "policy",
            Self::External => "external",
            Self::System => "system",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            "policy" => Ok(Self::Policy),
            "external" => Ok(Self::External),
            "system" => Ok(Self::System),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown author actor: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionAuthor {
    pub principal_id: String,
    pub actor: AuthorActor,
    pub session_id: Option<String>,
    pub proposal_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionReason {
    Create,
    Edit,
    ProposalApplied,
    ExternalEdit,
    Rename,
    Metadata,
    Revert,
    Adopt,
    Repair,
}

impl RevisionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Edit => "edit",
            Self::ProposalApplied => "proposal_applied",
            Self::ExternalEdit => "external_edit",
            Self::Rename => "rename",
            Self::Metadata => "metadata",
            Self::Revert => "revert",
            Self::Adopt => "adopt",
            Self::Repair => "repair",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "create" => Ok(Self::Create),
            "edit" => Ok(Self::Edit),
            "proposal_applied" => Ok(Self::ProposalApplied),
            "external_edit" => Ok(Self::ExternalEdit),
            "rename" => Ok(Self::Rename),
            "metadata" => Ok(Self::Metadata),
            "revert" => Ok(Self::Revert),
            "adopt" => Ok(Self::Adopt),
            "repair" => Ok(Self::Repair),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown revision reason: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub revision_id: String,
    pub space_id: String,
    pub node_id: String,
    pub parent_revision_id: Option<String>,
    pub content_hash: String,
    pub blob_ref: String,
    pub author: RevisionAuthor,
    pub reason: RevisionReason,
    #[serde(default)]
    pub source_ids: Vec<String>,
    pub created_at: String,
    pub diff_summary: Option<String>,
}

impl Revision {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_id("rev", &self.revision_id, "revision_id")?;
        check_id("sp", &self.space_id, "space_id")?;
        check_id("nd", &self.node_id, "node_id")?;
        check_optional_id(
            "rev",
            self.parent_revision_id.as_deref(),
            "parent_revision_id",
        )?;
        if !is_hex64(&self.content_hash) {
            return Err(MindSpaceError::InvalidModel(
                "revision content_hash must be 64 hex characters".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    User,
    Feedback,
    Project,
    Reference,
}

impl ObservationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationStatus {
    Pending,
    Claimed,
    Proposed,
    Archived,
    Rejected,
    Forgotten,
}

impl ObservationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Claimed => "claimed",
            Self::Proposed => "proposed",
            Self::Archived => "archived",
            Self::Rejected => "rejected",
            Self::Forgotten => "forgotten",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "claimed" => Ok(Self::Claimed),
            "proposed" => Ok(Self::Proposed),
            "archived" => Ok(Self::Archived),
            "rejected" => Ok(Self::Rejected),
            "forgotten" => Ok(Self::Forgotten),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown observation status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub schema_version: u32,
    pub observation_id: String,
    pub space_id: String,
    pub source_id: Option<String>,
    pub kind: ObservationKind,
    pub statement: String,
    pub body: Option<String>,
    pub topic_hint: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub status: ObservationStatus,
    pub content_hash: String,
    pub created_at: String,
    pub consumed_by_operation: Option<String>,
    pub origin: serde_json::Value,
}

impl Observation {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_id("obs", &self.observation_id, "observation_id")?;
        check_id("sp", &self.space_id, "space_id")?;
        check_optional_id("src", self.source_id.as_deref(), "source_id")?;
        if !is_hex64(&self.content_hash) {
            return Err(MindSpaceError::InvalidModel(
                "observation content_hash must be 64 hex characters".to_owned(),
            ));
        }
        if self.statement.len() > MAX_SHORT_FIELD_BYTES {
            return Err(MindSpaceError::InvalidModel(
                "observation statement exceeds bound".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalOrigin {
    pub actor: String,
    pub operation_id: Option<String>,
    pub session_id: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseTarget {
    pub node_id: Option<String>,
    pub path: Option<String>,
    pub base_revision_id: Option<String>,
    pub base_content_hash: Option<String>,
}

impl BaseTarget {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_optional_id("nd", self.node_id.as_deref(), "base node_id")?;
        check_optional_id("rev", self.base_revision_id.as_deref(), "base_revision_id")?;
        if let Some(path) = &self.path {
            validate_markdown_path(path)?;
        }
        if let Some(hash) = &self.base_content_hash
            && !is_hex64(hash)
        {
            return Err(MindSpaceError::InvalidModel(
                "base_content_hash must be 64 hex characters".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    WriteNode {
        #[serde(default)]
        node_id: Option<String>,
        path: String,
        content: String,
        #[serde(default)]
        base_hash: Option<String>,
    },
    PatchNode {
        node_id: String,
        #[serde(default)]
        base_revision: Option<String>,
        old_text: String,
        new_text: String,
    },
    SetFrontmatter {
        node_id: String,
        #[serde(default)]
        base_revision: Option<String>,
        patch: BTreeMap<String, serde_json::Value>,
    },
    SetStatus {
        node_id: String,
        status: NodeStatus,
        #[serde(default)]
        base_revision: Option<String>,
    },
    AddRelation {
        #[serde(default)]
        relation_id: Option<String>,
        from: String,
        to: String,
        #[serde(rename = "type")]
        relation_type: RelationType,
        #[serde(default)]
        target_space_id: Option<String>,
        #[serde(default)]
        sources: Vec<String>,
    },
    DeleteRelation {
        relation_id: String,
        #[serde(default)]
        node_id: Option<String>,
        #[serde(default)]
        base_revision: Option<String>,
    },
    /// User-authored replacement of an existing node's full Markdown content.
    /// The host still enforces CAS, identity, secret, size and authority; the
    /// field is only produced by the direct user mutation entry points.
    ReplaceNode {
        node_id: String,
        content: String,
        #[serde(default)]
        base_hash: Option<String>,
        #[serde(default)]
        base_revision: Option<String>,
    },
}

impl Change {
    pub fn validate(&self) -> MindSpaceResult<()> {
        match self {
            Self::WriteNode {
                node_id,
                path,
                content,
                base_hash,
            } => {
                check_optional_id("nd", node_id.as_deref(), "write node_id")?;
                validate_markdown_path(path)?;
                if content.is_empty() {
                    return Err(MindSpaceError::InvalidModel(
                        "write_node content must not be empty".to_owned(),
                    ));
                }
                if let Some(hash) = base_hash
                    && !is_hex64(hash)
                {
                    return Err(MindSpaceError::InvalidModel(
                        "write_node base_hash must be 64 hex characters".to_owned(),
                    ));
                }
            }
            Self::PatchNode {
                node_id,
                base_revision,
                old_text,
                new_text,
            } => {
                check_id("nd", node_id, "node_id")?;
                check_optional_id("rev", base_revision.as_deref(), "base_revision")?;
                if old_text.is_empty() || old_text == new_text {
                    return Err(MindSpaceError::InvalidModel(
                        "patch_node requires distinct non-empty old_text".to_owned(),
                    ));
                }
            }
            Self::SetFrontmatter {
                node_id,
                base_revision,
                patch,
            } => {
                check_id("nd", node_id, "node_id")?;
                check_optional_id("rev", base_revision.as_deref(), "base_revision")?;
                if patch.is_empty() {
                    return Err(MindSpaceError::InvalidModel(
                        "set_frontmatter patch must not be empty".to_owned(),
                    ));
                }
                for key in patch.keys() {
                    if matches!(
                        key.as_str(),
                        "mkp_node" | "mkp_space" | "mkp_version" | "mkp_created"
                    ) {
                        return Err(MindSpaceError::InvalidModel(format!(
                            "set_frontmatter cannot change identity field {key}"
                        )));
                    }
                }
            }
            Self::SetStatus {
                node_id,
                base_revision,
                ..
            } => {
                check_id("nd", node_id, "node_id")?;
                check_optional_id("rev", base_revision.as_deref(), "base_revision")?;
            }
            Self::AddRelation {
                relation_id,
                from,
                to,
                target_space_id,
                sources,
                ..
            } => {
                check_optional_id("rel", relation_id.as_deref(), "relation_id")?;
                check_id("nd", from, "from")?;
                check_id("nd", to, "to")?;
                check_optional_id("sp", target_space_id.as_deref(), "target_space_id")?;
                for source in sources {
                    check_id("src", source, "sources")?;
                }
            }
            Self::DeleteRelation {
                relation_id,
                node_id,
                base_revision,
            } => {
                check_id("rel", relation_id, "relation_id")?;
                check_optional_id("nd", node_id.as_deref(), "node_id")?;
                check_optional_id("rev", base_revision.as_deref(), "base_revision")?;
            }
            Self::ReplaceNode {
                node_id,
                content,
                base_hash,
                base_revision,
            } => {
                check_id("nd", node_id, "node_id")?;
                if content.is_empty() {
                    return Err(MindSpaceError::InvalidModel(
                        "replace_node content must not be empty".to_owned(),
                    ));
                }
                if let Some(hash) = base_hash
                    && !is_hex64(hash)
                {
                    return Err(MindSpaceError::InvalidModel(
                        "replace_node base_hash must be 64 hex characters".to_owned(),
                    ));
                }
                check_optional_id("rev", base_revision.as_deref(), "base_revision")?;
            }
        }
        Ok(())
    }

    pub fn target_node_id(&self) -> Option<&str> {
        match self {
            Self::WriteNode { node_id, .. } => node_id.as_deref(),
            Self::PatchNode { node_id, .. }
            | Self::SetFrontmatter { node_id, .. }
            | Self::SetStatus { node_id, .. }
            | Self::ReplaceNode { node_id, .. } => Some(node_id),
            Self::AddRelation { from, .. } => Some(from),
            Self::DeleteRelation { node_id, .. } => node_id.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    CreateNode,
    UpdateNode,
    CreateRelation,
    UpdateRelation,
    DeleteRelation,
    MergeNodes,
    SplitNode,
    SetStatus,
    AttachSource,
    UpdateMetadata,
    ForgetNode,
    /// User-authorized restore of an earlier revision's bytes.
    RestoreRevision,
}

impl ProposalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreateNode => "create_node",
            Self::UpdateNode => "update_node",
            Self::CreateRelation => "create_relation",
            Self::UpdateRelation => "update_relation",
            Self::DeleteRelation => "delete_relation",
            Self::MergeNodes => "merge_nodes",
            Self::SplitNode => "split_node",
            Self::SetStatus => "set_status",
            Self::AttachSource => "attach_source",
            Self::UpdateMetadata => "update_metadata",
            Self::ForgetNode => "forget_node",
            Self::RestoreRevision => "restore_revision",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "create_node" => Ok(Self::CreateNode),
            "update_node" => Ok(Self::UpdateNode),
            "create_relation" => Ok(Self::CreateRelation),
            "update_relation" => Ok(Self::UpdateRelation),
            "delete_relation" => Ok(Self::DeleteRelation),
            "merge_nodes" => Ok(Self::MergeNodes),
            "split_node" => Ok(Self::SplitNode),
            "set_status" => Ok(Self::SetStatus),
            "attach_source" => Ok(Self::AttachSource),
            "update_metadata" => Ok(Self::UpdateMetadata),
            "forget_node" => Ok(Self::ForgetNode),
            "restore_revision" => Ok(Self::RestoreRevision),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown proposal kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalRisk {
    LowAuto,
    RequiresApproval,
}

impl ProposalRisk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LowAuto => "low_auto",
            Self::RequiresApproval => "requires_approval",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "low_auto" => Ok(Self::LowAuto),
            "requires_approval" => Ok(Self::RequiresApproval),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown proposal risk: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    Pending,
    Approved,
    Applied,
    Rejected,
    Deferred,
    Superseded,
    Conflicted,
}

impl ProposalState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Applied => "applied",
            Self::Rejected => "rejected",
            Self::Deferred => "deferred",
            Self::Superseded => "superseded",
            Self::Conflicted => "conflicted",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "applied" => Ok(Self::Applied),
            "rejected" => Ok(Self::Rejected),
            "deferred" => Ok(Self::Deferred),
            "superseded" => Ok(Self::Superseded),
            "conflicted" => Ok(Self::Conflicted),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown proposal state: {other}"
            ))),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Applied | Self::Rejected | Self::Superseded | Self::Conflicted
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionAction {
    Approve,
    AutoApprove,
    Reject,
    Defer,
    Resume,
}

impl DecisionAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::AutoApprove => "auto_approve",
            Self::Reject => "reject",
            Self::Defer => "defer",
            Self::Resume => "resume",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub decision_id: String,
    pub actor_principal: String,
    pub decided_at: String,
    pub action: DecisionAction,
    pub reason: Option<String>,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub attempt: u32,
    pub lease_generation: u64,
    pub intent_id: String,
    pub applied_at: Option<String>,
    pub conflict: Option<serde_json::Value>,
    #[serde(default)]
    pub revision_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub schema_version: u32,
    pub proposal_id: String,
    pub space_id: String,
    pub tenant_id: String,
    pub kind: ProposalKind,
    pub origin: ProposalOrigin,
    pub risk: ProposalRisk,
    pub state: ProposalState,
    pub content_hash: String,
    pub base_targets: Vec<BaseTarget>,
    pub changes: Vec<Change>,
    pub evidence_observation_ids: Vec<String>,
    pub source_ids: Vec<String>,
    pub suppression_key: String,
    pub supersedes: Option<String>,
    pub superseded_by: Option<String>,
    pub decision: Option<Decision>,
    pub commit: Option<CommitInfo>,
    pub created_at: String,
    pub updated_at: String,
    pub last_error: Option<String>,
}

impl Proposal {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_id("prop", &self.proposal_id, "proposal_id")?;
        check_id("sp", &self.space_id, "space_id")?;
        check_optional_id(
            "op",
            self.origin.operation_id.as_deref(),
            "origin.operation_id",
        )?;
        if self.changes.is_empty() {
            return Err(MindSpaceError::InvalidModel(
                "proposal changes must not be empty".to_owned(),
            ));
        }
        for target in &self.base_targets {
            target.validate()?;
        }
        for change in &self.changes {
            change.validate()?;
        }
        for id in &self.evidence_observation_ids {
            check_id("obs", id, "evidence_observation_ids")?;
        }
        for id in &self.source_ids {
            check_id("src", id, "source_ids")?;
        }
        if !is_hex64(&self.content_hash) || !is_hex64(&self.suppression_key) {
            return Err(MindSpaceError::InvalidModel(
                "proposal hashes must be 64 hex characters".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Local AccessPolicy value type. V1 checks it at capability API boundaries;
/// cloud adapters reuse the same principal/prefix rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessPolicy {
    pub schema_version: u32,
    pub policy_id: String,
    pub space_id: String,
    pub tenant_id: String,
    pub owner_principal_id: String,
    pub visibility: String,
    #[serde(default)]
    pub rules: Vec<AccessRule>,
    #[serde(default = "default_true")]
    pub require_auth: bool,
    #[serde(default = "default_deny")]
    pub default_effect: String,
}

fn default_true() -> bool {
    true
}

fn default_deny() -> String {
    "deny".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRule {
    pub subject: AccessSubject,
    pub actions: Vec<String>,
    #[serde(default)]
    pub resource_prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessSubject {
    pub kind: String,
    pub id: String,
}

impl AccessPolicy {
    pub fn validate(&self) -> MindSpaceResult<()> {
        check_id("pol", &self.policy_id, "policy_id")?;
        check_id("sp", &self.space_id, "space_id")?;
        if self.owner_principal_id.trim().is_empty() {
            return Err(MindSpaceError::InvalidModel(
                "policy owner_principal_id is required".to_owned(),
            ));
        }
        Ok(())
    }

    /// Whether `principal` may perform `action` on a resource at `path`.
    /// Local V1 matches the owner principal or an explicit principal rule; the
    /// default effect is deny.
    pub fn allows(&self, principal: &str, action: &str, path: Option<&str>) -> bool {
        if self.owner_principal_id == principal && self.default_effect != "deny_owner" {
            return true;
        }
        for rule in &self.rules {
            if rule.subject.id != principal
                && !(rule.subject.kind == "principal" && rule.subject.id == "*")
            {
                continue;
            }
            if !rule.actions.iter().any(|allowed| allowed == action) {
                continue;
            }
            let prefix_matches = match (&rule.resource_prefix, path) {
                (Some(prefix), Some(path)) => path.starts_with(prefix.as_str()),
                (Some(_), None) => false,
                (None, _) => true,
            };
            if prefix_matches {
                return true;
            }
        }
        self.default_effect == "allow"
    }
}

/// Validate that an identifier has the requested prefix.
pub fn require_id(prefix: &str, value: &str, field: &str) -> MindSpaceResult<()> {
    if !is_valid_id(prefix, value) {
        return Err(MindSpaceError::InvalidModel(format!(
            "{field} is not a valid {prefix}_ identifier"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_non_markdown_paths() {
        assert!(validate_markdown_path("03-知识/rust.md").is_ok());
        for bad in [
            "../escape.md",
            "/abs.md",
            "notes.txt",
            ".obsidian/a.md",
            "a/./b.md",
        ] {
            assert!(validate_markdown_path(bad).is_err(), "accepted {bad}");
        }
        assert!(is_ignored_relative_path(".git/config.md", &[]));
        assert!(is_ignored_relative_path("x/.trash/a.md", &[]));
    }

    #[test]
    fn enum_parse_round_trips() {
        for relation in [
            RelationType::RelatedTo,
            RelationType::BelongsTo,
            RelationType::DependsOn,
            RelationType::Supports,
            RelationType::Contradicts,
            RelationType::Supersedes,
            RelationType::DerivedFrom,
            RelationType::AppliesTo,
        ] {
            assert_eq!(RelationType::parse(relation.as_str()).unwrap(), relation);
        }
        for state in [
            ProposalState::Pending,
            ProposalState::Approved,
            ProposalState::Applied,
            ProposalState::Rejected,
            ProposalState::Deferred,
            ProposalState::Superseded,
            ProposalState::Conflicted,
        ] {
            assert_eq!(ProposalState::parse(state.as_str()).unwrap(), state);
        }
    }

    #[test]
    fn access_policy_defaults_to_owner_only() {
        let policy = AccessPolicy {
            schema_version: 1,
            policy_id: "pol_0123456789abcdefghjkmnpqrs".to_owned(),
            space_id: "sp_0123456789abcdefghjkmnpqrs".to_owned(),
            tenant_id: "local".to_owned(),
            owner_principal_id: "usr_local".to_owned(),
            visibility: "private".to_owned(),
            rules: vec![],
            require_auth: true,
            default_effect: "deny".to_owned(),
        };
        assert!(policy.allows("usr_local", "read", Some("a.md")));
        assert!(!policy.allows("other", "read", Some("a.md")));
    }
}
