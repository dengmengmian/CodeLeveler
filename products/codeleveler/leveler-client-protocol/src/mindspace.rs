//! Typed MindSpace knowledge-space wire contract shared by Desktop, TUI, CLI
//! and the runtime.
//!
//! Every value here is a bounded projection produced by the host; clients
//! never open `state.sqlite`, write the Vault, or decide approval/commit
//! state. Mutation results are settled runtime outcomes, never model claims.

use serde::{Deserialize, Serialize};

use leveler_core::CommandId;

/// Local event stream for the independent window. It is never a chat or a database row.
pub const WORKSPACE_CHANNEL: &str = "mindspace:workspace";

pub const MINDSPACE_NODE_PAGE_DEFAULT: u16 = 50;
pub const MINDSPACE_NODE_PAGE_MAX: u16 = 200;
pub const MINDSPACE_PROPOSAL_PAGE_DEFAULT: u16 = 50;
pub const MINDSPACE_PROPOSAL_PAGE_MAX: u16 = 200;
pub const MINDSPACE_ISSUE_PAGE_DEFAULT: u16 = 50;
pub const MINDSPACE_ISSUE_PAGE_MAX: u16 = 200;
pub const MINDSPACE_SEARCH_LIMIT_DEFAULT: u16 = 20;
pub const MINDSPACE_SEARCH_LIMIT_MAX: u16 = 100;
pub const MINDSPACE_SEARCH_QUERY_MAX_CHARS: u32 = 200;
pub const MINDSPACE_ID_MAX_BYTES: u32 = 128;
pub const MINDSPACE_PATH_MAX_BYTES: u32 = 512;
pub const MINDSPACE_TITLE_MAX_CHARS: u32 = 200;
pub const MINDSPACE_FILENAME_MAX_CHARS: u32 = 80;
pub const MINDSPACE_NOTE_MAX_BYTES: u32 = 256 * 1024;
pub const MINDSPACE_REASON_MAX_CHARS: u32 = 2000;
pub const MINDSPACE_GRAPH_NODE_DEFAULT: u16 = 120;
pub const MINDSPACE_GRAPH_NODE_MAX: u16 = 2000;
pub const MINDSPACE_GRAPH_EDGE_DEFAULT: u16 = 240;
pub const MINDSPACE_GRAPH_EDGE_MAX: u16 = 6000;
pub const MINDSPACE_CONTENT_MAX_BYTES: u32 = 256 * 1024;
pub const MINDSPACE_HEALTH_FINDINGS_MAX: u16 = 200;
pub const MINDSPACE_VISUAL_PAGES_HARD_MAX: u16 = 200;
pub const MINDSPACE_VISUAL_QUESTION_MAX_CHARS: u32 = 500;
pub const MINDSPACE_VISUAL_ANALYSES_MAX: u16 = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceCounts {
    #[serde(default)]
    pub nodes: u64,
    #[serde(default)]
    pub revisions: u64,
    #[serde(default)]
    pub relations: u64,
    #[serde(default)]
    pub proposals_pending: u64,
    #[serde(default)]
    pub proposals_approved_awaiting_commit: u64,
    #[serde(default)]
    pub proposals_applied: u64,
    #[serde(default)]
    pub proposals_rejected: u64,
    #[serde(default)]
    pub proposals_deferred: u64,
    #[serde(default)]
    pub proposals_conflicted: u64,
    #[serde(default)]
    pub issues_open: u64,
    #[serde(default)]
    pub issues_deferred: u64,
    #[serde(default)]
    pub issues_reassessing: u64,
    #[serde(default)]
    pub issues_resolved: u64,
    #[serde(default)]
    pub issues_ignored: u64,
    #[serde(default)]
    pub assets: u64,
    #[serde(default)]
    pub assets_failed: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceSpaceSummary {
    pub space_id: String,
    pub name: String,
    pub kind: String,
    pub vault_path: String,
    pub layout: String,
    pub node_count: u64,
    pub revision_count: u64,
    pub counts: UiMindSpaceCounts,
    /// This space is bound to the current runtime workspace.
    #[serde(default)]
    pub bound: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceSettingsView {
    pub auto_capture: bool,
    pub auto_dream: bool,
    pub dream_min_pending: u64,
    pub idle_secs: u64,
    pub recall_limit: u64,
    pub recall_max_bytes: u64,
    /// Explicit user-authorized low_auto policy. Default false.
    #[serde(default)]
    pub auto_commit_low_auto: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceActivityView {
    #[serde(default)]
    pub capture_kind: String,
    #[serde(default)]
    pub capture_active: bool,
    #[serde(default)]
    pub dream_active: bool,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_captured_from: Option<u32>,
    #[serde(default)]
    pub last_captured_through: Option<u32>,
    #[serde(default)]
    pub last_dream_at: Option<i64>,
    #[serde(default)]
    pub last_imported_observations: u64,
    #[serde(default)]
    pub last_plan_decisions: Option<serde_json::Value>,
    #[serde(default)]
    pub watcher_running: bool,
    #[serde(default)]
    pub watcher_reconciles: u64,
    #[serde(default)]
    pub watcher_full_scans: u64,
    #[serde(default)]
    pub watcher_overflow_full_scans: u64,
    #[serde(default)]
    pub watcher_self_writes_ignored: u64,
    #[serde(default)]
    pub watcher_last_reconcile_at: Option<i64>,
    #[serde(default)]
    pub watcher_last_external_edits: u64,
    #[serde(default)]
    pub watcher_last_adopted: u64,
    #[serde(default)]
    pub watcher_last_moves: u64,
    #[serde(default)]
    pub watcher_last_renames: u64,
    #[serde(default)]
    pub watcher_last_reconcile_ms: u64,
    #[serde(default)]
    pub watcher_last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceIndexHealth {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub indexed_nodes: Option<u64>,
    #[serde(default)]
    pub indexed_assets: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceHealthSummary {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub findings: u64,
    #[serde(default)]
    pub pending_proposals: u64,
    #[serde(default)]
    pub open_issues: u64,
    #[serde(default)]
    pub index_status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceDirectory {
    pub path: String,
    pub name: String,
    pub node_count: u64,
    #[serde(default)]
    pub system: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAuditEntry {
    pub id: i64,
    pub action: String,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub target_kind: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
    pub created_at: String,
}

/// Authoritative initialization state projected by the Runtime for the active
/// paths or the product defaults. Clients render setup/activation flows from
/// this value instead of inferring from `enabled`/`initialized` alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiMindSpaceInitializationState {
    #[default]
    Uninitialized,
    InitializedDisabled,
    InitializedEnabled,
    InitializationIncomplete,
    InvalidOrInaccessible,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceStatus {
    /// `legacy_memory`, `mindspace` or `disabled`.
    pub backend: String,
    pub enabled: bool,
    pub initialized: bool,
    /// Authoritative setup/activation state for the current configuration.
    #[serde(default)]
    pub initialization_state: UiMindSpaceInitializationState,
    /// Stable classification for an initialization/status failure. Diagnostic
    /// text stays in `error` and is never used as the UI copy key.
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub output_language: String,
    #[serde(default)]
    pub vault_layout: String,
    /// Effective Vault root for the selected Space (trusted local clients).
    #[serde(default)]
    pub vault_path: Option<String>,
    /// MindSpace state directory (never inside the Vault).
    #[serde(default)]
    pub state_path: Option<String>,
    /// Suggested Vault path for creating a new Space: the product default, or
    /// its first unused numbered sibling when the default is already occupied.
    #[serde(default)]
    pub suggested_vault_path: Option<String>,
    /// Suggested state path for creating a new Space (same rule as Vault).
    #[serde(default)]
    pub suggested_state_path: Option<String>,
    #[serde(default)]
    pub active_space_id: Option<String>,
    /// The Space this response projects (selected request or bound default).
    #[serde(default)]
    pub selected_space_id: Option<String>,
    #[serde(default)]
    pub active_space: Option<UiMindSpaceSpaceSummary>,
    #[serde(default)]
    pub spaces: Vec<UiMindSpaceSpaceSummary>,
    pub counts: UiMindSpaceCounts,
    pub settings: UiMindSpaceSettingsView,
    pub activity: UiMindSpaceActivityView,
    pub index: UiMindSpaceIndexHealth,
    pub health: UiMindSpaceHealthSummary,
    #[serde(default)]
    pub directories: Vec<UiMindSpaceDirectory>,
    #[serde(default)]
    pub canonical_directories: Vec<String>,
    #[serde(default)]
    pub recent_nodes: Vec<UiMindSpaceNodeSummary>,
    #[serde(default)]
    pub auto_commit_history: Vec<UiMindSpaceAuditEntry>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAssetSummary {
    pub asset_id: String,
    pub original_filename: String,
    pub display_name: String,
    pub asset_kind: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub content_hash: String,
    pub storage_kind: String,
    pub parse_status: String,
    pub index_state: String,
    pub storage_state: String,
    pub available: bool,
    pub availability: String,
    #[serde(default)]
    pub parse_error: Option<String>,
    #[serde(default)]
    pub parser_name: Option<String>,
    #[serde(default)]
    pub parser_version: Option<String>,
    pub chunk_count: u64,
    pub related_node_count: u64,
    #[serde(default)]
    pub source_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAssetChunk {
    pub chunk_id: String,
    pub chunk_index: u32,
    #[serde(default)]
    pub page_number: Option<u32>,
    #[serde(default)]
    pub paragraph_index: Option<u32>,
    pub source_id: String,
    pub origin: String,
    pub text_hash: String,
    pub text: String,
    pub text_truncated: bool,
    #[serde(default)]
    pub locator: Option<serde_json::Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAssetDetail {
    pub asset: UiMindSpaceAssetSummary,
    #[serde(default)]
    pub chunks: Vec<UiMindSpaceAssetChunk>,
    pub chunks_total: u64,
    pub chunks_truncated: bool,
    #[serde(default)]
    pub related_nodes: Vec<UiMindSpaceNodeSummary>,
    #[serde(default)]
    pub sources: Vec<UiMindSpaceSource>,
    /// Base64 original bytes when bounded and verified; the UI labels original
    /// preview separately from extracted text.
    #[serde(default)]
    pub original_base64: Option<String>,
    #[serde(default)]
    pub original_mime: String,
    pub original_truncated: bool,
    /// `original`, `extracted_text`, or `unavailable`.
    pub preview_mode: String,
    /// Durable model-native vision/OCR runs for this asset (including
    /// superseded history). Results are model-derived, never verified text.
    #[serde(default)]
    pub visual_analyses: Vec<UiMindSpaceVisualAnalysis>,
    /// Configured routes whose model + protocol actually support image input.
    #[serde(default)]
    pub vision_models: Vec<UiMindSpaceVisionModel>,
    #[serde(default)]
    pub default_vision_model: Option<String>,
    #[serde(default)]
    pub vision_unavailable_reason: Option<String>,
    /// Stable machine code for why vision is unavailable when `models` is
    /// empty or the default route cannot send images. Clients localize from
    /// this code instead of matching the diagnostic reason text.
    #[serde(default)]
    pub vision_unavailable_code: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAssetPage {
    pub space_id: String,
    #[serde(default)]
    pub items: Vec<UiMindSpaceAssetSummary>,
    pub total: u64,
    pub limit: u32,
    pub offset: u32,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAssetSearchHit {
    pub asset_id: String,
    pub original_filename: String,
    pub display_name: String,
    pub asset_kind: String,
    pub content_hash: String,
    pub parse_status: String,
    #[serde(default)]
    pub chunk_id: Option<String>,
    #[serde(default)]
    pub chunk_index: Option<u32>,
    #[serde(default)]
    pub page_number: Option<u32>,
    #[serde(default)]
    pub paragraph_index: Option<u32>,
    #[serde(default)]
    pub source_id: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub match_kind: String,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub locator: Option<serde_json::Value>,
    pub available: bool,
    pub availability: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAssetSearchPage {
    pub space_id: String,
    pub query: String,
    #[serde(default)]
    pub items: Vec<UiMindSpaceAssetSearchHit>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceVisualResult {
    #[serde(default)]
    pub visible_text: String,
    #[serde(default)]
    pub has_readable_text: bool,
    #[serde(default)]
    pub text_regions: Vec<String>,
    #[serde(default)]
    pub visual_description: String,
    #[serde(default)]
    pub elements: Vec<UiMindSpaceVisualElement>,
    #[serde(default)]
    pub interpretations: Vec<String>,
    #[serde(default)]
    pub unknowns: Vec<String>,
    #[serde(default)]
    pub unreadable_regions: Vec<String>,
    #[serde(default)]
    pub answer: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceVisualElement {
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceVisualUsage {
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub estimated_cost_usd_micros: Option<u64>,
    #[serde(default)]
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceVisualAnalysis {
    pub analysis_id: String,
    pub task_id: String,
    pub asset_id: String,
    pub kind: String,
    #[serde(default)]
    pub page_number: Option<u32>,
    pub page_identity: String,
    pub provider: String,
    pub model: String,
    pub prompt_version: String,
    pub result_schema_version: u32,
    #[serde(default)]
    pub question: Option<String>,
    pub status: String,
    pub validation_status: String,
    pub run_index: u32,
    pub attempt: u32,
    #[serde(default)]
    pub model_derived: bool,
    #[serde(default)]
    pub consented: bool,
    #[serde(default)]
    pub request_dispatched: bool,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub remote_result_unknown: bool,
    #[serde(default)]
    pub input_sha256: Option<String>,
    #[serde(default)]
    pub input_bytes: Option<u64>,
    #[serde(default)]
    pub input_meta: Option<serde_json::Value>,
    #[serde(default)]
    pub result: Option<UiMindSpaceVisualResult>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub usage: UiMindSpaceVisualUsage,
    pub index_state: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub chunk_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceVisionModel {
    /// `provider/model` route reference.
    pub model_ref: String,
    pub provider: String,
    pub model: String,
    pub model_id: String,
    pub protocol: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceVisualConsent {
    pub task_id: String,
    pub asset_id: String,
    pub asset_filename: String,
    pub kind: String,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub page_numbers: Vec<u32>,
    pub page_count: u32,
    pub image_count: u32,
    pub estimated_upload_bytes: u64,
    pub upload_estimate_is_estimate: bool,
    #[serde(default)]
    pub estimated_tokens: Option<u64>,
    #[serde(default)]
    pub estimated_cost_usd_micros: Option<u64>,
    pub cost_estimate_note: String,
    pub action_description: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpacePageRange {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceNodeSummary {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub node_type: String,
    pub status: String,
    pub trust: String,
    pub content_hash: String,
    pub current_revision_id: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceSource {
    pub source_id: String,
    pub kind: String,
    pub status: String,
    pub evidence_level: String,
    #[serde(default)]
    pub content_hash: Option<String>,
    pub captured_at: String,
    #[serde(default)]
    pub verification_note: Option<String>,
    #[serde(default)]
    pub locator: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceRelation {
    pub relation_id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    #[serde(default)]
    pub target_space_id: Option<String>,
    pub relation_type: String,
    pub status: String,
    #[serde(default)]
    pub sources: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceAuthor {
    pub principal_id: String,
    pub actor: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub proposal_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceRevision {
    pub revision_id: String,
    pub node_id: String,
    #[serde(default)]
    pub parent_revision_id: Option<String>,
    pub content_hash: String,
    pub author: UiMindSpaceAuthor,
    pub reason: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceOutgoingLink {
    pub target: String,
    /// A missing target includes ambiguous and dangling links.
    pub node: Option<UiMindSpaceNodeSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceNoteLinks {
    pub outgoing: Vec<UiMindSpaceOutgoingLink>,
    pub incoming: Vec<UiMindSpaceNodeSummary>,
    pub outgoing_total: u64,
    pub incoming_total: u64,
    pub offset: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceNodeDetail {
    /// A missing page means the index could not vouch for this revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<UiMindSpaceNoteLinks>,
    /// The file has changed since the recorded revision. Its content is a preview only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub content_out_of_sync: bool,
    pub node: UiMindSpaceNodeSummary,
    pub content: String,
    pub content_bytes: u64,
    pub content_truncated: bool,
    #[serde(default)]
    pub sources: Vec<UiMindSpaceSource>,
    #[serde(default)]
    pub relations: Vec<UiMindSpaceRelation>,
    #[serde(default)]
    pub wikilinks: Vec<String>,
    #[serde(default)]
    pub revisions: Vec<UiMindSpaceRevision>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceRevisionDetail {
    pub revision: UiMindSpaceRevision,
    pub content: String,
    pub content_bytes: u64,
    pub content_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceNodePage {
    pub space_id: String,
    #[serde(default)]
    pub items: Vec<UiMindSpaceNodeSummary>,
    pub total: u64,
    pub limit: u32,
    pub offset: u32,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceSearchHit {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub snippet: String,
    pub score: f64,
    pub content_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceSearchPage {
    pub space_id: String,
    pub query: String,
    #[serde(default)]
    pub items: Vec<UiMindSpaceSearchHit>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceObservation {
    pub observation_id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    pub kind: String,
    pub status: String,
    pub statement: String,
    #[serde(default)]
    pub body: Option<String>,
    pub body_truncated: bool,
    #[serde(default)]
    pub topic_hint: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub content_hash: String,
    pub created_at: String,
    #[serde(default)]
    pub consumed_by_operation: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalSummary {
    pub proposal_id: String,
    pub kind: String,
    pub risk: String,
    pub state: String,
    pub content_hash: String,
    pub actor: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub target_node_ids: Vec<String>,
    #[serde(default)]
    pub evidence_observation_ids: Vec<String>,
    #[serde(default)]
    pub source_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub has_conflict: bool,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalDecision {
    pub actor_principal: String,
    pub decided_at: String,
    pub action: String,
    #[serde(default)]
    pub reason: Option<String>,
    pub content_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalCommit {
    pub attempt: u32,
    pub lease_generation: u64,
    pub intent_id: String,
    #[serde(default)]
    pub applied_at: Option<String>,
    #[serde(default)]
    pub conflict: Option<serde_json::Value>,
    #[serde(default)]
    pub revision_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalBaseTarget {
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub base_revision_id: Option<String>,
    #[serde(default)]
    pub base_content_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceDiffLine {
    /// `context`, `add`, `remove` or `truncated`.
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub old_line: Option<u32>,
    #[serde(default)]
    pub new_line: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalTarget {
    #[serde(default)]
    pub node_id: Option<String>,
    pub path: String,
    /// `create_node`, `update_node`, `create_relation`, etc.
    pub change_kind: String,
    #[serde(default)]
    pub base_revision_id: Option<String>,
    #[serde(default)]
    pub base_content_hash: Option<String>,
    #[serde(default)]
    pub base_content: Option<String>,
    #[serde(default)]
    pub candidate_content: Option<String>,
    #[serde(default)]
    pub current_content: Option<String>,
    #[serde(default)]
    pub current_content_hash: Option<String>,
    #[serde(default)]
    pub current_revision_id: Option<String>,
    pub current_exists: bool,
    #[serde(default)]
    pub preview_truncated: bool,
    #[serde(default)]
    pub conflict_reason: Option<String>,
    #[serde(default)]
    pub diff: Vec<UiMindSpaceDiffLine>,
    #[serde(default)]
    pub diff_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalEvent {
    pub id: i64,
    pub action: String,
    #[serde(default)]
    pub actor: Option<String>,
    pub at: String,
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalDetail {
    pub proposal: UiMindSpaceProposalSummary,
    #[serde(default)]
    pub operation_id: Option<String>,
    #[serde(default)]
    pub decision: Option<UiMindSpaceProposalDecision>,
    #[serde(default)]
    pub commit: Option<UiMindSpaceProposalCommit>,
    #[serde(default)]
    pub base_targets: Vec<UiMindSpaceProposalBaseTarget>,
    #[serde(default)]
    pub target: Option<UiMindSpaceProposalTarget>,
    #[serde(default)]
    pub evidence: Vec<UiMindSpaceObservation>,
    #[serde(default)]
    pub sources: Vec<UiMindSpaceSource>,
    #[serde(default)]
    pub events: Vec<UiMindSpaceProposalEvent>,
    #[serde(default)]
    pub attention_issue_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceProposalPage {
    pub space_id: String,
    #[serde(default)]
    pub items: Vec<UiMindSpaceProposalSummary>,
    pub total: u64,
    pub limit: u32,
    pub offset: u32,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceIssueSummary {
    pub issue_id: String,
    pub kind: String,
    pub status: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub node_title: Option<String>,
    #[serde(default)]
    pub node_path: Option<String>,
    pub observation_count: u64,
    pub source_count: u64,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceIssue {
    pub issue: UiMindSpaceIssueSummary,
    #[serde(default)]
    pub observations: Vec<UiMindSpaceObservation>,
    #[serde(default)]
    pub sources: Vec<UiMindSpaceSource>,
    #[serde(default)]
    pub node: Option<UiMindSpaceNodeSummary>,
    #[serde(default)]
    pub events: Vec<UiMindSpaceProposalEvent>,
    #[serde(default)]
    pub reassessment_proposal_ids: Vec<String>,
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceIssuePage {
    pub space_id: String,
    #[serde(default)]
    pub items: Vec<UiMindSpaceIssueSummary>,
    pub total: u64,
    pub limit: u32,
    pub offset: u32,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceGraphNode {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub node_type: String,
    pub status: String,
    pub trust: String,
    pub content_hash: String,
    pub revision_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceGraphEdge {
    pub edge_id: String,
    /// `relation` or `wikilink`.
    pub kind: String,
    #[serde(default)]
    pub relation_id: Option<String>,
    pub from_node_id: String,
    pub to_node_id: String,
    #[serde(default)]
    pub relation_type: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub dangling: bool,
    #[serde(default)]
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceGraph {
    pub space_id: String,
    #[serde(default)]
    pub nodes: Vec<UiMindSpaceGraphNode>,
    #[serde(default)]
    pub edges: Vec<UiMindSpaceGraphEdge>,
    pub node_limit: u32,
    pub edge_limit: u32,
    pub total_nodes: u64,
    pub total_edges: u64,
    pub truncated: bool,
    /// True when the bounded projection selected a representative subgraph
    /// or capped edges instead of returning the complete active graph.
    #[serde(default)]
    pub sampled: bool,
    /// `full`, `representative_bfs` or `edge_capped`.
    #[serde(default)]
    pub sampling_strategy: String,
    #[serde(default)]
    pub total_components: u32,
    #[serde(default)]
    pub returned_components: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceHealthFinding {
    /// `broken_link`, `identity_conflict`, `parse_error`, `dangling_relation`,
    /// `missing_file`, `hash_mismatch`, `missing_blob`, `pending_intent`,
    /// `critical_intent`, `pending_adoption`, `pending_tombstone`,
    /// `quarantine`, `vault_issue`, `index`, `watcher`.
    pub kind: String,
    /// `error`, `warning` or `info`.
    pub severity: String,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub relation_id: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceHealth {
    pub space_id: String,
    pub generated_at: String,
    pub status: String,
    pub ok: bool,
    pub vault_path: String,
    pub state_path: String,
    pub index: UiMindSpaceIndexHealth,
    #[serde(default)]
    pub findings: Vec<UiMindSpaceHealthFinding>,
    pub truncated: bool,
    pub pending_proposals: u64,
    pub pending_issues: u64,
    #[serde(default)]
    pub watcher_last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceMigrationRename {
    pub from: String,
    pub to: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceMigrationConflict {
    pub path: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceMigrationPlan {
    pub current_layout: String,
    pub target_layout: String,
    #[serde(default)]
    pub renames: Vec<UiMindSpaceMigrationRename>,
    #[serde(default)]
    pub conflicts: Vec<UiMindSpaceMigrationConflict>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub pending_proposals: u64,
    pub safe_to_apply: bool,
    pub plan_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceMigrationResult {
    pub plan: UiMindSpaceMigrationPlan,
    pub applied: bool,
    pub nodes_updated: u64,
    pub index_rebuilt: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceActionResult {
    /// `create_note`, `update_note`, `restore_revision`, `remember_note`,
    /// `proposal_decision`, `proposal_commit`, `issue_action`,
    /// `issue_reassess`, `auto_commit_setting`, `migrate_layout`,
    /// `create_directory`, `rename_node`, `move_node`, `rename_directory`,
    /// `move_directory`, `delete_node`, `delete_directory`, `restore_trash`.
    pub action: String,
    /// `applied`, `unchanged`, `conflicted`, `accepted`, `rejected`,
    /// `already_applied`, or `failed`.
    pub status: String,
    pub ok: bool,
    pub message: String,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub revision_id: Option<String>,
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub proposal_id: Option<String>,
    #[serde(default)]
    pub proposal_state: Option<String>,
    #[serde(default)]
    pub issue_id: Option<String>,
    #[serde(default)]
    pub issue_status: Option<String>,
    #[serde(default)]
    pub expected_hash: Option<String>,
    #[serde(default)]
    pub expected_revision_id: Option<String>,
    #[serde(default)]
    pub actual_revision_id: Option<String>,
    #[serde(default)]
    pub current_content: Option<String>,
    #[serde(default)]
    pub conflict_kind: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub auto_commit_low_auto: Option<bool>,
    #[serde(default)]
    pub auto_committed: Option<u32>,
    #[serde(default)]
    pub migration: Option<UiMindSpaceMigrationResult>,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub asset_status: Option<String>,
    #[serde(default)]
    pub asset_parse_status: Option<String>,
    #[serde(default)]
    pub asset_available: Option<bool>,
    #[serde(default)]
    pub asset_chunks: Option<u64>,
    #[serde(default)]
    pub deduplicated: Option<bool>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub affected_paths: Vec<String>,
    #[serde(default)]
    pub trash_id: Option<String>,
    #[serde(default)]
    pub proposal_ids: Vec<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub visual_task_id: Option<String>,
    #[serde(default)]
    pub visual_analysis_ids: Vec<String>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub consent_required: bool,
    #[serde(default)]
    pub visual_consent: Option<UiMindSpaceVisualConsent>,
    #[serde(default)]
    pub skipped_text_pages: Vec<u32>,
}

/// One issue status decision requested by a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiMindSpaceIssueAction {
    Resolve,
    Defer,
    Ignore,
    Reopen,
}

/// One proposal decision requested by a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiMindSpaceProposalAction {
    Approve,
    Reject,
    Defer,
    Resume,
}

/// Correlation key shared by MindSpace queries and actions.
pub type MindSpaceQueryId = Option<CommandId>;

/// One consistent backup directory as listed by the host. Derived from the
/// manifest; the client never reads the backup tree itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceBackupSummary {
    pub backup_id: String,
    pub space_id: String,
    pub created_at: String,
    pub format_version: u32,
    pub state_schema_version: u32,
    pub file_count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceBackupList {
    pub backup_root: String,
    #[serde(default)]
    pub backups: Vec<UiMindSpaceBackupSummary>,
}

/// Settled result of creating one backup. `backup_path` and
/// `manifest_checksum` identify exactly what was written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceBackupCreateResult {
    pub backup_id: String,
    pub backup_path: String,
    pub space_id: String,
    pub created_at: String,
    pub file_count: u64,
    pub total_bytes: u64,
    pub state_nodes: u64,
    pub state_revisions: u64,
    pub state_proposals: u64,
    pub state_tombstones: u64,
    pub external_references: u64,
    pub manifest_checksum: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceBackupVerifyReport {
    pub backup_id: String,
    pub valid: bool,
    pub manifest_present: bool,
    pub checksum_ok: bool,
    pub format_supported: bool,
    pub schema_supported: bool,
    pub declared_files: u64,
    pub verified_files: u64,
    pub total_bytes: u64,
    pub state_db_ok: bool,
    pub state_space_present: bool,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceForgetRevivalRisk {
    pub tombstone_id: String,
    pub target_kind: String,
    pub target_id: String,
    #[serde(default)]
    pub target_path: Option<String>,
    pub matched_by: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceRestorePreflight {
    pub ok: bool,
    pub backup_id: String,
    pub space_id: String,
    pub target_vault_path: String,
    pub target_state_path: String,
    pub required_bytes: u64,
    #[serde(default)]
    pub available_bytes: Option<u64>,
    pub target_vault_nonempty: bool,
    pub target_state_present: bool,
    pub replace_existing: bool,
    #[serde(default)]
    pub forget_revival_risks: Vec<UiMindSpaceForgetRevivalRisk>,
    #[serde(default)]
    pub post_backup_forget_unknown: bool,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceRestoreOutcome {
    pub backup_id: String,
    pub space_id: String,
    pub restored_files: u64,
    pub restored_bytes: u64,
    pub state_space_present: bool,
    pub state_db_ok: bool,
    #[serde(default)]
    pub displaced_vault: Option<String>,
    #[serde(default)]
    pub displaced_state: Option<String>,
    #[serde(default)]
    pub forget_revival_overridden: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Which backend the user asks to switch to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiMindSpaceCutoverDirection {
    #[default]
    ToMindSpace,
    ToLegacy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceCutoverStatus {
    pub config_path: String,
    /// `legacy_memory`, `mindspace` or `disabled`.
    pub backend: String,
    #[serde(default)]
    pub reason: Option<String>,
    pub mindspace_enabled: bool,
    pub legacy_rollout: String,
    #[serde(default)]
    pub vault_path: Option<String>,
    #[serde(default)]
    pub state_path: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    pub legacy_memory_dir: String,
    pub legacy_memory_present: bool,
}

/// Read-only switch preflight. `blockers` explain why the switch cannot
/// proceed; `legacy_data_preserved` and `mindspace_data_preserved` state the
/// contract that neither backend's data is moved or deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceCutoverPreflight {
    pub direction: UiMindSpaceCutoverDirection,
    pub ok: bool,
    pub current_backend: String,
    pub requested_backend: String,
    pub already_in_target: bool,
    pub config_path: String,
    pub config_valid: bool,
    #[serde(default)]
    pub vault_path: Option<String>,
    #[serde(default)]
    pub state_path: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    pub mindspace_initialized: bool,
    #[serde(default)]
    pub state_schema_version: Option<u32>,
    #[serde(default)]
    pub index_status: Option<String>,
    pub pending_proposals: u64,
    pub pending_observations: u64,
    pub pending_commit_intents: u64,
    pub critical_commit_intents: u64,
    pub pending_tombstones: u64,
    pub pending_adoptions: u64,
    pub visual_in_flight: u64,
    pub asset_imports_in_flight: u64,
    pub active_scope_leases: u64,
    pub legacy_memory_dir: String,
    pub legacy_memory_present: bool,
    pub legacy_rollout: String,
    pub legacy_data_preserved: bool,
    pub mindspace_data_preserved: bool,
    pub rollback_path_available: bool,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceCutoverOutcome {
    pub direction: UiMindSpaceCutoverDirection,
    /// `applied`, `already_applied`, `rolled_back` or `already_legacy`.
    pub status: String,
    pub backend_from: String,
    pub backend_to: String,
    pub config_path: String,
    pub config_hash_before: String,
    pub config_hash_after: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub journal_path: Option<String>,
    pub legacy_data_preserved: bool,
    pub mindspace_data_preserved: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceCutoverView {
    pub status: UiMindSpaceCutoverStatus,
    pub preflight: UiMindSpaceCutoverPreflight,
}

/// One provider-usage lane (or total / breakdown row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceUsageLane {
    pub kind: String,
    pub requests: u64,
    pub unmeasured_requests: u64,
    pub failed_requests: u64,
    pub priced_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd_micros: Option<u64>,
    pub retries: u64,
    pub total_latency_ms: u64,
}

/// Aggregation grouped by provider or model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceUsageGroup {
    pub key: String,
    pub requests: u64,
    pub unmeasured_requests: u64,
    pub failed_requests: u64,
    pub priced_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd_micros: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMindSpaceUsage {
    pub generated_at: String,
    pub ledger_present: bool,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
    pub total: UiMindSpaceUsageLane,
    #[serde(default)]
    pub lanes: Vec<UiMindSpaceUsageLane>,
    #[serde(default)]
    pub by_provider: Vec<UiMindSpaceUsageGroup>,
    #[serde(default)]
    pub by_model: Vec<UiMindSpaceUsageGroup>,
}
