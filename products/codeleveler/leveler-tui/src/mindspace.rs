//! TUI Knowledge Space (`/mindspace` or `/memory` when MindSpace is the active backend).
//!
//! The page is a projection over the typed MindSpace protocol. It never opens
//! `state.sqlite` or the Vault directly.

mod setup;
mod standalone;
pub(crate) use setup::insert_text;
pub use standalone::run;

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::{
    ClientCommand, CommandId, MemoryDreamControl, NotificationLevel, RuntimeEvent,
    UiMemoryActionResult, UiMemoryDreamState, UiMindSpaceAssetDetail, UiMindSpaceAssetSearchHit,
    UiMindSpaceAssetSummary, UiMindSpaceIssue, UiMindSpaceIssueAction, UiMindSpaceIssueSummary,
    UiMindSpaceNodeDetail, UiMindSpaceNodeSummary, UiMindSpaceProposalAction,
    UiMindSpaceProposalDetail, UiMindSpaceProposalSummary, UiMindSpaceRevisionDetail,
    UiMindSpaceStatus,
};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::action::Effect;
use crate::i18n::MindSpaceText;
use crate::screen::Screen;
use crate::state::{AppState, Notification};

const STATUS_REFRESH: Duration = Duration::from_secs(2);
const LISTS_REFRESH: Duration = Duration::from_secs(6);
const ACTION_UNKNOWN_AFTER: Duration = Duration::from_secs(20);
const SPLIT_MIN_WIDTH: u16 = 64;
const DETAIL_PAGE: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MindSpaceTab {
    #[default]
    Notes,
    Proposals,
    Issues,
    Resources,
    Memory,
}

/// One step of an inline memory text prompt (fact correction, fact forget,
/// knowledge promotion). The prompt only collects user text; every validation
/// and persistence decision stays with the Runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryPromptKind {
    CorrectFact,
    ForgetFact,
    Promote,
}

#[derive(Debug, Clone)]
struct MemoryPrompt {
    kind: MemoryPromptKind,
    step: u8,
    node: UiMindSpaceNodeSummary,
    first: String,
    input: String,
}

/// Deterministic path layout of `06-Memory`, mirroring the Host's
/// `classify_memory_path`. Only structured path segments decide scope and
/// category; note text never participates.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemoryPathParts {
    scope: &'static str,
    project: Option<String>,
    bot: Option<String>,
    category: &'static str,
}

const MEMORY_CATEGORIES: [&str; 8] = [
    "Profile",
    "Preferences",
    "Relationships",
    "Experiences",
    "Decisions",
    "Daily",
    "Archive",
    "General",
];
const MEMORY_SCOPE_ORDER: [&str; 5] = ["all", "global", "project", "bot", "bot_project"];
const MEMORY_STATUS_ORDER: [&str; 8] = [
    "all",
    "active",
    "draft",
    "archived",
    "superseded",
    "expired",
    "rejected",
    "deleted",
];

fn memory_category_of(parts: &[&str]) -> &'static str {
    parts
        .first()
        .and_then(|first| MEMORY_CATEGORIES.iter().copied().find(|name| name == first))
        .unwrap_or("General")
}

fn memory_path_parts(path: &str) -> Option<MemoryPathParts> {
    let rest = path.strip_prefix("06-Memory/")?;
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.is_empty()
        || segments.len() > 8
        || segments
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return None;
    }
    match segments[0] {
        "Projects" => {
            if segments.len() < 3 {
                return None;
            }
            Some(MemoryPathParts {
                scope: "project",
                project: Some(segments[1].to_owned()),
                bot: None,
                category: memory_category_of(&segments[2..]),
            })
        }
        "Bots" => {
            if segments.len() < 3 {
                return None;
            }
            let after_bot = &segments[2..];
            if after_bot.first() == Some(&"Projects") {
                if after_bot.len() >= 3 {
                    Some(MemoryPathParts {
                        scope: "bot_project",
                        project: Some(after_bot[1].to_owned()),
                        bot: Some(segments[1].to_owned()),
                        category: memory_category_of(&after_bot[2..]),
                    })
                } else {
                    Some(MemoryPathParts {
                        scope: "bot",
                        project: None,
                        bot: Some(segments[1].to_owned()),
                        category: "General",
                    })
                }
            } else {
                Some(MemoryPathParts {
                    scope: "bot",
                    project: None,
                    bot: Some(segments[1].to_owned()),
                    category: memory_category_of(after_bot),
                })
            }
        }
        _ => Some(MemoryPathParts {
            scope: "global",
            project: None,
            bot: None,
            category: memory_category_of(&segments),
        }),
    }
}

#[derive(Debug, Default)]
pub struct MindSpaceState {
    setup: Option<Box<setup::Setup>>,
    pub active: bool,
    pub status: Option<UiMindSpaceStatus>,
    pub status_query: Option<CommandId>,
    pub status_error: Option<String>,
    pub tab: MindSpaceTab,
    pub nodes: Vec<UiMindSpaceNodeSummary>,
    pub nodes_query: Option<CommandId>,
    pub nodes_error: Option<String>,
    pub nodes_loaded: bool,
    pub selected_node: usize,
    pub preview: Option<UiMindSpaceNodeDetail>,
    pub preview_query: Option<CommandId>,
    pub preview_loading: bool,
    pub preview_error: Option<String>,
    pub preview_scroll: usize,
    pub proposals: Vec<UiMindSpaceProposalSummary>,
    pub proposals_query: Option<CommandId>,
    pub proposals_error: Option<String>,
    pub proposals_loaded: bool,
    pub selected_proposal: usize,
    pub proposal_detail: Option<UiMindSpaceProposalDetail>,
    pub proposal_detail_query: Option<CommandId>,
    pub proposal_detail_error: Option<String>,
    pub proposal_scroll: usize,
    pub issues: Vec<UiMindSpaceIssueSummary>,
    pub issues_query: Option<CommandId>,
    pub issues_error: Option<String>,
    pub issues_loaded: bool,
    pub selected_issue: usize,
    pub issue_detail: Option<UiMindSpaceIssue>,
    pub issue_detail_query: Option<CommandId>,
    pub issue_detail_error: Option<String>,
    pub issue_scroll: usize,
    pub assets: Vec<UiMindSpaceAssetSummary>,
    pub assets_query: Option<CommandId>,
    pub assets_error: Option<String>,
    pub assets_loaded: bool,
    pub selected_asset: usize,
    pub asset_search_results: Vec<UiMindSpaceAssetSearchHit>,
    pub asset_search_query: Option<CommandId>,
    pub asset_search_for: Option<String>,
    pub asset_search_error: Option<String>,
    pub asset_detail: Option<UiMindSpaceAssetDetail>,
    pub asset_detail_query: Option<CommandId>,
    pub asset_detail_error: Option<String>,
    pub asset_scroll: usize,
    pub action_query: Option<CommandId>,
    pub action_label: Option<String>,
    pub action_started: Option<Instant>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub last_refresh: Option<Instant>,
    pub last_lists_refresh: Option<Instant>,
    pub action_timed_out: bool,
    pub filter: String,
    pub filter_editing: bool,
    pub expanded: bool,
    pub detail_kind: Option<String>,
    /// Unified memory tab filters, all derived from structured node data.
    pub memory_scope: Option<String>,
    pub memory_status_filter: Option<String>,
    pub memory_category: Option<String>,
    pub memory_dream: Option<UiMemoryDreamState>,
    pub memory_dream_query: Option<CommandId>,
    /// A change boundary invalidated the last Dream snapshot; keep showing it
    /// and keep key actions based on it until a fresh status answer arrives.
    pub memory_dream_stale: bool,
    memory_prompt: Option<MemoryPrompt>,
    pub nodes_total: u64,
    pub nodes_truncated: bool,
}

impl MindSpaceState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub fn apply_runtime_event(state: &mut AppState, event: RuntimeEvent) {
    match event {
        RuntimeEvent::MindSpaceChanged { .. } => {
            // Another client, process (CLI), watcher reconcile, capture or
            // Dream changed the Vault/state. Drop list freshness so the next
            // tick re-reads from the authority instead of waiting for the
            // periodic fallback; existing selection/scroll stay until the
            // refreshed page arrives.
            state.mindspace.nodes_loaded = false;
            state.mindspace.proposals_loaded = false;
            state.mindspace.issues_loaded = false;
            if state.mindspace.tab == MindSpaceTab::Memory {
                // Do not blank the last snapshot (a key pressed before the
                // refresh would guess its direction); drop any in-flight older
                // answer and ask for a fresh one on the next tick.
                state.mindspace.memory_dream_stale = true;
                state.mindspace.memory_dream_query = None;
            }
        }
        RuntimeEvent::MindSpaceLoaded { query_id, status } => {
            if state.mindspace.status_query != query_id {
                return;
            }
            state.mindspace.status_query = None;
            if state.mindspace.status.as_ref().is_some_and(|old| {
                old.selected_space_id != status.selected_space_id
                    || old.vault_path != status.vault_path
                    || old.state_path != status.state_path
                    || old.backend != status.backend
            }) {
                // Another client can switch the global space. Discard the old
                // projection, but keep this user's form and pending action.
                let old = std::mem::take(&mut state.mindspace);
                activate(state);
                state.mindspace.setup = old.setup;
                state.mindspace.action_query = old.action_query;
                state.mindspace.action_label = old.action_label;
                state.mindspace.action_started = old.action_started;
                state.mindspace.action_timed_out = old.action_timed_out;
            }
            let previous = state.mindspace.status.as_ref().map(|old| {
                (
                    old.counts.nodes,
                    old.counts.proposals_pending
                        + old.counts.proposals_approved_awaiting_commit
                        + old.counts.proposals_deferred
                        + old.counts.proposals_conflicted,
                    old.counts.issues_open
                        + old.counts.issues_deferred
                        + old.counts.issues_reassessing,
                )
            });
            let next = (
                status.counts.nodes,
                status.counts.proposals_pending
                    + status.counts.proposals_approved_awaiting_commit
                    + status.counts.proposals_deferred
                    + status.counts.proposals_conflicted,
                status.counts.issues_open
                    + status.counts.issues_deferred
                    + status.counts.issues_reassessing,
            );
            if previous.is_some() && previous != Some(next) {
                state.mindspace.nodes_loaded = false;
                state.mindspace.proposals_loaded = false;
                state.mindspace.issues_loaded = false;
            }
            if let Some(error) = status.error.clone() {
                state.mindspace.status_error = Some(error);
            } else {
                state.mindspace.status_error = None;
            }
            state.mindspace.status = Some(*status);
            state.mindspace.last_refresh = Some(Instant::now());
        }
        RuntimeEvent::MindSpaceNodesLoaded {
            query_id,
            page,
            error,
        } => {
            if state.mindspace.nodes_query != query_id {
                return;
            }
            state.mindspace.nodes_query = None;
            state.mindspace.nodes_loaded = true;
            match (page, error) {
                (Some(page), None) => {
                    state.mindspace.nodes_total = page.total;
                    state.mindspace.nodes_truncated = page.truncated;
                    state.mindspace.nodes = page.items;
                    state.mindspace.nodes_error = None;
                    if state.mindspace.selected_node >= state.mindspace.nodes.len() {
                        state.mindspace.selected_node =
                            state.mindspace.nodes.len().saturating_sub(1);
                    }
                }
                (_, error) => {
                    state.mindspace.nodes_error =
                        Some(error.unwrap_or_else(|| "node list unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceNodeLoaded {
            query_id,
            node,
            error,
        } => {
            if state.mindspace.preview_query != query_id {
                return;
            }
            state.mindspace.preview_query = None;
            state.mindspace.preview_loading = false;
            match (node, error) {
                (Some(node), None) => {
                    state.mindspace.preview = Some(*node);
                    state.mindspace.preview_error = None;
                    state.mindspace.preview_scroll = 0;
                }
                (_, error) => {
                    state.mindspace.preview = None;
                    state.mindspace.preview_error =
                        Some(error.unwrap_or_else(|| "note unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceRevisionLoaded {
            query_id,
            revision,
            error,
        } => {
            if state.mindspace.proposal_detail_query.as_ref() == query_id.as_ref()
                && state.mindspace.detail_kind.as_deref() == Some("revision")
            {
                state.mindspace.proposal_detail_query = None;
            }
            if let Some(revision) = revision {
                let _: UiMindSpaceRevisionDetail = *revision;
            }
            if let Some(error) = error {
                state.mindspace.error = Some(error);
            }
        }
        RuntimeEvent::MindSpaceSearchLoaded {
            query_id,
            page,
            error,
        } => {
            if state.mindspace.nodes_query != query_id {
                return;
            }
            state.mindspace.nodes_query = None;
            state.mindspace.nodes_loaded = true;
            match (page, error) {
                (Some(page), None) => {
                    state.mindspace.nodes = page
                        .items
                        .into_iter()
                        .map(|hit| UiMindSpaceNodeSummary {
                            node_id: hit.node_id,
                            path: hit.path,
                            title: hit.title,
                            node_type: String::new(),
                            status: String::new(),
                            trust: String::new(),
                            content_hash: hit.content_hash,
                            current_revision_id: String::new(),
                            created_at: String::new(),
                            updated_at: String::new(),
                            source_ids: Vec::new(),
                            tags: Vec::new(),
                        })
                        .collect();
                    state.mindspace.nodes_error = None;
                }
                (_, error) => {
                    state.mindspace.nodes_error =
                        Some(error.unwrap_or_else(|| "search failed".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceGraphLoaded {
            query_id, error, ..
        } => {
            if state.mindspace.nodes_query == query_id {
                state.mindspace.nodes_query = None;
            }
            if let Some(error) = error {
                state.mindspace.error = Some(error);
            }
        }
        RuntimeEvent::MindSpaceProposalsLoaded {
            query_id,
            page,
            error,
        } => {
            if state.mindspace.proposals_query != query_id {
                return;
            }
            state.mindspace.proposals_query = None;
            state.mindspace.proposals_loaded = true;
            match (page, error) {
                (Some(page), None) => {
                    state.mindspace.proposals = page.items;
                    state.mindspace.proposals_error = None;
                    if state.mindspace.selected_proposal >= state.mindspace.proposals.len() {
                        state.mindspace.selected_proposal =
                            state.mindspace.proposals.len().saturating_sub(1);
                    }
                }
                (_, error) => {
                    state.mindspace.proposals_error =
                        Some(error.unwrap_or_else(|| "proposals unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceProposalLoaded {
            query_id,
            proposal,
            error,
        } => {
            if state.mindspace.proposal_detail_query != query_id {
                return;
            }
            state.mindspace.proposal_detail_query = None;
            match (proposal, error) {
                (Some(proposal), None) => {
                    state.mindspace.proposal_detail = Some(*proposal);
                    state.mindspace.proposal_detail_error = None;
                    state.mindspace.proposal_scroll = 0;
                }
                (_, error) => {
                    state.mindspace.proposal_detail = None;
                    state.mindspace.proposal_detail_error =
                        Some(error.unwrap_or_else(|| "proposal unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceIssuesLoaded {
            query_id,
            page,
            error,
        } => {
            if state.mindspace.issues_query != query_id {
                return;
            }
            state.mindspace.issues_query = None;
            state.mindspace.issues_loaded = true;
            match (page, error) {
                (Some(page), None) => {
                    state.mindspace.issues = page.items;
                    state.mindspace.issues_error = None;
                    if state.mindspace.selected_issue >= state.mindspace.issues.len() {
                        state.mindspace.selected_issue =
                            state.mindspace.issues.len().saturating_sub(1);
                    }
                }
                (_, error) => {
                    state.mindspace.issues_error =
                        Some(error.unwrap_or_else(|| "attention items unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceIssueLoaded {
            query_id,
            issue,
            error,
        } => {
            if state.mindspace.issue_detail_query != query_id {
                return;
            }
            state.mindspace.issue_detail_query = None;
            match (issue, error) {
                (Some(issue), None) => {
                    state.mindspace.issue_detail = Some(*issue);
                    state.mindspace.issue_detail_error = None;
                    state.mindspace.issue_scroll = 0;
                }
                (_, error) => {
                    state.mindspace.issue_detail = None;
                    state.mindspace.issue_detail_error =
                        Some(error.unwrap_or_else(|| "attention item unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceAssetsLoaded {
            query_id,
            page,
            error,
        } => {
            if state.mindspace.assets_query != query_id {
                return;
            }
            state.mindspace.assets_query = None;
            state.mindspace.assets_loaded = true;
            match (page, error) {
                (Some(page), None) => {
                    state.mindspace.assets = page.items;
                    state.mindspace.assets_error = None;
                    if state.mindspace.selected_asset >= state.mindspace.assets.len() {
                        state.mindspace.selected_asset =
                            state.mindspace.assets.len().saturating_sub(1);
                    }
                }
                (_, error) => {
                    state.mindspace.assets_error =
                        Some(error.unwrap_or_else(|| "assets unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceAssetLoaded {
            query_id,
            asset,
            error,
        } => {
            if state.mindspace.asset_detail_query != query_id {
                return;
            }
            state.mindspace.asset_detail_query = None;
            match (asset, error) {
                (Some(asset), None) => {
                    state.mindspace.asset_detail = Some(*asset);
                    state.mindspace.asset_detail_error = None;
                    state.mindspace.asset_scroll = 0;
                }
                (_, error) => {
                    state.mindspace.asset_detail = None;
                    state.mindspace.asset_detail_error =
                        Some(error.unwrap_or_else(|| "asset unavailable".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceAssetSearchLoaded {
            query_id,
            page,
            error,
        } => {
            if state.mindspace.asset_search_query != query_id {
                return;
            }
            state.mindspace.asset_search_query = None;
            match (page, error) {
                (Some(page), None) => {
                    state.mindspace.asset_search_results = page.items;
                    state.mindspace.asset_search_error = None;
                    if state.mindspace.selected_asset >= state.mindspace.asset_search_results.len()
                    {
                        state.mindspace.selected_asset =
                            state.mindspace.asset_search_results.len().saturating_sub(1);
                    }
                }
                (_, error) => {
                    state.mindspace.asset_search_results.clear();
                    state.mindspace.asset_search_error =
                        Some(error.unwrap_or_else(|| "asset search failed".to_owned()));
                }
            }
        }
        RuntimeEvent::MindSpaceAssetProposalFinished {
            result, asset_id, ..
        } => {
            let message = format!(
                "asset {} · {}",
                result.action.replace('_', " "),
                result.message
            );
            if result.ok {
                state.mindspace.notice = Some(message);
                state.mindspace.error = None;
            } else {
                state.mindspace.error = Some(format!("{asset_id}: {}", result.message));
                state.mindspace.notice = None;
            }
            state.mindspace.assets_loaded = false;
        }
        RuntimeEvent::MindSpaceVisualAnalysisUpdated {
            asset_id,
            analysis,
            error,
            ..
        } => {
            if let Some(error) = error {
                state.mindspace.error = Some(format!("visual analysis {asset_id}: {error}"));
                return;
            }
            let Some(analysis) = analysis else {
                return;
            };
            if let Some(detail) = state.mindspace.asset_detail.as_mut()
                && detail.asset.asset_id == asset_id
            {
                if let Some(existing) = detail
                    .visual_analyses
                    .iter_mut()
                    .find(|row| row.analysis_id == analysis.analysis_id)
                {
                    *existing = (*analysis).clone();
                } else {
                    detail.visual_analyses.push((*analysis).clone());
                    detail.visual_analyses.sort_by(|left, right| {
                        left.page_identity
                            .cmp(&right.page_identity)
                            .then_with(|| left.kind.cmp(&right.kind))
                            .then_with(|| left.run_index.cmp(&right.run_index))
                    });
                }
                let row = &detail.visual_analyses;
                let latest = row
                    .iter()
                    .find(|item| item.analysis_id == analysis.analysis_id)
                    .map(|item| {
                        format!(
                            "{} {}",
                            item.status,
                            item.error_code.clone().unwrap_or_default()
                        )
                    })
                    .unwrap_or_default();
                state.mindspace.notice =
                    Some(format!("视觉解析更新：{asset_id} {}", latest.trim()));
                state.mindspace.error = None;
            } else if state.mindspace.selected_asset < state.mindspace.assets.len()
                && state.mindspace.assets[state.mindspace.selected_asset].asset_id == asset_id
            {
                state.mindspace.asset_detail = None;
                if let Some(effect) = request_asset_detail(state) {
                    let _ = effect;
                }
            }
        }
        RuntimeEvent::MindSpaceHealthLoaded {
            query_id, error, ..
        } => {
            if state.mindspace.status_query == query_id {
                state.mindspace.status_query = None;
            }
            if let Some(error) = error {
                state.mindspace.error = Some(error);
            }
        }
        RuntimeEvent::MindSpaceLayoutPlanLoaded {
            query_id, error, ..
        } => {
            if state.mindspace.status_query == query_id {
                state.mindspace.status_query = None;
            }
            if let Some(error) = error {
                state.mindspace.error = Some(error);
            }
        }
        RuntimeEvent::MindSpaceActionFinished {
            query_id,
            action,
            result,
        } => {
            if action == "configure_space" {
                if query_id.is_none() || state.mindspace.action_query != query_id {
                    return;
                }
                if result.ok {
                    // Drop all cached lists, previews and outstanding queries before
                    // requesting the new Space, even if the item counts match.
                    state.mindspace.reset();
                    activate(state);
                } else if let Some(setup) = &mut state.mindspace.setup {
                    setup.confirming = false;
                }
            }
            if state.mindspace.action_query == query_id {
                state.mindspace.action_query = None;
                state.mindspace.action_label = None;
                state.mindspace.action_started = None;
            }
            let message = if action == "configure_space" {
                result.message.clone()
            } else {
                format!("{} · {}", action.replace('_', " "), result.message)
            };
            if result.ok {
                state.mindspace.notice = Some(message.clone());
                state.mindspace.error = None;
            } else {
                state.mindspace.error = Some(result.message.clone());
                state.mindspace.notice = None;
            }
            if result.ok {
                state.mindspace.last_refresh = None;
                if result.action == "proposal_decision" || result.action == "proposal_commit" {
                    state.mindspace.proposal_detail = None;
                    state.mindspace.proposal_detail_query = None;
                    state.mindspace.proposals_loaded = false;
                }
                if result.action == "issue_action" || result.action == "issue_reassess" {
                    state.mindspace.issue_detail = None;
                    state.mindspace.issue_detail_query = None;
                    state.mindspace.issues_loaded = false;
                }
                if matches!(
                    result.action.as_str(),
                    "create_note" | "update_note" | "restore_revision" | "remember_note"
                ) {
                    state.mindspace.nodes_loaded = false;
                    state.mindspace.preview = None;
                    state.mindspace.preview_query = None;
                }
                if result.asset_id.is_some() || result.action.contains("asset") {
                    state.mindspace.assets_loaded = false;
                    state.mindspace.asset_detail = None;
                    state.mindspace.asset_detail_query = None;
                }
            }
            if result.ok {
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message,
                });
            }
        }
        RuntimeEvent::MindSpaceIssueReassessmentFinished {
            query_id,
            issue_id,
            result,
        } => {
            if state.mindspace.action_query == query_id {
                state.mindspace.action_query = None;
                state.mindspace.action_label = None;
                state.mindspace.action_started = None;
            }
            state.mindspace.issue_detail = None;
            state.mindspace.issue_detail_query = None;
            state.mindspace.issues_loaded = false;
            let message = if result.ok {
                let text = format!("{issue_id}: {}", result.message);
                state.mindspace.notice = Some(text.clone());
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message: text,
                });
                return;
            } else {
                result.message.clone()
            };
            state.mindspace.error = Some(message.clone());
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message,
            });
        }
        RuntimeEvent::MindSpaceProposalReassessmentFinished {
            query_id,
            proposal_id,
            result,
        } => {
            if state.mindspace.action_query == query_id {
                state.mindspace.action_query = None;
                state.mindspace.action_label = None;
                state.mindspace.action_started = None;
            }
            state.mindspace.proposal_detail = None;
            state.mindspace.proposal_detail_query = None;
            state.mindspace.proposals_loaded = false;
            let message = if result.ok {
                let text = format!("{proposal_id}: {}", result.message);
                state.mindspace.notice = Some(text.clone());
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message: text,
                });
                return;
            } else {
                result.message.clone()
            };
            state.mindspace.error = Some(message.clone());
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message,
            });
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Activation and queries
// ---------------------------------------------------------------------------

pub fn open(state: &mut AppState) -> Vec<Effect> {
    state.memory = Default::default();
    state.mindspace.reset();
    state.active_screen = Screen::Memory;
    state.screen_scroll = 0;
    activate(state);
    if !state.runtime_connected {
        state.mindspace.status_error = Some(state.t().connection_lost.to_string());
        return Vec::new();
    }
    vec![send_status_query(state, Instant::now())]
}

/// `/memory`: the unified memory management tab over the active Space. It uses
/// the same MindSpace overlay and projections; only the list projection is
/// restricted to `06-Memory` and the memory facets are interactive.
pub fn open_memory(state: &mut AppState) -> Vec<Effect> {
    let mut effects = open(state);
    switch_tab(state, MindSpaceTab::Memory);
    effects.extend(tail_queries(state, Instant::now()));
    effects
}

pub fn activate(state: &mut AppState) {
    let now = Instant::now();
    state.mindspace.active = true;
    state.mindspace.status_query = None;
    state.mindspace.status_error = None;
    state.mindspace.nodes_loaded = false;
    state.mindspace.proposals_loaded = false;
    state.mindspace.issues_loaded = false;
    state.mindspace.last_refresh = Some(now);
    state.mindspace.last_lists_refresh = None;
    state.mindspace.error = None;
    state.mindspace.notice = None;
    state.mindspace.detail_kind = None;
    state.mindspace.expanded = false;
}

fn primary_ready(state: &AppState) -> bool {
    state
        .mindspace
        .status
        .as_ref()
        .is_some_and(|status| status.backend == "mindspace" && status.initialized)
}

fn filtered_nodes(state: &AppState) -> Vec<&UiMindSpaceNodeSummary> {
    let filter = state.mindspace.filter.trim().to_lowercase();
    if state.mindspace.tab == MindSpaceTab::Memory {
        return state
            .mindspace
            .nodes
            .iter()
            .filter(|node| {
                let Some(parts) = memory_path_parts(&node.path) else {
                    return false;
                };
                if let Some(scope) = state.mindspace.memory_scope.as_deref()
                    && parts.scope != scope
                {
                    return false;
                }
                if let Some(category) = state.mindspace.memory_category.as_deref()
                    && parts.category != category
                {
                    return false;
                }
                if let Some(status) = state.mindspace.memory_status_filter.as_deref()
                    && node.status != status
                {
                    return false;
                }
                if filter.is_empty() {
                    return true;
                }
                node.path.to_lowercase().contains(&filter)
                    || node.title.to_lowercase().contains(&filter)
                    || node.status.to_lowercase().contains(&filter)
                    || node.trust.to_lowercase().contains(&filter)
            })
            .collect();
    }
    state
        .mindspace
        .nodes
        .iter()
        .filter(|node| {
            if filter.is_empty() {
                return true;
            }
            node.path.to_lowercase().contains(&filter)
                || node.title.to_lowercase().contains(&filter)
                || node.node_type.to_lowercase().contains(&filter)
                || node.status.to_lowercase().contains(&filter)
        })
        .collect()
}

fn selected_node(state: &AppState) -> Option<&UiMindSpaceNodeSummary> {
    let nodes = filtered_nodes(state);
    nodes
        .get(
            state
                .mindspace
                .selected_node
                .min(nodes.len().saturating_sub(1)),
        )
        .copied()
}

fn selected_proposal(state: &AppState) -> Option<&UiMindSpaceProposalSummary> {
    state.mindspace.proposals.get(
        state
            .mindspace
            .selected_proposal
            .min(state.mindspace.proposals.len().saturating_sub(1)),
    )
}

fn selected_issue(state: &AppState) -> Option<&UiMindSpaceIssueSummary> {
    state.mindspace.issues.get(
        state
            .mindspace
            .selected_issue
            .min(state.mindspace.issues.len().saturating_sub(1)),
    )
}

pub(crate) fn send_status_query(state: &mut AppState, now: Instant) -> Effect {
    let query_id = CommandId::generate();
    state.mindspace.status_query = Some(query_id.clone());
    state.mindspace.last_refresh = Some(now);
    Effect::Send(ClientCommand::QueryMindSpace {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
    })
}

fn send_nodes_query(state: &mut AppState, now: Instant) -> Option<Effect> {
    if state.mindspace.nodes_query.is_some() {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.nodes_query = Some(query_id.clone());
    state.mindspace.last_lists_refresh = Some(now);
    Some(Effect::Send(ClientCommand::ListMindSpaceNodes {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        directory: if state.mindspace.tab == MindSpaceTab::Memory {
            Some("06-Memory".to_owned())
        } else {
            None
        },
        limit: Some(200),
        offset: Some(0),
    }))
}

fn send_memory_dream_query(state: &mut AppState) -> Option<Effect> {
    if state.mindspace.memory_dream_query.is_some() || state.mindspace.action_query.is_some() {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.memory_dream_query = Some(query_id.clone());
    Some(Effect::Send(ClientCommand::ControlMemoryDream {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        action: MemoryDreamControl::Status,
    }))
}

/// Queue one typed memory governance command. Both the memory and MindSpace
/// action slots point at the same query id so the settled MemoryActionFinished
/// lands on the MindSpace notice/error surfaces and re-reads the projections.
fn send_memory_governance(
    state: &mut AppState,
    query_id: CommandId,
    label: &str,
    command: ClientCommand,
) -> Vec<Effect> {
    if !begin_action(state, query_id.clone(), label) {
        return Vec::new();
    }
    state.memory.action_query = Some(query_id);
    vec![Effect::Send(command)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryFilter {
    Scope,
    Status,
    Category,
}

fn cycle_value(current: Option<&str>, order: &[&str]) -> Option<String> {
    let current = current.unwrap_or("all");
    let index = order
        .iter()
        .position(|value| *value == current)
        .unwrap_or(0);
    let next = order[(index + 1) % order.len()];
    (next != "all").then(|| next.to_owned())
}

fn cycle_memory_filter(state: &mut AppState, filter: MemoryFilter) {
    match filter {
        MemoryFilter::Scope => {
            state.mindspace.memory_scope =
                cycle_value(state.mindspace.memory_scope.as_deref(), &MEMORY_SCOPE_ORDER);
        }
        MemoryFilter::Status => {
            state.mindspace.memory_status_filter = cycle_value(
                state.mindspace.memory_status_filter.as_deref(),
                &MEMORY_STATUS_ORDER,
            );
        }
        MemoryFilter::Category => {
            let mut order: Vec<&str> = vec!["all"];
            order.extend(MEMORY_CATEGORIES);
            state.mindspace.memory_category =
                cycle_value(state.mindspace.memory_category.as_deref(), &order);
        }
    }
    state.mindspace.selected_node = 0;
    state.mindspace.preview_scroll = 0;
}

fn memory_tab_list(state: &AppState) -> bool {
    state.mindspace.tab == MindSpaceTab::Memory && state.mindspace.detail_kind.is_none()
}

fn memory_open_prompt(state: &mut AppState, kind: MemoryPromptKind) {
    let Some(node) = selected_node(state).cloned() else {
        return;
    };
    if kind == MemoryPromptKind::ForgetFact && node.content_hash.is_empty() {
        state.mindspace.error = Some(state.t().mindspace.memory_prompt_invalid.to_string());
        return;
    }
    let input = if kind == MemoryPromptKind::Promote {
        node.title.clone()
    } else {
        String::new()
    };
    state.mindspace.memory_prompt = Some(MemoryPrompt {
        kind,
        step: 0,
        node,
        first: String::new(),
        input,
    });
    state.mindspace.error = None;
}

fn handle_memory_prompt_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(mut prompt) = state.mindspace.memory_prompt.take() else {
        return Vec::new();
    };
    match key.code {
        KeyCode::Esc => return Vec::new(),
        KeyCode::Enter => {
            let value = prompt.input.trim().to_owned();
            if value.is_empty() {
                state.mindspace.error = Some(state.t().mindspace.memory_prompt_invalid.to_string());
                state.mindspace.memory_prompt = Some(prompt);
                return Vec::new();
            }
            match prompt.kind {
                MemoryPromptKind::CorrectFact => {
                    if prompt.step == 0 {
                        prompt.first = value;
                        prompt.step = 1;
                        prompt.input.clear();
                        state.mindspace.memory_prompt = Some(prompt);
                        return Vec::new();
                    }
                    let query_id = CommandId::generate();
                    return send_memory_governance(
                        state,
                        query_id.clone(),
                        "correct_fact",
                        ClientCommand::CorrectMemoryFact {
                            session_id: state.session_id.clone(),
                            query_id: Some(query_id),
                            path: prompt.node.path.clone(),
                            fact: prompt.first,
                            new_fact: value,
                        },
                    );
                }
                MemoryPromptKind::ForgetFact => {
                    let scope = memory_path_parts(&prompt.node.path)
                        .map(|parts| {
                            if parts.scope == "global" {
                                "global"
                            } else {
                                "workspace"
                            }
                        })
                        .unwrap_or("workspace")
                        .to_owned();
                    let query_id = CommandId::generate();
                    return send_memory_governance(
                        state,
                        query_id.clone(),
                        "forget_fact",
                        ClientCommand::ForgetMemoryFact {
                            session_id: state.session_id.clone(),
                            query_id: Some(query_id),
                            scope,
                            path: prompt.node.path.clone(),
                            content_hash: prompt.node.content_hash.clone(),
                            fact: value,
                        },
                    );
                }
                MemoryPromptKind::Promote => {
                    if prompt.step == 0 {
                        prompt.first = value;
                        prompt.step = 1;
                        prompt.input.clear();
                        state.mindspace.memory_prompt = Some(prompt);
                        return Vec::new();
                    }
                    let query_id = CommandId::generate();
                    return send_memory_governance(
                        state,
                        query_id.clone(),
                        "promote",
                        ClientCommand::PromoteMemory {
                            session_id: state.session_id.clone(),
                            query_id: Some(query_id),
                            paths: vec![prompt.node.path.clone()],
                            title: prompt.first,
                            content: value,
                            directory: None,
                        },
                    );
                }
            }
        }
        KeyCode::Backspace => {
            prompt.input.pop();
        }
        KeyCode::Char(character) => prompt.input.push(character),
        _ => {}
    }
    state.mindspace.memory_prompt = Some(prompt);
    Vec::new()
}

fn memory_archive_toggle(state: &mut AppState) -> Vec<Effect> {
    let Some(node) = selected_node(state).cloned() else {
        return Vec::new();
    };
    let query_id = CommandId::generate();
    if node.status == "archived" {
        send_memory_governance(
            state,
            query_id.clone(),
            "restore",
            ClientCommand::RestoreMemory {
                session_id: state.session_id.clone(),
                query_id: Some(query_id),
                path: node.path,
            },
        )
    } else {
        send_memory_governance(
            state,
            query_id.clone(),
            "archive",
            ClientCommand::ArchiveMemory {
                session_id: state.session_id.clone(),
                query_id: Some(query_id),
                path: node.path,
            },
        )
    }
}

fn memory_run_dream(state: &mut AppState) -> Vec<Effect> {
    let query_id = CommandId::generate();
    send_memory_governance(
        state,
        query_id.clone(),
        "dream",
        ClientCommand::RunMemoryDream {
            session_id: state.session_id.clone(),
            query_id: Some(query_id),
            batch: false,
        },
    )
}

fn memory_toggle_pause(state: &mut AppState) -> Vec<Effect> {
    let action = if state
        .mindspace
        .memory_dream
        .as_ref()
        .is_some_and(|dream| dream.paused)
    {
        MemoryDreamControl::Resume
    } else {
        MemoryDreamControl::Pause
    };
    let query_id = CommandId::generate();
    send_memory_governance(
        state,
        query_id.clone(),
        "dream_control",
        ClientCommand::ControlMemoryDream {
            session_id: state.session_id.clone(),
            query_id: Some(query_id),
            action,
        },
    )
}

fn memory_cancel_dream(state: &mut AppState) -> Vec<Effect> {
    let query_id = CommandId::generate();
    send_memory_governance(
        state,
        query_id.clone(),
        "dream_cancel",
        ClientCommand::ControlMemoryDream {
            session_id: state.session_id.clone(),
            query_id: Some(query_id),
            action: MemoryDreamControl::Cancel,
        },
    )
}

fn memory_reindex(state: &mut AppState) -> Vec<Effect> {
    let query_id = CommandId::generate();
    send_memory_governance(
        state,
        query_id.clone(),
        "reindex",
        ClientCommand::ReindexMemory {
            session_id: state.session_id.clone(),
            query_id: Some(query_id),
        },
    )
}

fn send_proposals_query(state: &mut AppState, now: Instant) -> Option<Effect> {
    if state.mindspace.proposals_query.is_some() {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.proposals_query = Some(query_id.clone());
    state.mindspace.last_lists_refresh = Some(now);
    Some(Effect::Send(ClientCommand::ListMindSpaceProposals {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        state: None,
        limit: Some(200),
        offset: Some(0),
    }))
}

fn send_issues_query(state: &mut AppState, now: Instant) -> Option<Effect> {
    if state.mindspace.issues_query.is_some() {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.issues_query = Some(query_id.clone());
    state.mindspace.last_lists_refresh = Some(now);
    Some(Effect::Send(ClientCommand::ListMindSpaceIssues {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        status: None,
        kind: None,
        limit: Some(200),
        offset: Some(0),
    }))
}

fn send_assets_query(state: &mut AppState, now: Instant) -> Option<Effect> {
    if state.mindspace.assets_query.is_some() {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.assets_query = Some(query_id.clone());
    state.mindspace.last_lists_refresh = Some(now);
    Some(Effect::Send(ClientCommand::ListMindSpaceAssets {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        parse_status: None,
        limit: Some(100),
        offset: Some(0),
    }))
}

fn send_asset_search_query(state: &mut AppState, now: Instant) -> Option<Effect> {
    let query = state.mindspace.filter.trim().to_owned();
    if query.is_empty()
        || query.chars().count() > 200
        || state.mindspace.asset_search_query.is_some()
    {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.asset_search_query = Some(query_id.clone());
    state.mindspace.asset_search_for = Some(query.clone());
    state.mindspace.last_lists_refresh = Some(now);
    Some(Effect::Send(ClientCommand::SearchMindSpaceAssets {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        query,
        limit: Some(50),
        offset: Some(0),
    }))
}

fn selected_asset_id(state: &AppState) -> Option<String> {
    let filter_active =
        state.mindspace.tab == MindSpaceTab::Resources && !state.mindspace.filter.trim().is_empty();
    if filter_active {
        state
            .mindspace
            .asset_search_results
            .get(
                state
                    .mindspace
                    .selected_asset
                    .min(state.mindspace.asset_search_results.len().saturating_sub(1)),
            )
            .map(|hit| hit.asset_id.clone())
    } else {
        state
            .mindspace
            .assets
            .get(
                state
                    .mindspace
                    .selected_asset
                    .min(state.mindspace.assets.len().saturating_sub(1)),
            )
            .map(|asset| asset.asset_id.clone())
    }
}

fn request_asset_detail(state: &mut AppState) -> Option<Effect> {
    if state.mindspace.asset_detail_query.is_some() {
        return None;
    }
    let asset_id = selected_asset_id(state)?;
    if state
        .mindspace
        .asset_detail
        .as_ref()
        .is_some_and(|detail| detail.asset.asset_id == asset_id)
    {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.asset_detail_query = Some(query_id.clone());
    state.mindspace.asset_detail = None;
    state.mindspace.asset_detail_error = None;
    Some(Effect::Send(ClientCommand::ReadMindSpaceAsset {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        asset_id,
        max_original_bytes: Some(0),
        max_chunks: Some(50),
    }))
}

fn request_preview(state: &mut AppState) -> Option<Effect> {
    if state.mindspace.preview_query.is_some() {
        return None;
    }
    let node_id = selected_node(state)?.node_id.clone();
    if state
        .mindspace
        .preview
        .as_ref()
        .is_some_and(|preview| preview.node.node_id == node_id)
    {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.preview_query = Some(query_id.clone());
    state.mindspace.preview_loading = true;
    state.mindspace.preview_error = None;
    state.mindspace.preview = None;
    Some(Effect::Send(ClientCommand::ReadMindSpaceNode {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        node_id,
        links_offset: None,
        max_content_bytes: Some(256 * 1024),
    }))
}

fn request_proposal_detail(state: &mut AppState) -> Option<Effect> {
    if state.mindspace.proposal_detail_query.is_some() {
        return None;
    }
    let proposal_id = selected_proposal(state)?.proposal_id.clone();
    if state
        .mindspace
        .proposal_detail
        .as_ref()
        .is_some_and(|detail| detail.proposal.proposal_id == proposal_id)
    {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.proposal_detail_query = Some(query_id.clone());
    Some(Effect::Send(ClientCommand::ReadMindSpaceProposal {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        proposal_id,
    }))
}

fn request_issue_detail(state: &mut AppState) -> Option<Effect> {
    if state.mindspace.issue_detail_query.is_some() {
        return None;
    }
    let issue_id = selected_issue(state)?.issue_id.clone();
    if state
        .mindspace
        .issue_detail
        .as_ref()
        .is_some_and(|detail| detail.issue.issue_id == issue_id)
    {
        return None;
    }
    let query_id = CommandId::generate();
    state.mindspace.issue_detail_query = Some(query_id.clone());
    Some(Effect::Send(ClientCommand::ReadMindSpaceIssue {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        issue_id,
    }))
}

/// Queries the open MindSpace page still owes.
pub fn tail_queries(state: &mut AppState, now: Instant) -> Vec<Effect> {
    if !state.mindspace.active || state.active_screen != Screen::Memory {
        return Vec::new();
    }
    let mut effects = Vec::new();
    if state.mindspace.status_query.is_none() {
        let due = state.mindspace.status.is_none()
            || state
                .mindspace
                .last_refresh
                .is_none_or(|last| now.saturating_duration_since(last) >= STATUS_REFRESH);
        if due {
            effects.push(send_status_query(state, now));
        }
    }
    if let Some(action_started) = state.mindspace.action_started
        && state.mindspace.action_query.is_some()
        && !state.mindspace.action_timed_out
        && now.saturating_duration_since(action_started) >= ACTION_UNKNOWN_AFTER
    {
        state.mindspace.action_timed_out = true;
        state.mindspace.notice = Some(state.t().mindspace.action_unknown.to_string());
    }
    if !primary_ready(state) {
        return effects;
    }
    // Periodic list refresh keeps background Dream/Capture results visible.
    if state.mindspace.status_query.is_none()
        && state
            .mindspace
            .last_lists_refresh
            .is_none_or(|last| now.saturating_duration_since(last) >= LISTS_REFRESH)
    {
        if state.mindspace.nodes_query.is_none() {
            state.mindspace.nodes_loaded = false;
        }
        if state.mindspace.proposals_query.is_none() {
            state.mindspace.proposals_loaded = false;
        }
        if state.mindspace.issues_query.is_none() {
            state.mindspace.issues_loaded = false;
        }
        if state.mindspace.tab == MindSpaceTab::Resources {
            if state.mindspace.filter.trim().is_empty() {
                state.mindspace.assets_loaded = false;
            } else {
                state.mindspace.asset_search_for = None;
            }
        }
        if state.mindspace.tab == MindSpaceTab::Memory {
            // Dream controls change Space state only, not Vault files; a
            // bounded status re-read lets another client's pause/resume/cancel
            // converge without an event for that state field. Keep the last
            // snapshot visible and actionable while the re-read is in flight.
            state.mindspace.memory_dream_stale = true;
        }
    }
    if !state.mindspace.nodes_loaded
        && let Some(effect) = send_nodes_query(state, now)
    {
        effects.push(effect);
    }
    if !state.mindspace.proposals_loaded
        && let Some(effect) = send_proposals_query(state, now)
    {
        effects.push(effect);
    }
    if !state.mindspace.issues_loaded
        && let Some(effect) = send_issues_query(state, now)
    {
        effects.push(effect);
    }
    if state.mindspace.tab == MindSpaceTab::Resources {
        if state.mindspace.filter.trim().is_empty() {
            if !state.mindspace.assets_loaded
                && let Some(effect) = send_assets_query(state, now)
            {
                effects.push(effect);
            }
        } else if state.mindspace.asset_search_query.is_none()
            && state.mindspace.asset_search_for.as_deref() != Some(state.mindspace.filter.trim())
            && let Some(effect) = send_asset_search_query(state, now)
        {
            effects.push(effect);
        }
    }
    if state.mindspace.tab == MindSpaceTab::Memory
        && (state.mindspace.memory_dream.is_none() || state.mindspace.memory_dream_stale)
        && let Some(effect) = send_memory_dream_query(state)
    {
        effects.push(effect);
    }
    if state.mindspace.nodes_loaded
        && let Some(effect) = request_preview(state)
    {
        effects.push(effect);
    }
    match state.mindspace.detail_kind.as_deref() {
        Some("proposal") if state.mindspace.proposals_loaded => {
            if let Some(effect) = request_proposal_detail(state) {
                effects.push(effect);
            }
        }
        Some("issue") if state.mindspace.issues_loaded => {
            if let Some(effect) = request_issue_detail(state) {
                effects.push(effect);
            }
        }
        Some("asset") => {
            if let Some(effect) = request_asset_detail(state) {
                effects.push(effect);
            }
        }
        _ => {}
    }
    effects
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

fn begin_action(state: &mut AppState, query_id: CommandId, label: &str) -> bool {
    if state.mindspace.action_query.is_some() {
        state.mindspace.error = Some(state.t().mindspace.action_busy.to_string());
        return false;
    }
    state.mindspace.error = None;
    state.mindspace.notice = Some(state.t().mindspace.action_pending.to_string());
    state.mindspace.action_query = Some(query_id);
    state.mindspace.action_label = Some(label.to_owned());
    state.mindspace.action_started = Some(Instant::now());
    state.mindspace.action_timed_out = false;
    true
}

fn refresh(state: &mut AppState, now: Instant) -> Vec<Effect> {
    state.mindspace.status_query = None;
    state.mindspace.nodes_query = None;
    state.mindspace.proposals_query = None;
    state.mindspace.issues_query = None;
    state.mindspace.preview_query = None;
    state.mindspace.proposal_detail_query = None;
    state.mindspace.issue_detail_query = None;
    state.mindspace.last_refresh = None;
    state.mindspace.last_lists_refresh = None;
    state.mindspace.nodes_loaded = false;
    state.mindspace.proposals_loaded = false;
    state.mindspace.issues_loaded = false;
    state.mindspace.preview = None;
    state.mindspace.preview_loading = false;
    state.mindspace.preview_error = None;
    state.mindspace.proposal_detail = None;
    state.mindspace.proposal_detail_error = None;
    state.mindspace.issue_detail = None;
    state.mindspace.issue_detail_error = None;
    state.mindspace.error = None;
    state.mindspace.notice = None;
    state.mindspace.status = None;
    // Keep the selected tab and detail open flags; data reloads under them.
    tail_queries(state, now)
}

fn propose_decision(
    state: &mut AppState,
    action: UiMindSpaceProposalAction,
    label: &str,
) -> Vec<Effect> {
    let Some(detail) = state.mindspace.proposal_detail.clone() else {
        return Vec::new();
    };
    let query_id = CommandId::generate();
    if !begin_action(state, query_id.clone(), label) {
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::DecideMindSpaceProposal {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        proposal_id: detail.proposal.proposal_id,
        action,
        expected_content_hash: detail.proposal.content_hash,
        reason: Some("decided in TUI".to_owned()),
    })]
}

fn commit_proposal_action(state: &mut AppState) -> Vec<Effect> {
    let Some(detail) = state.mindspace.proposal_detail.clone() else {
        return Vec::new();
    };
    let query_id = CommandId::generate();
    if !begin_action(state, query_id.clone(), "commit") {
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::CommitMindSpaceProposal {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        proposal_id: detail.proposal.proposal_id,
        expected_content_hash: detail.proposal.content_hash,
    })]
}

fn decide_issue_action(
    state: &mut AppState,
    action: UiMindSpaceIssueAction,
    label: &str,
) -> Vec<Effect> {
    let Some(detail) = state.mindspace.issue_detail.clone() else {
        return Vec::new();
    };
    let query_id = CommandId::generate();
    if !begin_action(state, query_id.clone(), label) {
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::DecideMindSpaceIssue {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        issue_id: detail.issue.issue_id,
        issue_revision: detail.issue.revision,
        action,
        reason: Some("decided in TUI".to_owned()),
    })]
}

fn reassess_issue_action(state: &mut AppState) -> Vec<Effect> {
    let Some(detail) = state.mindspace.issue_detail.clone() else {
        return Vec::new();
    };
    let query_id = CommandId::generate();
    if !begin_action(state, query_id.clone(), "reassess") {
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::ReassessMindSpaceIssue {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        space_id: None,
        issue_id: detail.issue.issue_id,
        issue_revision: detail.issue.revision,
    })]
}

pub fn apply_memory_action(
    state: &mut AppState,
    query_id: Option<&CommandId>,
    result: UiMemoryActionResult,
) {
    // A background Dream status answer is its own slot and never consumes an
    // action's notice or error.
    if query_id.is_some() && state.mindspace.memory_dream_query.as_ref() == query_id {
        state.mindspace.memory_dream_query = None;
        state.mindspace.memory_dream_stale = false;
        if let Some(dream) = result.dream {
            state.mindspace.memory_dream = Some(dream);
        }
        if !result.ok {
            state.mindspace.error = Some(result.message);
        }
        return;
    }
    let matched_memory = query_id.is_some() && state.memory.action_query.as_ref() == query_id;
    let matched_mindspace = query_id.is_some() && state.mindspace.action_query.as_ref() == query_id;
    if !matched_memory && !matched_mindspace {
        return;
    }
    state.memory.action_query = None;
    state.mindspace.action_query = None;
    state.mindspace.action_started = None;
    state.mindspace.action_label = None;
    let UiMemoryActionResult {
        ok, message, dream, ..
    } = result;
    if let Some(dream) = dream {
        state.mindspace.memory_dream = Some(dream);
        state.mindspace.memory_dream_stale = false;
        // Any status request started before this action carries an older
        // pause/running snapshot; clearing its slot makes the late answer
        // stale instead of rolling back the result the user just triggered.
        state.mindspace.memory_dream_query = None;
    }
    if ok && message.trim().is_empty() && state.mindspace.memory_dream_query.is_some() {
        state.mindspace.memory_dream_query = None;
    }
    if ok {
        state.mindspace.notice = Some(message);
        state.mindspace.error = None;
        state.mindspace.nodes_loaded = false;
    } else {
        state.mindspace.error = Some(message);
        state.mindspace.notice = None;
    }
}

// ---------------------------------------------------------------------------
// Keys and mouse
// ---------------------------------------------------------------------------

fn visible(state: &AppState) -> bool {
    state.size.0 >= 20 && state.size.1 >= 10
}

fn handle_filter_key(state: &mut AppState, key: &KeyEvent) {
    match key.code {
        KeyCode::Esc | KeyCode::Enter => state.mindspace.filter_editing = false,
        KeyCode::Backspace => {
            state.mindspace.filter.pop();
            state.mindspace.selected_node = 0;
            state.mindspace.selected_asset = 0;
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.mindspace.filter.clear();
            state.mindspace.selected_node = 0;
            state.mindspace.selected_asset = 0;
        }
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            state.mindspace.filter.push(character);
            state.mindspace.selected_node = 0;
            state.mindspace.selected_asset = 0;
            state.mindspace.asset_search_for = None;
        }
        _ => {}
    }
}

fn switch_tab(state: &mut AppState, tab: MindSpaceTab) {
    let previous = state.mindspace.tab;
    state.mindspace.tab = tab;
    state.mindspace.detail_kind = None;
    state.mindspace.expanded = false;
    state.mindspace.proposal_scroll = 0;
    state.mindspace.issue_scroll = 0;
    state.mindspace.preview_scroll = 0;
    state.mindspace.filter_editing = false;
    state.mindspace.memory_prompt = None;
    // The node list projection is directory-scoped: leaving or entering the
    // memory tab reloads it for the right directory instead of showing the
    // previous projection.
    if tab == MindSpaceTab::Memory || previous == MindSpaceTab::Memory {
        state.mindspace.nodes_loaded = false;
        state.mindspace.nodes_error = None;
        state.mindspace.nodes_query = None;
    }
    if tab == MindSpaceTab::Memory {
        state.mindspace.selected_node = 0;
        state.mindspace.nodes_truncated = false;
    }
    if tab == MindSpaceTab::Proposals {
        state.mindspace.proposals_loaded = false;
    }
    if tab == MindSpaceTab::Issues {
        state.mindspace.issues_loaded = false;
    }
    if tab == MindSpaceTab::Resources {
        state.mindspace.assets_loaded = false;
        state.mindspace.asset_search_for = None;
    }
    state.mindspace.asset_scroll = 0;
}

pub fn handle_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if !visible(state) {
        if key.code == KeyCode::Esc {
            crate::memory::close(state);
        }
        return Vec::new();
    }
    if state.mindspace.setup.is_some() {
        return setup::key(state, key);
    }
    if state.mindspace.memory_prompt.is_some() {
        return handle_memory_prompt_key(state, key);
    }
    // Local filter text owns every character while editing; otherwise a
    // query containing `s/t/g/a/c/f/p/d/u/x/i` would trigger governance keys.
    if state.mindspace.filter_editing {
        handle_filter_key(state, key);
        return Vec::new();
    }
    // The unified memory tab owns its letters before the global overlay keys
    // (for example `c` would otherwise open the Space setup form).
    if memory_tab_list(state) && key.modifiers.is_empty() && primary_ready(state) {
        match key.code {
            KeyCode::Char('s') => {
                cycle_memory_filter(state, MemoryFilter::Scope);
                return Vec::new();
            }
            KeyCode::Char('t') => {
                cycle_memory_filter(state, MemoryFilter::Status);
                return Vec::new();
            }
            KeyCode::Char('g') => {
                cycle_memory_filter(state, MemoryFilter::Category);
                return Vec::new();
            }
            KeyCode::Char('a') => return memory_archive_toggle(state),
            KeyCode::Char('c') => {
                memory_open_prompt(state, MemoryPromptKind::CorrectFact);
                return Vec::new();
            }
            KeyCode::Char('f') => {
                memory_open_prompt(state, MemoryPromptKind::ForgetFact);
                return Vec::new();
            }
            KeyCode::Char('p') => {
                memory_open_prompt(state, MemoryPromptKind::Promote);
                return Vec::new();
            }
            KeyCode::Char('d') => return memory_run_dream(state),
            KeyCode::Char('u') => return memory_toggle_pause(state),
            KeyCode::Char('x') => return memory_cancel_dream(state),
            KeyCode::Char('i') => return memory_reindex(state),
            _ => {}
        }
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        if key.code == KeyCode::Char('f') {
            state.memory.fullscreen = !state.memory.fullscreen;
        }
        return Vec::new();
    }
    if state.mindspace.detail_kind.as_deref() == Some("note") {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Left => {
                state.mindspace.detail_kind = None;
                state.mindspace.preview_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.mindspace.preview_scroll = state.mindspace.preview_scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.mindspace.preview_scroll = state.mindspace.preview_scroll.saturating_add(1);
            }
            KeyCode::PageUp => {
                state.mindspace.preview_scroll =
                    state.mindspace.preview_scroll.saturating_sub(DETAIL_PAGE);
            }
            KeyCode::PageDown => {
                state.mindspace.preview_scroll =
                    state.mindspace.preview_scroll.saturating_add(DETAIL_PAGE);
            }
            KeyCode::Char('r') => return refresh(state, Instant::now()),
            _ => {}
        }
        return Vec::new();
    }
    if state.mindspace.detail_kind.as_deref() == Some("proposal") {
        match key.code {
            KeyCode::Esc | KeyCode::Left => {
                state.mindspace.detail_kind = None;
                state.mindspace.proposal_scroll = 0;
                return Vec::new();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.mindspace.proposal_scroll = state.mindspace.proposal_scroll.saturating_sub(1);
                return Vec::new();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.mindspace.proposal_scroll = state.mindspace.proposal_scroll.saturating_add(1);
                return Vec::new();
            }
            KeyCode::PageUp => {
                state.mindspace.proposal_scroll =
                    state.mindspace.proposal_scroll.saturating_sub(DETAIL_PAGE);
                return Vec::new();
            }
            KeyCode::PageDown => {
                state.mindspace.proposal_scroll =
                    state.mindspace.proposal_scroll.saturating_add(DETAIL_PAGE);
                return Vec::new();
            }
            KeyCode::Char('a') => {
                return propose_decision(state, UiMindSpaceProposalAction::Approve, "approve");
            }
            KeyCode::Char('x') => {
                return propose_decision(state, UiMindSpaceProposalAction::Reject, "reject");
            }
            KeyCode::Char('d') => {
                return propose_decision(state, UiMindSpaceProposalAction::Defer, "defer");
            }
            KeyCode::Char('u') => {
                return propose_decision(state, UiMindSpaceProposalAction::Resume, "resume");
            }
            KeyCode::Char('c') => return commit_proposal_action(state),
            KeyCode::Char('r') => return refresh(state, Instant::now()),
            _ => return Vec::new(),
        }
    }
    if state.mindspace.detail_kind.as_deref() == Some("issue") {
        match key.code {
            KeyCode::Esc | KeyCode::Left => {
                state.mindspace.detail_kind = None;
                state.mindspace.issue_scroll = 0;
                return Vec::new();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.mindspace.issue_scroll = state.mindspace.issue_scroll.saturating_sub(1);
                return Vec::new();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.mindspace.issue_scroll = state.mindspace.issue_scroll.saturating_add(1);
                return Vec::new();
            }
            KeyCode::PageUp => {
                state.mindspace.issue_scroll =
                    state.mindspace.issue_scroll.saturating_sub(DETAIL_PAGE);
                return Vec::new();
            }
            KeyCode::PageDown => {
                state.mindspace.issue_scroll =
                    state.mindspace.issue_scroll.saturating_add(DETAIL_PAGE);
                return Vec::new();
            }
            KeyCode::Char('s') => {
                return decide_issue_action(state, UiMindSpaceIssueAction::Resolve, "resolve");
            }
            KeyCode::Char('d') => {
                return decide_issue_action(state, UiMindSpaceIssueAction::Defer, "defer");
            }
            KeyCode::Char('x') => {
                return decide_issue_action(state, UiMindSpaceIssueAction::Ignore, "ignore");
            }
            KeyCode::Char('o') => {
                return decide_issue_action(state, UiMindSpaceIssueAction::Reopen, "reopen");
            }
            KeyCode::Char('e') => return reassess_issue_action(state),
            KeyCode::Char('r') => return refresh(state, Instant::now()),
            _ => return Vec::new(),
        }
    }
    if state.mindspace.detail_kind.as_deref() == Some("asset") {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Left => {
                state.mindspace.detail_kind = None;
                state.mindspace.asset_scroll = 0;
                return Vec::new();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.mindspace.asset_scroll = state.mindspace.asset_scroll.saturating_sub(1);
                return Vec::new();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.mindspace.asset_scroll = state.mindspace.asset_scroll.saturating_add(1);
                return Vec::new();
            }
            KeyCode::PageUp => {
                state.mindspace.asset_scroll =
                    state.mindspace.asset_scroll.saturating_sub(DETAIL_PAGE);
                return Vec::new();
            }
            KeyCode::PageDown => {
                state.mindspace.asset_scroll =
                    state.mindspace.asset_scroll.saturating_add(DETAIL_PAGE);
                return Vec::new();
            }
            KeyCode::Char('r') => {
                state.mindspace.asset_detail = None;
                state.mindspace.asset_detail_query = None;
                return tail_queries(state, Instant::now());
            }
            _ => return Vec::new(),
        }
    }
    match key.code {
        KeyCode::Char('c' | 'o') if key.modifiers.is_empty() => {
            setup::start(state, key.code == KeyCode::Char('c'));
            Vec::new()
        }
        KeyCode::Esc => {
            crate::memory::close(state);
            Vec::new()
        }
        _ if !primary_ready(state) && key.code != KeyCode::Char('r') => Vec::new(),
        KeyCode::Tab | KeyCode::BackTab => {
            let next = match state.mindspace.tab {
                MindSpaceTab::Notes => MindSpaceTab::Proposals,
                MindSpaceTab::Proposals => MindSpaceTab::Issues,
                MindSpaceTab::Issues => MindSpaceTab::Resources,
                MindSpaceTab::Resources => MindSpaceTab::Memory,
                MindSpaceTab::Memory => MindSpaceTab::Notes,
            };
            switch_tab(state, next);
            let mut effects = tail_queries(state, Instant::now());
            if next == MindSpaceTab::Proposals {
                if let Some(effect) = send_proposals_query(state, Instant::now()) {
                    effects.push(effect);
                }
            } else if next == MindSpaceTab::Issues
                && let Some(effect) = send_issues_query(state, Instant::now())
            {
                effects.push(effect);
            } else if next == MindSpaceTab::Resources {
                let now = Instant::now();
                if state.mindspace.filter.trim().is_empty() {
                    if let Some(effect) = send_assets_query(state, now) {
                        effects.push(effect);
                    }
                } else if let Some(effect) = send_asset_search_query(state, now) {
                    effects.push(effect);
                }
            }
            effects
        }
        KeyCode::Char('1') => {
            switch_tab(state, MindSpaceTab::Notes);
            Vec::new()
        }
        KeyCode::Char('2') => {
            switch_tab(state, MindSpaceTab::Proposals);
            Vec::new()
        }
        KeyCode::Char('3') => {
            switch_tab(state, MindSpaceTab::Issues);
            Vec::new()
        }
        KeyCode::Char('4') => {
            switch_tab(state, MindSpaceTab::Resources);
            let mut effects: Vec<Effect> =
                tail_queries(state, Instant::now()).into_iter().collect();
            if state.mindspace.filter.trim().is_empty() {
                if let Some(effect) = send_assets_query(state, Instant::now()) {
                    effects.push(effect);
                }
            } else if let Some(effect) = send_asset_search_query(state, Instant::now()) {
                effects.push(effect);
            }
            effects
        }
        KeyCode::Char('5') => {
            switch_tab(state, MindSpaceTab::Memory);
            let mut effects: Vec<Effect> =
                tail_queries(state, Instant::now()).into_iter().collect();
            if let Some(effect) = send_memory_dream_query(state) {
                effects.push(effect);
            }
            effects
        }
        KeyCode::Up | KeyCode::Char('k') => {
            move_selection(state, -1);
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_selection(state, 1);
            Vec::new()
        }
        KeyCode::Char('/')
            if matches!(
                state.mindspace.tab,
                MindSpaceTab::Notes | MindSpaceTab::Resources | MindSpaceTab::Memory
            ) =>
        {
            state.mindspace.filter_editing = true;
            Vec::new()
        }
        KeyCode::Enter => {
            if !primary_ready(state) {
                return Vec::new();
            }
            match state.mindspace.tab {
                MindSpaceTab::Notes | MindSpaceTab::Memory => {
                    if selected_node(state).is_some() {
                        state.mindspace.detail_kind = Some("note".to_owned());
                        state.mindspace.expanded = true;
                        state.mindspace.preview_scroll = 0;
                        return request_preview(state).into_iter().collect();
                    }
                }
                MindSpaceTab::Proposals => {
                    if selected_proposal(state).is_some() {
                        state.mindspace.detail_kind = Some("proposal".to_owned());
                        state.mindspace.proposal_detail = None;
                        state.mindspace.proposal_detail_query = None;
                        state.mindspace.proposal_scroll = 0;
                        return request_proposal_detail(state).into_iter().collect();
                    }
                }
                MindSpaceTab::Issues => {
                    if selected_issue(state).is_some() {
                        state.mindspace.detail_kind = Some("issue".to_owned());
                        state.mindspace.issue_detail = None;
                        state.mindspace.issue_detail_query = None;
                        state.mindspace.issue_scroll = 0;
                        return request_issue_detail(state).into_iter().collect();
                    }
                }
                MindSpaceTab::Resources => {
                    if selected_asset_id(state).is_some() {
                        state.mindspace.detail_kind = Some("asset".to_owned());
                        state.mindspace.asset_detail = None;
                        state.mindspace.asset_detail_query = None;
                        state.mindspace.asset_scroll = 0;
                        return request_asset_detail(state).into_iter().collect();
                    }
                }
            }
            Vec::new()
        }
        KeyCode::Char('r') => refresh(state, Instant::now()),
        KeyCode::PageUp => {
            scroll_current(state, -(DETAIL_PAGE as isize));
            Vec::new()
        }
        KeyCode::PageDown => {
            scroll_current(state, DETAIL_PAGE as isize);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn scroll_current(state: &mut AppState, delta: isize) {
    let target = match state.mindspace.tab {
        MindSpaceTab::Notes | MindSpaceTab::Memory => &mut state.mindspace.preview_scroll,
        MindSpaceTab::Proposals => &mut state.mindspace.proposal_scroll,
        MindSpaceTab::Issues => &mut state.mindspace.issue_scroll,
        MindSpaceTab::Resources => &mut state.mindspace.asset_scroll,
    };
    *target = if delta < 0 {
        target.saturating_sub(delta.unsigned_abs())
    } else {
        target.saturating_add(delta as usize)
    };
}

fn list_len(state: &AppState) -> usize {
    match state.mindspace.tab {
        MindSpaceTab::Notes | MindSpaceTab::Memory => filtered_nodes(state).len(),
        MindSpaceTab::Proposals => state.mindspace.proposals.len(),
        MindSpaceTab::Issues => state.mindspace.issues.len(),
        MindSpaceTab::Resources => {
            if state.mindspace.filter.trim().is_empty() {
                state.mindspace.assets.len()
            } else {
                state.mindspace.asset_search_results.len()
            }
        }
    }
}

fn selected_index_mut(state: &mut AppState) -> &mut usize {
    match state.mindspace.tab {
        MindSpaceTab::Notes | MindSpaceTab::Memory => &mut state.mindspace.selected_node,
        MindSpaceTab::Proposals => &mut state.mindspace.selected_proposal,
        MindSpaceTab::Issues => &mut state.mindspace.selected_issue,
        MindSpaceTab::Resources => &mut state.mindspace.selected_asset,
    }
}

fn move_selection(state: &mut AppState, delta: isize) {
    let len = list_len(state);
    if len == 0 {
        *selected_index_mut(state) = 0;
        return;
    }
    let current = *selected_index_mut(state) as isize;
    let next = (current + delta).clamp(0, len as isize - 1) as usize;
    let index = selected_index_mut(state);
    if *index != next {
        *index = next;
        match state.mindspace.tab {
            MindSpaceTab::Notes | MindSpaceTab::Memory => {
                state.mindspace.preview_scroll = 0;
            }
            MindSpaceTab::Proposals => {
                state.mindspace.proposal_scroll = 0;
            }
            MindSpaceTab::Issues => {
                state.mindspace.issue_scroll = 0;
            }
            MindSpaceTab::Resources => {
                state.mindspace.asset_scroll = 0;
            }
        }
    }
}

pub fn wheel(state: &mut AppState, notches: isize) {
    let scroll_target = match state.mindspace.detail_kind.as_deref() {
        Some("note") => Some(0),
        Some("proposal") => Some(1),
        Some("issue") => Some(2),
        Some("asset") => Some(3),
        _ => None,
    };
    if let Some(target) = scroll_target {
        let delta = notches * 3;
        match target {
            0 => {
                state.mindspace.preview_scroll = if delta < 0 {
                    state
                        .mindspace
                        .preview_scroll
                        .saturating_sub(delta.unsigned_abs())
                } else {
                    state
                        .mindspace
                        .preview_scroll
                        .saturating_add(delta as usize)
                };
            }
            1 => {
                state.mindspace.proposal_scroll = if delta < 0 {
                    state
                        .mindspace
                        .proposal_scroll
                        .saturating_sub(delta.unsigned_abs())
                } else {
                    state
                        .mindspace
                        .proposal_scroll
                        .saturating_add(delta as usize)
                };
            }
            2 => {
                state.mindspace.issue_scroll = if delta < 0 {
                    state
                        .mindspace
                        .issue_scroll
                        .saturating_sub(delta.unsigned_abs())
                } else {
                    state.mindspace.issue_scroll.saturating_add(delta as usize)
                };
            }
            _ => {
                state.mindspace.asset_scroll = if delta < 0 {
                    state
                        .mindspace
                        .asset_scroll
                        .saturating_sub(delta.unsigned_abs())
                } else {
                    state.mindspace.asset_scroll.saturating_add(delta as usize)
                };
            }
        }
    } else {
        move_selection(state, notches);
    }
}

pub fn select_row(state: &mut AppState, key: &str) {
    if state.mindspace.detail_kind.is_some() {
        return;
    }
    if let Ok(index) = key.parse::<usize>() {
        let len = list_len(state);
        if len > 0 {
            let next = index.min(len - 1);
            *selected_index_mut(state) = next;
        }
    }
}

pub fn back(state: &mut AppState) {
    if state.mindspace.setup.is_some() {
        setup::key(state, &KeyEvent::from(KeyCode::Esc));
        return;
    }
    if state.mindspace.filter_editing {
        state.mindspace.filter_editing = false;
        return;
    }
    if state.mindspace.detail_kind.is_some() {
        state.mindspace.detail_kind = None;
        state.mindspace.preview_scroll = 0;
        state.mindspace.proposal_scroll = 0;
        state.mindspace.issue_scroll = 0;
        state.mindspace.asset_scroll = 0;
        return;
    }
    crate::memory::close(state);
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn modal_rect(area: Rect, fullscreen: bool) -> Rect {
    if fullscreen {
        return area;
    }
    let margin = ((area.height as f32) * 0.06).round() as u16;
    let margin = margin.clamp(1, 3).min(area.height / 4);
    let height = area.height.saturating_sub(margin * 2).max(6);
    let max_width = area.width.saturating_sub(4).min(140);
    let preferred = ((area.width as f32) * 0.85) as u16;
    let width = preferred.min(max_width).max(60).min(area.width);
    Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    }
}

fn push_wrapped(lines: &mut Vec<Line<'static>>, text: &str, style: Style, width: usize) {
    for row in crate::render::wrap(&crate::render::sanitize_terminal_line(text), width.max(1)) {
        lines.push(Line::from(Span::styled(row, style)));
    }
}

fn header_lines(state: &AppState, width: usize, text: &MindSpaceText) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let mut lines = Vec::new();
    let Some(status) = state.mindspace.status.as_ref() else {
        let message = state
            .mindspace
            .status_error
            .clone()
            .unwrap_or_else(|| text.loading.to_owned());
        push_wrapped(
            &mut lines,
            &message,
            Style::default().fg(if state.mindspace.status_error.is_some() {
                theme.status.error
            } else {
                theme.text.muted
            }),
            width,
        );
        return lines;
    };
    if !status.initialized || status.backend != "mindspace" {
        let state = status.initialization_state;
        if matches!(
            state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializedDisabled
        ) {
            let name = status
                .active_space
                .as_ref()
                .map(|space| space.name.as_str())
                .or(status.selected_space_id.as_deref())
                .unwrap_or("-");
            push_wrapped(
                &mut lines,
                &format!("{} · {name}", text.found_disabled),
                Style::default().fg(theme.text.primary),
                width,
            );
        } else if matches!(
            state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializationIncomplete
        ) {
            push_wrapped(
                &mut lines,
                text.init_incomplete,
                Style::default().fg(theme.status.warning),
                width,
            );
        } else if matches!(
            state,
            leveler_client_protocol::UiMindSpaceInitializationState::InvalidOrInaccessible
        ) {
            push_wrapped(
                &mut lines,
                text.init_invalid,
                Style::default().fg(theme.status.error),
                width,
            );
        } else if let Some(error) = status
            .error
            .as_deref()
            .filter(|s| *s != "MindSpace is disabled")
        {
            push_wrapped(
                &mut lines,
                &format!("{} · {}", text.unavailable, error),
                Style::default().fg(theme.status.error),
                width,
            );
        } else {
            push_wrapped(
                &mut lines,
                text.unavailable_disabled,
                Style::default().fg(theme.text.primary),
                width,
            );
        }
        for (label, path) in [
            (text.setup_fields[1], &status.vault_path),
            (text.setup_fields[2], &status.state_path),
        ] {
            if let Some(path) = path {
                lines.push(Line::default());
                push_wrapped(
                    &mut lines,
                    label,
                    Style::default().fg(theme.text.muted),
                    width,
                );
                push_wrapped(
                    &mut lines,
                    path,
                    Style::default().fg(theme.text.primary),
                    width,
                );
            }
        }
        return lines;
    }
    let space_name = status
        .active_space
        .as_ref()
        .map(|space| format!("{} ({})", space.name, space.space_id))
        .or_else(|| status.selected_space_id.clone())
        .unwrap_or_else(|| "-".to_owned());
    let overview = format!(
        "{} {} · {} {} · {} {} · {} {}",
        text.label_space,
        space_name,
        text.label_backend,
        status.backend,
        text.label_layout,
        status.vault_layout,
        text.label_language,
        status.output_language
    );
    push_wrapped(
        &mut lines,
        &overview,
        Style::default().fg(theme.text.primary),
        width,
    );
    let counts = &status.counts;
    let counts_line = format!(
        "{} {} · {} {} · {} {} · {} {} · {} {} · {} {}",
        text.label_nodes,
        counts.nodes,
        text.label_pending,
        counts.proposals_pending,
        text.label_awaiting,
        counts.proposals_approved_awaiting_commit,
        text.label_deferred,
        counts.proposals_deferred,
        text.label_conflicted,
        counts.proposals_conflicted,
        text.label_open_issues,
        counts.issues_open + counts.issues_deferred + counts.issues_reassessing
    );
    let counts_line = format!("{} · {} {}", counts_line, text.tab_assets, counts.assets);
    push_wrapped(
        &mut lines,
        &counts_line,
        Style::default().fg(theme.text.muted),
        width,
    );
    let activity = &status.activity;
    let watcher_state = if activity.watcher_running {
        text.status_active
    } else {
        text.status_off
    };
    let capture_state = if activity.capture_active {
        text.status_active
    } else {
        text.status_idle
    };
    let dream_state = if activity.dream_active {
        text.status_active
    } else {
        text.status_idle
    };
    let mut activity_line = format!(
        "{}: {} · {} · {}: {} · {}: {}",
        text.status_watcher,
        watcher_state,
        activity.watcher_reconciles,
        text.status_capture,
        capture_state,
        text.status_dream,
        dream_state
    );
    if let Some(error) = activity
        .last_error
        .as_ref()
        .or(activity.watcher_last_error.as_ref())
    {
        activity_line.push_str(&format!(" · {}", error));
    }
    push_wrapped(
        &mut lines,
        &activity_line,
        Style::default().fg(theme.text.muted),
        width,
    );
    let tab_style = |active: bool| {
        Style::default()
            .fg(if active {
                theme.accent.primary
            } else {
                theme.text.muted
            })
            .add_modifier(if active {
                Modifier::BOLD
            } else {
                Modifier::empty()
            })
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("[1] {}", text.tab_notes),
            tab_style(state.mindspace.tab == MindSpaceTab::Notes),
        ),
        Span::raw("  "),
        Span::styled(
            format!(
                "[2] {} ({})",
                text.tab_proposals,
                status.counts.proposals_pending + status.counts.proposals_approved_awaiting_commit
            ),
            tab_style(state.mindspace.tab == MindSpaceTab::Proposals),
        ),
        Span::raw("  "),
        Span::styled(
            format!(
                "[3] {} ({})",
                text.tab_issues,
                status.counts.issues_open + counts.issues_deferred + counts.issues_reassessing
            ),
            tab_style(state.mindspace.tab == MindSpaceTab::Issues),
        ),
        Span::raw("  "),
        Span::styled(
            format!("[4] {} ({})", text.tab_assets, counts.assets),
            tab_style(state.mindspace.tab == MindSpaceTab::Resources),
        ),
        Span::raw("  "),
        Span::styled(
            format!("[5] {} ({})", text.tab_memory, memory_tab_count(state)),
            tab_style(state.mindspace.tab == MindSpaceTab::Memory),
        ),
    ]));
    lines
}

fn footer_hint(state: &AppState) -> String {
    let text = state.t().mindspace;
    if !primary_ready(state) {
        return if state.mindspace.status.is_some() {
            format!("{} · {}", text.setup_choices, text.setup_close)
        } else {
            text.setup_close.to_owned()
        };
    }
    if state.mindspace.filter_editing {
        return text.footer_filter.to_owned();
    }
    match state.mindspace.detail_kind.as_deref() {
        Some("note") => text.footer_preview.to_owned(),
        Some("proposal") => text.footer_proposal_detail.to_owned(),
        Some("issue") => text.footer_issue_detail.to_owned(),
        Some("asset") => text.footer_asset_detail.to_owned(),
        _ => {
            let hint = match state.mindspace.tab {
                MindSpaceTab::Notes => text.footer_notes,
                MindSpaceTab::Proposals => text.footer_proposals,
                MindSpaceTab::Issues => text.footer_issues,
                MindSpaceTab::Resources => text.footer_assets,
                MindSpaceTab::Memory => text.footer_memory,
            };
            format!("{} · {hint}", text.setup_choices)
        }
    }
}

fn push_item_line(
    lines: &mut Vec<Line<'static>>,
    text: String,
    selected: bool,
    theme: &crate::theme::Theme,
    width: usize,
) {
    let budget = width.saturating_sub(2).max(1);
    let clipped = crate::render::truncate_display(&text, budget);
    let style = if selected {
        Style::default()
            .fg(theme.text.primary)
            .bg(theme.surface.selection)
    } else {
        Style::default().fg(theme.text.primary)
    };
    lines.push(Line::from(Span::styled(
        format!("{} {}", if selected { "›" } else { " " }, clipped),
        style,
    )));
}

fn note_list_lines(state: &AppState, width: usize) -> (Vec<Line<'static>>, Vec<(Rect, String)>) {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let nodes = filtered_nodes(state);
    let mut lines = Vec::new();
    if state.mindspace.filter_editing {
        let label = text.filter_label.replacen("{}", &state.mindspace.filter, 1);
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&label, width),
            Style::default().fg(theme.accent.primary),
        )));
    } else if state.mindspace.filter.is_empty() {
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(text.filter_placeholder, width),
            Style::default().fg(theme.text.muted),
        )));
    } else {
        let label = text.filter_label.replacen("{}", &state.mindspace.filter, 1);
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&label, width),
            Style::default().fg(theme.text.primary),
        )));
    }
    if let Some(error) = &state.mindspace.nodes_error {
        push_wrapped(
            &mut lines,
            error,
            Style::default().fg(theme.status.error),
            width,
        );
        return (lines, Vec::new());
    }
    if !state.mindspace.nodes_loaded {
        push_wrapped(
            &mut lines,
            text.loading,
            Style::default().fg(theme.text.muted),
            width,
        );
        return (lines, Vec::new());
    }
    if nodes.is_empty() {
        push_wrapped(
            &mut lines,
            if state.mindspace.filter.is_empty() {
                text.empty_nodes
            } else {
                text.empty_filter
            },
            Style::default().fg(theme.text.muted),
            width,
        );
        return (lines, Vec::new());
    }
    let selected = state
        .mindspace
        .selected_node
        .min(nodes.len().saturating_sub(1));
    for (index, node) in nodes.iter().enumerate() {
        let meta = if node.node_type.is_empty() {
            node.status.clone()
        } else {
            format!("{} · {}", node.node_type, node.status)
        };
        push_item_line(
            &mut lines,
            format!("{}  {}", node.title, node.path),
            index == selected,
            &theme,
            width,
        );
        let _ = meta;
    }
    (lines, Vec::new())
}

fn memory_scope_text(state: &AppState, parts: &MemoryPathParts) -> String {
    let text = state.t().mindspace;
    match parts.scope {
        "project" => {
            text.memory_scope_project
                .replacen("{}", parts.project.as_deref().unwrap_or(""), 1)
        }
        "bot" => text
            .memory_scope_bot
            .replacen("{}", parts.bot.as_deref().unwrap_or(""), 1),
        "bot_project" => text
            .memory_scope_bot_project
            .replacen("{}", parts.bot.as_deref().unwrap_or(""), 1)
            .replacen("{}", parts.project.as_deref().unwrap_or(""), 1),
        _ => text.memory_scope_global.to_owned(),
    }
}

fn memory_tab_count(state: &AppState) -> usize {
    state
        .mindspace
        .nodes
        .iter()
        .filter(|node| memory_path_parts(&node.path).is_some())
        .count()
}

fn memory_dream_text(state: &AppState) -> &'static str {
    let text = state.t().mindspace;
    match &state.mindspace.memory_dream {
        Some(dream) if dream.paused => text.memory_dream_paused,
        Some(dream) if dream.running => {
            if dream.cancel_requested {
                text.memory_dream_cancel
            } else {
                text.memory_dream_running
            }
        }
        Some(_) => text.memory_dream_idle,
        None => "…",
    }
}

fn memory_prompt_label(state: &AppState, prompt: &MemoryPrompt) -> &'static str {
    let text = state.t().mindspace;
    match (prompt.kind, prompt.step) {
        (MemoryPromptKind::CorrectFact, 0) => text.memory_prompt_correct_old,
        (MemoryPromptKind::CorrectFact, _) => text.memory_prompt_correct_new,
        (MemoryPromptKind::ForgetFact, _) => text.memory_prompt_forget_fact,
        (MemoryPromptKind::Promote, 0) => text.memory_prompt_promote_title,
        (MemoryPromptKind::Promote, _) => text.memory_prompt_promote_content,
    }
}

/// Keep the selected memory entry visible in a list pane of `height` rows.
/// Each memory entry renders as two lines (title + meta) after the header
/// lines, so the selected entry's range is deterministic.
fn memory_list_scroll(state: &AppState, height: usize) -> usize {
    if state.mindspace.tab != MindSpaceTab::Memory || height == 0 {
        return 0;
    }
    let nodes = filtered_nodes(state);
    if nodes.is_empty() {
        return 0;
    }
    let selected = state
        .mindspace
        .selected_node
        .min(nodes.len().saturating_sub(1));
    let header = if state.mindspace.memory_prompt.is_some() || state.mindspace.filter_editing {
        1
    } else {
        2
    };
    let item_top = header + selected * 2;
    let item_bottom = item_top + 1;
    if item_bottom < height {
        0
    } else {
        (item_bottom + 1).saturating_sub(height)
    }
}

fn memory_list_lines(state: &AppState, width: usize) -> (Vec<Line<'static>>, Vec<(Rect, String)>) {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let nodes = filtered_nodes(state);
    let mut lines = Vec::new();
    if let Some(prompt) = &state.mindspace.memory_prompt {
        let label = format!("{}{}", memory_prompt_label(state, prompt), prompt.input);
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&label, width),
            Style::default().fg(theme.accent.primary),
        )));
    } else if state.mindspace.filter_editing {
        let label = text.filter_label.replacen("{}", &state.mindspace.filter, 1);
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&label, width),
            Style::default().fg(theme.accent.primary),
        )));
    } else if state.mindspace.filter.is_empty() {
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(text.filter_placeholder, width),
            Style::default().fg(theme.text.muted),
        )));
    } else {
        let label = text.filter_label.replacen("{}", &state.mindspace.filter, 1);
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&label, width),
            Style::default().fg(theme.text.primary),
        )));
    }
    let scope = state.mindspace.memory_scope.as_deref().unwrap_or("all");
    let status = state
        .mindspace
        .memory_status_filter
        .as_deref()
        .unwrap_or("all");
    let category = state.mindspace.memory_category.as_deref().unwrap_or("all");
    let meta = format!(
        "scope={scope} · status={status} · category={category} · {}: {}",
        text.memory_dream,
        memory_dream_text(state)
    );
    if state.mindspace.memory_prompt.is_none() && !state.mindspace.filter_editing {
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&meta, width),
            Style::default().fg(theme.text.muted),
        )));
    }
    if let Some(error) = &state.mindspace.nodes_error {
        push_wrapped(
            &mut lines,
            error,
            Style::default().fg(theme.status.error),
            width,
        );
        return (lines, Vec::new());
    }
    if !state.mindspace.nodes_loaded {
        push_wrapped(
            &mut lines,
            text.loading,
            Style::default().fg(theme.text.muted),
            width,
        );
        return (lines, Vec::new());
    }
    if nodes.is_empty() {
        push_wrapped(
            &mut lines,
            text.memory_empty,
            Style::default().fg(theme.text.muted),
            width,
        );
        return (lines, Vec::new());
    }
    let selected = state
        .mindspace
        .selected_node
        .min(nodes.len().saturating_sub(1));
    for (index, node) in nodes.iter().enumerate() {
        let parts = memory_path_parts(&node.path);
        let scope_label = parts
            .as_ref()
            .map(|parts| memory_scope_text(state, parts))
            .unwrap_or_else(|| state.t().mindspace.memory_scope_global.to_owned());
        let category = parts
            .as_ref()
            .map(|parts| parts.category)
            .unwrap_or("General");
        let status = if node.status.is_empty() {
            ""
        } else {
            node.status.as_str()
        };
        push_item_line(
            &mut lines,
            node.title.clone(),
            index == selected,
            &theme,
            width,
        );
        let meta = format!("{scope_label} · {category} · {status} · {}", node.trust);
        lines.push(Line::from(Span::styled(
            crate::render::truncate_display(&format!("  {meta}"), width),
            Style::default().fg(theme.text.muted),
        )));
    }
    if state.mindspace.nodes_truncated {
        push_wrapped(
            &mut lines,
            &format!(
                "… {}/{}",
                state.mindspace.nodes.len(),
                state.mindspace.nodes_total
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
    }
    (lines, Vec::new())
}

fn note_preview_lines(state: &AppState, width: usize) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let mut lines = Vec::new();
    let Some(node) = selected_node(state) else {
        push_wrapped(
            &mut lines,
            text.no_selection,
            Style::default().fg(theme.text.muted),
            width,
        );
        return lines;
    };
    lines.push(Line::from(Span::styled(
        crate::render::truncate_display(&format!("{} · {}", node.title, node.path), width),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        Style::default().fg(theme.border.subtle),
    )));
    if let Some(error) = &state.mindspace.preview_error {
        push_wrapped(
            &mut lines,
            error,
            Style::default().fg(theme.status.error),
            width,
        );
        return lines;
    }
    if state.mindspace.preview_loading {
        push_wrapped(
            &mut lines,
            text.preview_loading,
            Style::default().fg(theme.text.muted),
            width,
        );
        return lines;
    }
    let Some(preview) = state
        .mindspace
        .preview
        .as_ref()
        .filter(|preview| preview.node.node_id == node.node_id)
    else {
        push_wrapped(
            &mut lines,
            text.preview_loading,
            Style::default().fg(theme.text.muted),
            width,
        );
        return lines;
    };
    let meta = format!(
        "{} · {} · rev {} · evidence {}",
        preview.node.trust,
        preview.node.status,
        preview.node.current_revision_id,
        preview.sources.len()
    );
    push_wrapped(
        &mut lines,
        &meta,
        Style::default().fg(theme.text.muted),
        width,
    );
    if preview.content_truncated {
        push_wrapped(
            &mut lines,
            &format!("{} bytes (truncated)", preview.content_bytes),
            Style::default().fg(theme.status.warning),
            width,
        );
    }
    let doc_lines = crate::markdown::MdDoc::parse(&preview.content).to_lines(width, &theme);
    lines.extend(doc_lines);
    lines
}

fn asset_location_label(
    page: Option<u32>,
    paragraph: Option<u32>,
    locator: Option<&serde_json::Value>,
) -> String {
    if let Some(page) = page {
        return format!("page {page}");
    }
    if let Some(paragraph) = paragraph {
        return format!("paragraph {paragraph}");
    }
    if let Some(locator) = locator {
        match locator.get("kind").and_then(serde_json::Value::as_str) {
            Some("docx_table_row") => {
                return format!(
                    "table {} row {}",
                    locator
                        .get("table")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    locator
                        .get("row")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                );
            }
            Some("text_lines") => {
                return format!(
                    "lines {}-{}",
                    locator
                        .get("line_start")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1),
                    locator
                        .get("line_end")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1)
                );
            }
            _ => {}
        }
    }
    "-".to_owned()
}

fn asset_summary_lines(state: &AppState, width: usize) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let mut lines = Vec::new();
    let Some(asset_id) = selected_asset_id(state) else {
        push_wrapped(
            &mut lines,
            "No asset selected. Import with `leveler mindspace assets import <path>`.",
            Style::default().fg(theme.text.muted),
            width,
        );
        return lines;
    };
    if let Some(asset) = state
        .mindspace
        .assets
        .iter()
        .find(|asset| asset.asset_id == asset_id)
    {
        push_wrapped(
            &mut lines,
            &format!("{} · {}", asset.original_filename, asset.asset_id),
            Style::default().fg(theme.text.primary),
            width,
        );
        push_wrapped(
            &mut lines,
            &format!(
                "{} · {} · {} bytes · hash {}",
                asset.asset_kind, asset.mime_type, asset.size_bytes, asset.content_hash
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
        push_wrapped(
            &mut lines,
            &format!(
                "parse {} · index {} · storage {} · chunks {} · related {}",
                asset.parse_status,
                asset.index_state,
                asset.availability,
                asset.chunk_count,
                asset.related_node_count
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
        if let Some(error) = &asset.parse_error {
            push_wrapped(
                &mut lines,
                &format!("parse error: {error}"),
                Style::default().fg(theme.status.error),
                width,
            );
        }
    }
    if let Some(detail) = &state.mindspace.asset_detail {
        for chunk in detail.chunks.iter().take(3) {
            push_wrapped(
                &mut lines,
                &format!(
                    "{} {} · source {}",
                    asset_location_label(
                        chunk.page_number,
                        chunk.paragraph_index,
                        chunk.locator.as_ref()
                    ),
                    chunk.chunk_id,
                    chunk.source_id
                ),
                Style::default().fg(theme.text.muted),
                width,
            );
            push_wrapped(
                &mut lines,
                &chunk.text.chars().take(400).collect::<String>(),
                Style::default().fg(theme.text.primary),
                width,
            );
        }
        if !detail.related_nodes.is_empty() {
            push_wrapped(
                &mut lines,
                &format!(
                    "related nodes: {}",
                    detail
                        .related_nodes
                        .iter()
                        .map(|node| node.title.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Style::default().fg(theme.text.muted),
                width,
            );
        }
    }
    lines
}

fn asset_detail_lines(
    state: &AppState,
    detail: &UiMindSpaceAssetDetail,
    width: usize,
) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let asset = &detail.asset;
    let mut lines = Vec::new();
    push_wrapped(
        &mut lines,
        &format!("{} ({})", asset.original_filename, asset.asset_id),
        Style::default().fg(theme.text.primary),
        width,
    );
    push_wrapped(
        &mut lines,
        &format!(
            "kind {} · mime {} · size {} bytes · storage {}",
            asset.asset_kind, asset.mime_type, asset.size_bytes, asset.storage_kind
        ),
        Style::default().fg(theme.text.muted),
        width,
    );
    push_wrapped(
        &mut lines,
        &format!(
            "hash {} · parse {} · index {} · availability {} ({})",
            asset.content_hash,
            asset.parse_status,
            asset.index_state,
            asset.availability,
            asset.available
        ),
        Style::default().fg(theme.text.muted),
        width,
    );
    push_wrapped(
        &mut lines,
        &format!(
            "preview mode {} · chunks {} total / {} shown · original truncated {}",
            detail.preview_mode,
            detail.chunks_total,
            detail.chunks.len(),
            detail.original_truncated
        ),
        Style::default().fg(theme.text.muted),
        width,
    );
    if let Some(error) = &asset.parse_error {
        push_wrapped(
            &mut lines,
            &format!("parse error: {error}"),
            Style::default().fg(theme.status.error),
            width,
        );
    }
    let vision_line = if detail.vision_models.is_empty() {
        detail
            .vision_unavailable_reason
            .clone()
            .unwrap_or_else(|| "no configured vision-capable model".to_owned())
    } else {
        format!(
            "vision models: {} (default: {})",
            detail
                .vision_models
                .iter()
                .map(|model| format!(
                    "{}{}",
                    model.model_ref,
                    if model.is_default { " [default]" } else { "" }
                ))
                .collect::<Vec<_>>()
                .join(", "),
            detail.default_vision_model.as_deref().unwrap_or("-")
        )
    };
    push_wrapped(
        &mut lines,
        &vision_line,
        Style::default().fg(theme.text.muted),
        width,
    );
    if let Some(reason) = &detail.vision_unavailable_reason
        && !detail.vision_models.is_empty()
    {
        push_wrapped(
            &mut lines,
            reason,
            Style::default().fg(theme.status.warning),
            width,
        );
    }
    if !detail.visual_analyses.is_empty() {
        push_wrapped(
            &mut lines,
            &format!(
                "视觉解析（模型派生，未经人工逐字核验）· {} 条",
                detail.visual_analyses.len()
            ),
            Style::default().fg(theme.accent.primary),
            width,
        );
    }
    for analysis in detail.visual_analyses.iter().rev().take(12) {
        let location = analysis
            .page_number
            .map(|page| format!("page {page}"))
            .unwrap_or_else(|| analysis.page_identity.clone());
        let usage = format!(
            "requests {} · tokens {} (in {} / out {}) · cached {} · latency {}ms{}",
            analysis.usage.requests,
            analysis.usage.total_tokens,
            analysis.usage.input_tokens,
            analysis.usage.output_tokens,
            analysis.usage.cached_input_tokens,
            analysis.usage.latency_ms,
            analysis
                .usage
                .estimated_cost_usd_micros
                .map(|micros| format!(" · est cost {} micro-USD", micros))
                .unwrap_or_else(|| " · cost unknown".to_owned())
        );
        push_wrapped(
            &mut lines,
            &format!(
                "── {} · {} · {} · {} · {}{} · {}",
                analysis.kind,
                location,
                analysis.status,
                analysis.provider,
                analysis.model,
                if analysis.model_derived {
                    " · model_derived"
                } else {
                    ""
                },
                analysis.validation_status
            ),
            Style::default().fg(if analysis.status == "completed" {
                theme.status.success
            } else if matches!(analysis.status.as_str(), "failed" | "unknown_remote_result") {
                theme.status.error
            } else {
                theme.status.warning
            }),
            width,
        );
        if let Some(page) = analysis.page_number {
            push_wrapped(
                &mut lines,
                &format!(
                    "source page: {page} · run {} · attempt {}",
                    analysis.run_index, analysis.attempt
                ),
                Style::default().fg(theme.text.muted),
                width,
            );
        }
        push_wrapped(
            &mut lines,
            &format!(
                "{usage} · schema {} · prompt {}",
                analysis.result_schema_version, analysis.prompt_version
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
        if let Some(code) = &analysis.error_code {
            push_wrapped(
                &mut lines,
                &format!(
                    "error {code}: {}",
                    analysis.error_message.as_deref().unwrap_or("-")
                ),
                Style::default().fg(theme.status.error),
                width,
            );
        }
        if let Some(result) = &analysis.result {
            if !result.visible_text.is_empty() {
                push_wrapped(
                    &mut lines,
                    &format!(
                        "visible_text: {}",
                        result.visible_text.chars().take(600).collect::<String>()
                    ),
                    Style::default().fg(theme.text.primary),
                    width,
                );
            } else if analysis.kind == "ocr" && !result.has_readable_text {
                push_wrapped(
                    &mut lines,
                    "visible_text: (模型未识别到可读文字)",
                    Style::default().fg(theme.text.muted),
                    width,
                );
            }
            if !result.visual_description.is_empty() {
                push_wrapped(
                    &mut lines,
                    &format!(
                        "visual_description: {}",
                        result
                            .visual_description
                            .chars()
                            .take(600)
                            .collect::<String>()
                    ),
                    Style::default().fg(theme.text.primary),
                    width,
                );
            }
            if !result.elements.is_empty() {
                let elements = result
                    .elements
                    .iter()
                    .take(8)
                    .map(|element| {
                        if element.detail.is_empty() {
                            format!("{}:{}", element.kind, element.label)
                        } else {
                            format!("{}:{} ({})", element.kind, element.label, element.detail)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                push_wrapped(
                    &mut lines,
                    &format!("elements: {elements}"),
                    Style::default().fg(theme.text.muted),
                    width,
                );
            }
            if !result.interpretations.is_empty() {
                push_wrapped(
                    &mut lines,
                    &format!(
                        "interpretations (unconfirmed): {}",
                        result.interpretations.join(" | ")
                    ),
                    Style::default().fg(theme.status.warning),
                    width,
                );
            }
            if !result.unknowns.is_empty() {
                push_wrapped(
                    &mut lines,
                    &format!("unknowns: {}", result.unknowns.join(" | ")),
                    Style::default().fg(theme.status.warning),
                    width,
                );
            }
            if !result.unreadable_regions.is_empty() {
                push_wrapped(
                    &mut lines,
                    &format!("unreadable: {}", result.unreadable_regions.join(" | ")),
                    Style::default().fg(theme.status.warning),
                    width,
                );
            }
            if let Some(answer) = &result.answer {
                push_wrapped(
                    &mut lines,
                    &format!(
                        "answer (model): {}",
                        answer.chars().take(600).collect::<String>()
                    ),
                    Style::default().fg(theme.text.primary),
                    width,
                );
            }
        }
        if !analysis.source_ids.is_empty() || !analysis.chunk_ids.is_empty() {
            push_wrapped(
                &mut lines,
                &format!(
                    "sources: {} · chunks: {}",
                    analysis.source_ids.join(", "),
                    analysis.chunk_ids.join(", ")
                ),
                Style::default().fg(theme.text.muted),
                width,
            );
        }
    }
    for chunk in &detail.chunks {
        push_wrapped(
            &mut lines,
            &format!(
                "── {} · origin {} · chunk {} · source {}",
                asset_location_label(
                    chunk.page_number,
                    chunk.paragraph_index,
                    chunk.locator.as_ref()
                ),
                chunk.origin,
                chunk.chunk_id,
                chunk.source_id
            ),
            Style::default().fg(theme.accent.primary),
            width,
        );
        push_wrapped(
            &mut lines,
            &chunk.text,
            Style::default().fg(theme.text.primary),
            width,
        );
    }
    if detail.chunks_truncated {
        push_wrapped(
            &mut lines,
            &format!(
                "… {} of {} chunks shown",
                detail.chunks.len(),
                detail.chunks_total
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
    }
    if !detail.sources.is_empty() {
        push_wrapped(
            &mut lines,
            &format!(
                "sources: {}",
                detail
                    .sources
                    .iter()
                    .take(16)
                    .map(|source| format!(
                        "{} ({}{}, {})",
                        source.source_id,
                        source.kind,
                        source
                            .locator
                            .as_ref()
                            .map(|locator| format!(
                                " {}",
                                asset_location_label(
                                    locator
                                        .get("page")
                                        .and_then(|v| v.as_u64())
                                        .map(|v| v as u32),
                                    locator
                                        .get("paragraph")
                                        .and_then(|v| v.as_u64())
                                        .map(|v| v as u32),
                                    Some(locator)
                                )
                            ))
                            .unwrap_or_default(),
                        source.evidence_level
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
    }
    if !detail.related_nodes.is_empty() {
        push_wrapped(
            &mut lines,
            &format!(
                "related knowledge: {}",
                detail
                    .related_nodes
                    .iter()
                    .map(|node| format!("{} [{}]", node.title, node.path))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Style::default().fg(theme.text.muted),
            width,
        );
    }
    lines
}

fn proposal_summary_lines(state: &AppState, width: usize) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let mut lines = Vec::new();
    let Some(proposal) = selected_proposal(state) else {
        push_wrapped(
            &mut lines,
            text.no_selection,
            Style::default().fg(theme.text.muted),
            width,
        );
        return lines;
    };
    push_wrapped(
        &mut lines,
        &format!(
            "[{}] {} · {}",
            proposal.state, proposal.kind, proposal.proposal_id
        ),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
        width,
    );
    for (label, value) in [
        (text.label_state, proposal.state.clone()),
        (text.label_risk, proposal.risk.clone()),
        (text.label_kind, proposal.kind.clone()),
        (text.label_target, proposal.target_paths.join(", ")),
        (text.label_hash, proposal.content_hash.clone()),
        (
            text.label_evidence,
            format!("{} observation(s)", proposal.evidence_observation_ids.len()),
        ),
        (text.label_sources, proposal.source_ids.join(", ")),
    ] {
        push_wrapped(
            &mut lines,
            &format!("{label}: {value}"),
            Style::default().fg(theme.text.primary),
            width,
        );
    }
    if let Some(error) = &proposal.last_error {
        push_wrapped(
            &mut lines,
            &format!("{}: {error}", text.label_conflict),
            Style::default().fg(theme.status.error),
            width,
        );
    }
    push_wrapped(
        &mut lines,
        state.t().mindspace.footer_proposals,
        Style::default().fg(theme.text.muted),
        width,
    );
    lines
}

fn issue_summary_lines(state: &AppState, width: usize) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let mut lines = Vec::new();
    let Some(issue) = selected_issue(state) else {
        push_wrapped(
            &mut lines,
            text.no_selection,
            Style::default().fg(theme.text.muted),
            width,
        );
        return lines;
    };
    push_wrapped(
        &mut lines,
        &format!("{} · {}", issue_status_label(issue), issue.issue_id),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
        width,
    );
    for (label, value) in [
        (text.label_kind, issue.kind.clone()),
        (text.label_state, issue.status.clone()),
        (text.label_revision, issue.revision.to_string()),
        (
            text.label_reason,
            issue.reason.clone().unwrap_or_else(|| "-".to_owned()),
        ),
        (
            text.label_node,
            issue
                .node_path
                .clone()
                .or_else(|| issue.node_id.clone())
                .unwrap_or_else(|| "-".to_owned()),
        ),
        (text.label_evidence, issue.observation_count.to_string()),
        (text.label_sources, issue.source_count.to_string()),
    ] {
        push_wrapped(
            &mut lines,
            &format!("{label}: {value}"),
            Style::default().fg(theme.text.primary),
            width,
        );
    }
    lines
}

fn issue_status_label(issue: &UiMindSpaceIssueSummary) -> String {
    format!("[{}]", issue.status)
}

fn proposal_detail_lines(
    state: &AppState,
    detail: &UiMindSpaceProposalDetail,
    width: usize,
) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let mut lines = Vec::new();
    let proposal = &detail.proposal;
    push_wrapped(
        &mut lines,
        &format!("{} · {}", proposal.proposal_id, proposal.kind),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
        width,
    );
    for (label, value) in [
        (text.label_state, proposal.state.clone()),
        (text.label_risk, proposal.risk.clone()),
        (text.label_target, proposal.target_paths.join(", ")),
        (text.label_hash, proposal.content_hash.clone()),
        (
            text.label_origin,
            format!(
                "{}{}",
                proposal.actor,
                proposal
                    .model
                    .as_ref()
                    .map(|model| format!(" · {model}"))
                    .unwrap_or_default()
            ),
        ),
    ] {
        push_wrapped(
            &mut lines,
            &format!("{label}: {value}"),
            Style::default().fg(theme.text.primary),
            width,
        );
    }
    if let Some(reason) = detail
        .target
        .as_ref()
        .and_then(|target| target.conflict_reason.clone())
        .or_else(|| proposal.last_error.clone())
    {
        push_wrapped(
            &mut lines,
            &format!("{}: {reason}", text.label_conflict),
            Style::default().fg(theme.status.error),
            width,
        );
    }
    if !detail.evidence.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_evidence),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for observation in &detail.evidence {
            let trust = observation
                .source_id
                .as_deref()
                .and_then(|source_id| {
                    detail
                        .sources
                        .iter()
                        .find(|source| source.source_id == source_id)
                })
                .map(|source| source.evidence_level.as_str())
                .unwrap_or("unknown");
            push_wrapped(
                &mut lines,
                &format!(
                    "- [{} / {}] {}",
                    observation.kind, trust, observation.statement
                ),
                Style::default().fg(theme.text.primary),
                width,
            );
            if let Some(body) = observation.body.as_deref() {
                push_wrapped(
                    &mut lines,
                    body,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            }
        }
    }
    if !detail.sources.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_sources),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for source in &detail.sources {
            push_wrapped(
                &mut lines,
                &format!(
                    "- {} · {} · {} · {}",
                    source.source_id, source.kind, source.evidence_level, source.status
                ),
                Style::default().fg(theme.text.primary),
                width,
            );
        }
    }
    if let Some(target) = &detail.target {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_diff),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for line in &target.diff {
            let prefix = match line.kind.as_str() {
                "add" => "+",
                "remove" => "-",
                "truncated" => "…",
                _ => " ",
            };
            let style = match line.kind.as_str() {
                "add" => Style::default().fg(theme.status.success),
                "remove" => Style::default().fg(theme.status.error),
                "truncated" => Style::default().fg(theme.status.warning),
                _ => Style::default().fg(theme.text.muted),
            };
            push_wrapped(&mut lines, &format!("{prefix} {}", line.text), style, width);
        }
        if target.diff.is_empty() {
            push_wrapped(
                &mut lines,
                text.no_selection,
                Style::default().fg(theme.text.muted),
                width,
            );
        }
    }
    if !detail.events.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_events),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for event in detail.events.iter().take(30) {
            push_wrapped(
                &mut lines,
                &format!(
                    "{} {} {}",
                    event.at,
                    event.action,
                    event.actor.as_deref().unwrap_or("-")
                ),
                Style::default().fg(theme.text.muted),
                width,
            );
        }
    }
    lines
}

fn issue_detail_lines(
    state: &AppState,
    detail: &UiMindSpaceIssue,
    width: usize,
) -> Vec<Line<'static>> {
    let theme = state.theme.clone();
    let text = state.t().mindspace;
    let mut lines = Vec::new();
    let issue = &detail.issue;
    push_wrapped(
        &mut lines,
        &format!("{} · {}", issue.issue_id, issue.kind),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
        width,
    );
    for (label, value) in [
        (text.label_state, issue.status.clone()),
        (text.label_revision, issue.revision.to_string()),
        (
            text.label_reason,
            issue.reason.clone().unwrap_or_else(|| "-".to_owned()),
        ),
        (
            text.label_node,
            issue
                .node_path
                .clone()
                .or_else(|| issue.node_id.clone())
                .unwrap_or_else(|| "-".to_owned()),
        ),
    ] {
        push_wrapped(
            &mut lines,
            &format!("{label}: {value}"),
            Style::default().fg(theme.text.primary),
            width,
        );
    }
    if let Some(node) = &detail.node {
        push_wrapped(
            &mut lines,
            &format!("{} · {} · {}", node.title, node.path, node.status),
            Style::default().fg(theme.text.muted),
            width,
        );
    }
    if !detail.observations.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_evidence),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for observation in &detail.observations {
            let trust = observation
                .source_id
                .as_deref()
                .and_then(|source_id| {
                    detail
                        .sources
                        .iter()
                        .find(|source| source.source_id == source_id)
                })
                .map(|source| source.evidence_level.as_str())
                .unwrap_or("unknown");
            push_wrapped(
                &mut lines,
                &format!(
                    "- [{} / {} / {}] {}",
                    observation.kind, observation.status, trust, observation.statement
                ),
                Style::default().fg(theme.text.primary),
                width,
            );
            if let Some(body) = observation.body.as_deref() {
                push_wrapped(
                    &mut lines,
                    body,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            }
        }
    }
    if !detail.sources.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_sources),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for source in &detail.sources {
            push_wrapped(
                &mut lines,
                &format!(
                    "- {} · {} · {} · {} · {}",
                    source.source_id,
                    source.kind,
                    source.evidence_level,
                    source.status,
                    source.verification_note.as_deref().unwrap_or("-")
                ),
                Style::default().fg(theme.text.primary),
                width,
            );
        }
    }
    if !detail.reassessment_proposal_ids.is_empty() {
        push_wrapped(
            &mut lines,
            &format!("proposals: {}", detail.reassessment_proposal_ids.join(", ")),
            Style::default().fg(theme.status.warning),
            width,
        );
    }
    if !detail.events.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("{}:", text.label_events),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for event in detail.events.iter().rev().take(30) {
            let detail_text = event
                .detail
                .as_ref()
                .map(|detail| format!(" {}", detail))
                .unwrap_or_default();
            push_wrapped(
                &mut lines,
                &format!(
                    "{} {} {}{}",
                    event.at,
                    event.action,
                    event.actor.as_deref().unwrap_or("-"),
                    detail_text
                ),
                Style::default().fg(theme.text.muted),
                width,
            );
        }
    }
    lines
}

fn render_scrolled(
    frame: &mut Frame,
    area: Rect,
    lines: Vec<Line<'static>>,
    scroll: usize,
    _state: &mut AppState,
) -> usize {
    let available = area.height as usize;
    let max_scroll = lines.len().saturating_sub(available);
    let scroll = scroll.min(max_scroll);
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(available).collect();
    frame.render_widget(Paragraph::new(visible), area);
    scroll
}

pub fn render_overlay(frame: &mut Frame, area: Rect, state: &mut AppState) {
    state.screen_rows.clear();
    if area.width < 20 || area.height < 10 {
        return;
    }
    let rect = modal_rect(area, state.memory.fullscreen);
    let theme = state.theme.clone();
    let title = {
        let t = state.t().mindspace;
        format!(" {} · {} ", t.title, t.mode_subtitle)
    };
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border.normal))
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::BOLD),
        ));
    frame.render_widget(&block, rect);
    let inner = block.inner(rect);
    if inner.width < 4 || inner.height < 4 {
        return;
    }
    if let Some(setup) = &state.mindspace.setup {
        setup::render(frame, inner, state, setup);
        return;
    }
    let width = inner.width as usize;
    let header = header_lines(state, width, &state.t().mindspace);
    let header_rows = (header.len() as u16).min(inner.height.saturating_sub(3));
    let footer_text = footer_hint(state);
    let footer_rows = crate::render::wrap(&footer_text, width).len().clamp(1, 3) as u16;
    let status_rows = if state.mindspace.error.is_some() || state.mindspace.notice.is_some() {
        1
    } else {
        0
    };
    let chunks = Layout::vertical([
        Constraint::Length(header_rows),
        Constraint::Min(1),
        Constraint::Length(status_rows),
        Constraint::Length(footer_rows),
    ])
    .split(inner);
    if header_rows > 0 {
        frame.render_widget(Paragraph::new(header), chunks[0]);
    }
    let body = chunks[1];
    let status_area = chunks[2];
    let footer_area = chunks[3];
    if let Some(error) = state.mindspace.error.clone() {
        frame.render_widget(
            Paragraph::new(crate::render::truncate_display(
                &format!(
                    "{}: {}",
                    state
                        .t()
                        .mindspace
                        .action_failed
                        .split("{}")
                        .next()
                        .unwrap_or(""),
                    error
                ),
                width,
            ))
            .style(Style::default().fg(theme.status.error)),
            status_area,
        );
    } else if let Some(notice) = state.mindspace.notice.clone() {
        frame.render_widget(
            Paragraph::new(crate::render::truncate_display(&notice, width))
                .style(Style::default().fg(theme.status.success)),
            status_area,
        );
    }
    let footer_lines: Vec<Line<'static>> = crate::render::wrap(&footer_text, width)
        .into_iter()
        .map(|row| Line::from(Span::styled(row, Style::default().fg(theme.text.muted))))
        .collect();
    frame.render_widget(
        Paragraph::new(footer_lines)
            .wrap(Wrap { trim: true })
            .alignment(Alignment::Center),
        footer_area,
    );
    if !primary_ready(state) {
        if state.mindspace.status.is_none() && state.mindspace.status_error.is_none() {
            frame.render_widget(
                Paragraph::new(state.t().mindspace.loading)
                    .style(Style::default().fg(theme.text.muted)),
                body,
            );
        }
        return;
    }
    // Detail views occupy the whole body.
    match state.mindspace.detail_kind.as_deref() {
        Some("note") => {
            let lines = note_preview_lines(state, width);
            let scroll = render_scrolled(frame, body, lines, state.mindspace.preview_scroll, state);
            state.mindspace.preview_scroll = scroll;
            return;
        }
        Some("proposal") => {
            let lines = match state.mindspace.proposal_detail.clone() {
                Some(detail) => proposal_detail_lines(state, &detail, width),
                None => {
                    let mut lines = Vec::new();
                    if let Some(error) = state.mindspace.proposal_detail_error.clone() {
                        push_wrapped(
                            &mut lines,
                            &error,
                            Style::default().fg(theme.status.error),
                            width,
                        );
                    } else {
                        push_wrapped(
                            &mut lines,
                            state.t().mindspace.detail_loading,
                            Style::default().fg(theme.text.muted),
                            width,
                        );
                    }
                    lines
                }
            };
            let scroll =
                render_scrolled(frame, body, lines, state.mindspace.proposal_scroll, state);
            state.mindspace.proposal_scroll = scroll;
            return;
        }
        Some("issue") => {
            let lines = match state.mindspace.issue_detail.clone() {
                Some(detail) => issue_detail_lines(state, &detail, width),
                None => {
                    let mut lines = Vec::new();
                    if let Some(error) = state.mindspace.issue_detail_error.clone() {
                        push_wrapped(
                            &mut lines,
                            &error,
                            Style::default().fg(theme.status.error),
                            width,
                        );
                    } else {
                        push_wrapped(
                            &mut lines,
                            state.t().mindspace.detail_loading,
                            Style::default().fg(theme.text.muted),
                            width,
                        );
                    }
                    lines
                }
            };
            let scroll = render_scrolled(frame, body, lines, state.mindspace.issue_scroll, state);
            state.mindspace.issue_scroll = scroll;
            return;
        }
        Some("asset") => {
            let lines = match state.mindspace.asset_detail.clone() {
                Some(detail) => asset_detail_lines(state, &detail, width),
                None => {
                    let mut lines = Vec::new();
                    if let Some(error) = state.mindspace.asset_detail_error.clone() {
                        push_wrapped(
                            &mut lines,
                            &error,
                            Style::default().fg(theme.status.error),
                            width,
                        );
                    } else {
                        push_wrapped(
                            &mut lines,
                            state.t().mindspace.detail_loading,
                            Style::default().fg(theme.text.muted),
                            width,
                        );
                    }
                    lines
                }
            };
            let scroll = render_scrolled(frame, body, lines, state.mindspace.asset_scroll, state);
            state.mindspace.asset_scroll = scroll;
            return;
        }
        _ => {}
    }
    // List views.
    let list = match state.mindspace.tab {
        MindSpaceTab::Notes => note_list_lines(state, width),
        MindSpaceTab::Memory => memory_list_lines(state, width),
        MindSpaceTab::Proposals => {
            let mut lines = Vec::new();
            if let Some(error) = &state.mindspace.proposals_error {
                push_wrapped(
                    &mut lines,
                    error,
                    Style::default().fg(theme.status.error),
                    width,
                );
            } else if !state.mindspace.proposals_loaded {
                push_wrapped(
                    &mut lines,
                    state.t().mindspace.loading,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            } else if state.mindspace.proposals.is_empty() {
                push_wrapped(
                    &mut lines,
                    state.t().mindspace.empty_proposals,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            } else {
                for (index, proposal) in state.mindspace.proposals.iter().enumerate() {
                    push_item_line(
                        &mut lines,
                        format!(
                            "[{}] {} · {} · {}",
                            proposal.state,
                            proposal.risk,
                            proposal.kind,
                            proposal.target_paths.join(", ")
                        ),
                        index == state.mindspace.selected_proposal,
                        &theme,
                        width,
                    );
                }
            }
            (lines, Vec::new())
        }
        MindSpaceTab::Issues => {
            let mut lines = Vec::new();
            if let Some(error) = &state.mindspace.issues_error {
                push_wrapped(
                    &mut lines,
                    error,
                    Style::default().fg(theme.status.error),
                    width,
                );
            } else if !state.mindspace.issues_loaded {
                push_wrapped(
                    &mut lines,
                    state.t().mindspace.loading,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            } else if state.mindspace.issues.is_empty() {
                push_wrapped(
                    &mut lines,
                    state.t().mindspace.empty_issues,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            } else {
                for (index, issue) in state.mindspace.issues.iter().enumerate() {
                    push_item_line(
                        &mut lines,
                        format!(
                            "[{}] {} · {} · {}",
                            issue.status,
                            issue.kind,
                            issue
                                .node_path
                                .as_deref()
                                .or(issue.node_title.as_deref())
                                .unwrap_or("-"),
                            issue.reason.as_deref().unwrap_or("-")
                        ),
                        index == state.mindspace.selected_issue,
                        &theme,
                        width,
                    );
                }
            }
            (lines, Vec::new())
        }
        MindSpaceTab::Resources => {
            let mut lines = Vec::new();
            let searching = !state.mindspace.filter.trim().is_empty();
            if state.mindspace.filter_editing {
                let label =
                    state
                        .t()
                        .mindspace
                        .filter_label
                        .replacen("{}", &state.mindspace.filter, 1);
                lines.push(Line::from(Span::styled(
                    crate::render::truncate_display(&label, width),
                    Style::default().fg(theme.accent.primary),
                )));
            }
            if let Some(error) = state
                .mindspace
                .asset_search_error
                .as_ref()
                .filter(|_| searching)
                .or(if searching {
                    None
                } else {
                    state.mindspace.assets_error.as_ref()
                })
            {
                push_wrapped(
                    &mut lines,
                    error,
                    Style::default().fg(theme.status.error),
                    width,
                );
            }
            let loading = if searching {
                state.mindspace.asset_search_query.is_some()
            } else {
                !state.mindspace.assets_loaded
            };
            if loading {
                push_wrapped(
                    &mut lines,
                    state.t().mindspace.loading,
                    Style::default().fg(theme.text.muted),
                    width,
                );
            } else if searching {
                if state.mindspace.asset_search_results.is_empty() {
                    push_wrapped(
                        &mut lines,
                        "no matching assets",
                        Style::default().fg(theme.text.muted),
                        width,
                    );
                } else {
                    for (index, hit) in state.mindspace.asset_search_results.iter().enumerate() {
                        let location = if let Some(page) = hit.page_number {
                            format!("p.{page}")
                        } else if let Some(paragraph) = hit.paragraph_index {
                            format!("¶{paragraph}")
                        } else {
                            hit.match_kind.clone()
                        };
                        push_item_line(
                            &mut lines,
                            format!(
                                "{} · {} · {} · {}",
                                hit.original_filename,
                                location,
                                hit.parse_status,
                                if hit.available {
                                    "verified"
                                } else {
                                    hit.availability.as_str()
                                }
                            ),
                            index == state.mindspace.selected_asset,
                            &theme,
                            width,
                        );
                        if !hit.snippet.is_empty() {
                            push_wrapped(
                                &mut lines,
                                &format!("  {}", hit.snippet),
                                Style::default().fg(theme.text.muted),
                                width,
                            );
                        }
                    }
                }
            } else if state.mindspace.assets.is_empty() {
                push_wrapped(
                    &mut lines,
                    "no assets imported",
                    Style::default().fg(theme.text.muted),
                    width,
                );
            } else {
                for (index, asset) in state.mindspace.assets.iter().enumerate() {
                    let availability = if asset.available {
                        "available".to_owned()
                    } else {
                        asset.availability.clone()
                    };
                    push_item_line(
                        &mut lines,
                        format!(
                            "{} · {} · {} · {} · {}",
                            asset.original_filename,
                            asset.asset_kind,
                            asset.parse_status,
                            asset.index_state,
                            availability
                        ),
                        index == state.mindspace.selected_asset,
                        &theme,
                        width,
                    );
                    if let Some(error) = &asset.parse_error {
                        push_wrapped(
                            &mut lines,
                            &format!("  {}", error),
                            Style::default().fg(theme.status.warning),
                            width,
                        );
                    }
                }
            }
            (lines, Vec::new())
        }
    };
    let (list_lines, _) = list;
    let list_scroll = memory_list_scroll(state, body.height as usize) as u16;
    if body.width < SPLIT_MIN_WIDTH {
        frame.render_widget(Paragraph::new(list_lines).scroll((list_scroll, 0)), body);
        return;
    }
    let list_width = (((body.width as f64) * 0.42) as u16).clamp(20, body.width.saturating_sub(16));
    let panes = Layout::horizontal([
        Constraint::Length(list_width),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .split(body);
    let list_area = panes[0];
    frame.render_widget(
        Paragraph::new(list_lines).scroll((list_scroll, 0)),
        list_area,
    );
    // Separator.
    let sep_lines: Vec<Line<'static>> = (0..panes[1].height)
        .map(|_| Line::from(Span::styled("│", Style::default().fg(theme.border.subtle))))
        .collect();
    frame.render_widget(Paragraph::new(sep_lines), panes[1]);
    let pane_width = panes[2].width as usize;
    let pane_lines = match state.mindspace.tab {
        MindSpaceTab::Notes | MindSpaceTab::Memory => {
            let mut lines = note_preview_lines(state, pane_width);
            let scroll = state.mindspace.preview_scroll;
            // Preview panel scroll is only active in the expanded detail view;
            // here it stays anchored at the header.
            let _ = scroll;
            if lines.len() > panes[2].height as usize {
                lines.truncate(panes[2].height as usize);
            }
            lines
        }
        MindSpaceTab::Proposals => proposal_summary_lines(state, pane_width),
        MindSpaceTab::Issues => issue_summary_lines(state, pane_width),
        MindSpaceTab::Resources => asset_summary_lines(state, pane_width),
    };
    frame.render_widget(Paragraph::new(pane_lines), panes[2]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;
    use crate::state::Boot;
    use crate::theme::Theme;
    use leveler_client_protocol::{
        UiMemoryStatus, UiMindSpaceActionResult, UiMindSpaceCounts, UiMindSpaceIssue,
        UiMindSpaceIssueSummary, UiMindSpaceNodeDetail, UiMindSpaceNodeSummary,
        UiMindSpaceProposalDetail, UiMindSpaceProposalSummary, UiMindSpaceStatus,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn state() -> AppState {
        AppState::new(
            Theme::no_color(),
            Boot {
                session_id: leveler_client_protocol::SessionId::new("tui-mindspace"),
                user: "u".into(),
                version: "0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 0,
                locale: Locale::Zh,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        )
    }

    fn status() -> UiMindSpaceStatus {
        UiMindSpaceStatus {
            backend: "mindspace".to_owned(),
            enabled: true,
            initialized: true,
            output_language: "zh".to_owned(),
            vault_layout: "english".to_owned(),
            active_space_id: Some("sp_test".to_owned()),
            selected_space_id: Some("sp_test".to_owned()),
            active_space: Some(leveler_client_protocol::UiMindSpaceSpaceSummary {
                space_id: "sp_test".to_owned(),
                name: "测试空间".to_owned(),
                kind: "personal".to_owned(),
                layout: "english".to_owned(),
                ..Default::default()
            }),
            counts: UiMindSpaceCounts {
                nodes: 3,
                proposals_pending: 2,
                proposals_approved_awaiting_commit: 1,
                issues_open: 2,
                ..Default::default()
            },
            activity: leveler_client_protocol::UiMindSpaceActivityView {
                watcher_running: true,
                watcher_reconciles: 4,
                capture_kind: "idle".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn node() -> UiMindSpaceNodeSummary {
        UiMindSpaceNodeSummary {
            node_id: "nd_1".to_owned(),
            path: "03-Knowledge/r3-note.md".to_owned(),
            title: "R3 笔记".to_owned(),
            node_type: "note".to_owned(),
            status: "active".to_owned(),
            trust: "user_authored".to_owned(),
            content_hash: "a".repeat(64),
            current_revision_id: "rev_1".to_owned(),
            ..Default::default()
        }
    }

    fn node_detail() -> UiMindSpaceNodeDetail {
        UiMindSpaceNodeDetail {
            node: node(),
            content: "# R3 笔记\n\nNOTE-BODY-MARKER\n".to_owned(),
            content_bytes: 30,
            content_truncated: false,
            ..Default::default()
        }
    }

    fn proposal() -> UiMindSpaceProposalSummary {
        UiMindSpaceProposalSummary {
            proposal_id: "prop_1".to_owned(),
            kind: "create_node".to_owned(),
            risk: "low_auto".to_owned(),
            state: "approved".to_owned(),
            content_hash: "b".repeat(64),
            actor: "organizer".to_owned(),
            target_paths: vec!["00-Inbox/new.md".to_owned()],
            evidence_observation_ids: vec!["obs_1".to_owned()],
            ..Default::default()
        }
    }

    fn proposal_detail() -> UiMindSpaceProposalDetail {
        UiMindSpaceProposalDetail {
            proposal: proposal(),
            target: Some(leveler_client_protocol::UiMindSpaceProposalTarget {
                path: "00-Inbox/new.md".to_owned(),
                change_kind: "create_node".to_owned(),
                candidate_content: Some("# New note\n".to_owned()),
                current_exists: false,
                diff: vec![leveler_client_protocol::UiMindSpaceDiffLine {
                    kind: "add".to_owned(),
                    text: "# New note".to_owned(),
                    old_line: None,
                    new_line: Some(1),
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn issue() -> UiMindSpaceIssueSummary {
        UiMindSpaceIssueSummary {
            issue_id: "iss_1".to_owned(),
            kind: "conflict".to_owned(),
            status: "open".to_owned(),
            reason: Some("contradicts existing note".to_owned()),
            node_id: Some("nd_1".to_owned()),
            node_title: Some("R3 笔记".to_owned()),
            node_path: Some("03-Knowledge/r3-note.md".to_owned()),
            observation_count: 1,
            source_count: 1,
            revision: 2,
            ..Default::default()
        }
    }

    fn issue_detail() -> UiMindSpaceIssue {
        UiMindSpaceIssue {
            issue: issue(),
            observations: vec![leveler_client_protocol::UiMindSpaceObservation {
                observation_id: "obs_1".to_owned(),
                source_id: Some("src_1".to_owned()),
                kind: "project".to_owned(),
                status: "archived".to_owned(),
                statement: "OBSERVATION-MARKER".to_owned(),
                content_hash: "c".repeat(64),
                ..Default::default()
            }],
            sources: vec![leveler_client_protocol::UiMindSpaceSource {
                source_id: "src_1".to_owned(),
                kind: "agent_session_turn".to_owned(),
                status: "active".to_owned(),
                evidence_level: "claimed".to_owned(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn active_state() -> AppState {
        let mut state = state();
        state.active_screen = Screen::Memory;
        state.memory.status = Some(UiMemoryStatus {
            rollout: "mindspace".to_owned(),
            enabled: true,
            ..Default::default()
        });
        activate(&mut state);
        state.mindspace.status = Some(status());
        state.mindspace.nodes = vec![node()];
        state.mindspace.nodes_loaded = true;
        state.mindspace.preview = Some(node_detail());
        state.mindspace.proposals = vec![proposal()];
        state.mindspace.proposals_loaded = true;
        state.mindspace.issues = vec![issue()];
        state.mindspace.issues_loaded = true;
        state
    }

    fn rendered(state: &mut AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render_overlay(frame, frame.area(), state))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                let mut line = String::new();
                let mut skip = false;
                for x in 0..buffer.area.width {
                    if skip {
                        skip = false;
                        continue;
                    }
                    let symbol = buffer[(x, y)].symbol();
                    line.push_str(symbol);
                    if unicode_width::UnicodeWidthStr::width(symbol) >= 2 {
                        skip = true;
                    }
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn mindspace_slash_opens_setup_without_a_model_turn() {
        use crate::action::Action;
        use crate::reducer::reduce;
        let mut state = state();
        state.runtime_connected = true;
        state.composer.replace("/mindspace");
        let effects = reduce(&mut state, Action::Key(KeyEvent::from(KeyCode::Enter)));
        let [Effect::Send(ClientCommand::QueryMindSpace { query_id, .. })] = effects.as_slice()
        else {
            panic!("expected knowledge status only, got {effects:?}");
        };
        assert_eq!(state.active_screen, Screen::Memory);
        assert!(state.mindspace.active);
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceLoaded {
                query_id: query_id.clone(),
                status: Box::new(UiMindSpaceStatus {
                    backend: "legacy_memory".to_owned(),
                    vault_path: Some("/vault".to_owned()),
                    state_path: Some("/state".to_owned()),
                    ..Default::default()
                }),
            },
        );
        let text = rendered(&mut state, 80, 24);
        assert!(
            text.contains("创建知识空间") && text.contains("打开已有知识空间"),
            "{text}"
        );
        assert!(text.contains("/vault") && text.contains("/state"), "{text}");
        assert!(text.contains("Esc 关闭"), "{text}");
        assert!(handle_key(&mut state, &KeyEvent::from(KeyCode::Char('4'))).is_empty());
        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('c')));
        assert!(rendered(&mut state, 88, 24).contains("都必须为空或尚不存在"));
    }

    #[test]
    fn external_space_switch_invalidates_even_same_size_lists() {
        let mut state = active_state();
        let id = CommandId::generate();
        state.mindspace.status_query = Some(id.clone());
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceLoaded {
                query_id: Some(id),
                status: Box::new(UiMindSpaceStatus {
                    selected_space_id: Some("sp_other".to_owned()),
                    ..status()
                }),
            },
        );
        assert!(state.mindspace.nodes.is_empty() && state.mindspace.preview.is_none());
        assert!(state.mindspace.proposals.is_empty() && state.mindspace.issues.is_empty());
        assert!(!state.mindspace.nodes_loaded);
    }

    #[test]
    fn memory_filter_text_does_not_trigger_governance_shortcuts_while_typing() {
        let mut state = active_state();
        state.mindspace.tab = MindSpaceTab::Memory;
        assert!(handle_key(&mut state, &KeyEvent::from(KeyCode::Char('/'))).is_empty());
        assert!(state.mindspace.filter_editing);
        for ch in "status".chars() {
            assert!(
                handle_key(&mut state, &KeyEvent::from(KeyCode::Char(ch))).is_empty(),
                "typing {ch} must stay in the filter field"
            );
        }
        assert_eq!(state.mindspace.filter, "status");
        assert_eq!(
            state.mindspace.memory_status_filter, None,
            "status filter cycled while typing"
        );
        assert!(state.mindspace.memory_prompt.is_none());
        assert!(handle_key(&mut state, &KeyEvent::from(KeyCode::Enter)).is_empty());
        assert!(!state.mindspace.filter_editing);
    }

    #[test]
    fn mindspace_changed_event_invalidates_lists_and_refreshes_memory_dream_state() {
        let mut state = active_state();
        state.mindspace.nodes_loaded = true;
        state.mindspace.proposals_loaded = true;
        state.mindspace.issues_loaded = true;
        state.mindspace.tab = MindSpaceTab::Memory;
        state.mindspace.memory_dream = Some(UiMemoryDreamState::default());
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceChanged {
                space_id: "sp_other".to_owned(),
                version: 7,
            },
        );
        assert!(!state.mindspace.nodes_loaded);
        assert!(!state.mindspace.proposals_loaded);
        assert!(!state.mindspace.issues_loaded);
        assert!(state.mindspace.memory_dream.is_some());
        assert!(state.mindspace.memory_dream_stale);
        // A knowledge tab keeps its Dream slot; only the list freshness drops.
        state.mindspace.tab = MindSpaceTab::Notes;
        state.mindspace.memory_dream = Some(UiMemoryDreamState::default());
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceChanged {
                space_id: "sp_other".to_owned(),
                version: 8,
            },
        );
        assert!(!state.mindspace.nodes_loaded);
        assert!(state.mindspace.memory_dream.is_some());
    }

    #[test]
    fn setup_requires_confirmation_and_reloads_the_selected_space() {
        use crate::action::Action;
        use crate::reducer::reduce;
        let press = |s: &mut AppState, code| reduce(s, Action::Key(KeyEvent::from(code)));
        for create in [true, false] {
            let mut state = active_state();
            state.composer.replace("chat draft");
            if create {
                state.mindspace.status = Some(UiMindSpaceStatus {
                    backend: "legacy_memory".into(),
                    error: Some("MindSpace is disabled".into()),
                    ..Default::default()
                });
            }
            let root = std::env::temp_dir();
            let vault = root.join("我的 笔记").display().to_string();
            let db = root.join("data").display().to_string();
            let status = state.mindspace.status.as_mut().unwrap();
            status.vault_path = Some("/previous".into());
            status.state_path = Some(db.clone());
            assert!(press(&mut state, KeyCode::Char(if create { 'c' } else { 'o' })).is_empty());
            assert!(rendered(&mut state, 80, 24).contains("/previous"));
            if create {
                reduce(&mut state, Action::TextInput("我的笔记".into()));
                assert!(press(&mut state, KeyCode::Enter).is_empty());
            }
            reduce(
                &mut state,
                Action::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
            );
            reduce(&mut state, Action::Paste(vault.clone()));
            assert_eq!(state.composer.text(), "chat draft");
            assert!(press(&mut state, KeyCode::Enter).is_empty());
            assert!(press(&mut state, KeyCode::Enter).is_empty());
            assert!(rendered(&mut state, 80, 24).contains("全局知识后端"));
            let effects = press(&mut state, KeyCode::Char('y'));
            let [Effect::Send(command)] = effects.as_slice() else {
                panic!("expected one configure command, got {effects:?}");
            };
            let payload = serde_json::to_value(command).unwrap();
            assert_eq!(payload["type"], "configure_mind_space");
            assert_eq!(payload["create"], create);
            assert_eq!(payload["vault_path"], vault);
            assert_eq!(payload["state_path"], db);
            assert_eq!(payload["name"], if create { "我的笔记" } else { "" });
            assert!(press(&mut state, KeyCode::Char('y')).is_empty());
            let query_id = state.mindspace.action_query.clone();
            apply_runtime_event(
                &mut state,
                RuntimeEvent::MindSpaceActionFinished {
                    query_id,
                    action: "configure_space".into(),
                    result: Box::new(UiMindSpaceActionResult {
                        action: "configure_space".into(),
                        ok: true,
                        ..Default::default()
                    }),
                },
            );
            assert!(state.mindspace.nodes.is_empty());
            assert!(matches!(
                tail_queries(&mut state, Instant::now()).as_slice(),
                [Effect::Send(ClientCommand::QueryMindSpace { .. })]
            ));
        }
    }

    #[test]
    fn setup_timeout_refreshes_the_runtime_status_without_resubmitting() {
        let mut state = active_state();
        setup::start(&mut state, false);
        assert!(begin_action(
            &mut state,
            CommandId::generate(),
            "configure_space"
        ));
        state.mindspace.action_started = Some(Instant::now() - Duration::from_secs(25));
        tail_queries(&mut state, Instant::now());
        assert!(rendered(&mut state, 100, 24).contains("按 r 刷新确认"));
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('r')));
        assert!(matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::QueryMindSpace { .. })]
        ));
        assert!(state.mindspace.setup.is_none() && state.mindspace.action_query.is_none());
        assert!(state.mindspace.status.is_none() && state.mindspace.preview.is_none());
    }

    #[test]
    fn setup_failure_keeps_paths_for_retry_and_escape_cancels() {
        let mut state = active_state();
        let path = std::env::temp_dir().display().to_string();
        let status = state.mindspace.status.as_mut().unwrap();
        status.vault_path = Some(path.clone());
        status.state_path = Some(path.clone());
        for code in [
            KeyCode::Char('o'),
            KeyCode::Enter,
            KeyCode::Enter,
            KeyCode::Char('y'),
        ] {
            handle_key(&mut state, &KeyEvent::from(code));
        }
        let query_id = state.mindspace.action_query.clone();
        assert!(query_id.is_some());
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceActionFinished {
                query_id,
                action: "configure_space".into(),
                result: Box::new(UiMindSpaceActionResult {
                    action: "configure_space".into(),
                    ok: false,
                    message: "wrong state".into(),
                    ..Default::default()
                }),
            },
        );
        let text = rendered(&mut state, 140, 24);
        assert!(
            text.contains("wrong state") && text.contains(&path),
            "{text}"
        );
        handle_key(&mut state, &KeyEvent::from(KeyCode::Esc));
        assert!(rendered(&mut state, 140, 24).contains("R3 笔记"));
    }

    #[test]
    fn overlay_shows_mode_space_counts_and_markdown_preview() {
        let mut state = active_state();
        let text = rendered(&mut state, 140, 36);
        assert!(text.contains("知识空间"), "{text}");
        assert!(text.contains("MindSpace 模式"), "{text}");
        assert!(text.contains("sp_test"), "{text}");
        assert!(text.contains("测试空间"), "{text}");
        assert!(text.contains("待确认"), "{text}");
        assert!(text.contains("Watcher"), "{text}");
        assert!(text.contains("R3 笔记"), "{text}");
        assert!(text.contains("NOTE-BODY-MARKER"), "{text}");
    }

    #[test]
    fn tabs_and_indicator_errors_are_visible() {
        let mut state = active_state();
        state.mindspace.tab = MindSpaceTab::Proposals;
        let text = rendered(&mut state, 140, 36);
        assert!(text.contains("prop_1"), "{text}");
        assert!(text.contains("low_auto"), "{text}");
        state.mindspace.tab = MindSpaceTab::Issues;
        let text = rendered(&mut state, 140, 36);
        assert!(text.contains("iss_1"), "{text}");
        assert!(text.contains("contradicts existing note"), "{text}");
    }

    #[test]
    fn proposal_detail_keys_send_typed_commands_and_guard_double_actions() {
        let mut state = active_state();
        state.mindspace.tab = MindSpaceTab::Proposals;
        let effects = handle_key(
            &mut state,
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::ReadMindSpaceProposal { proposal_id, .. })
                if proposal_id == "prop_1"
        )));
        assert_eq!(state.mindspace.detail_kind.as_deref(), Some("proposal"));
        let _ = tail_queries(&mut state, Instant::now());
        state.mindspace.proposal_detail_query = None;
        state.mindspace.proposal_detail = Some(proposal_detail());

        let effects = handle_key(
            &mut state,
            &KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        );
        assert_eq!(effects.len(), 1);
        let Effect::Send(ClientCommand::DecideMindSpaceProposal {
            proposal_id,
            action,
            expected_content_hash,
            query_id,
            ..
        }) = &effects[0]
        else {
            panic!("expected typed proposal decision, got {:?}", effects);
        };
        assert_eq!(proposal_id, "prop_1");
        assert_eq!(*action, UiMindSpaceProposalAction::Approve);
        assert_eq!(expected_content_hash, &"b".repeat(64));
        assert!(query_id.is_some());

        // A second action while one is pending is refused locally.
        let second = handle_key(
            &mut state,
            &KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        );
        assert!(second.is_empty());
        assert!(state.mindspace.error.is_some());

        let query = state.mindspace.action_query.clone();
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceActionFinished {
                query_id: query,
                action: "proposal_decision".to_owned(),
                result: Box::new(UiMindSpaceActionResult {
                    action: "proposal_decision".to_owned(),
                    status: "applied".to_owned(),
                    ok: true,
                    message: "approved".to_owned(),
                    proposal_state: Some("approved".to_owned()),
                    ..Default::default()
                }),
            },
        );
        assert!(state.mindspace.action_query.is_none());
        assert!(state.mindspace.proposal_detail.is_none());
        assert!(state.mindspace.notice.is_some());

        // Commit is also a typed command bound to the inspected hash.
        state.mindspace.proposal_detail = Some(proposal_detail());
        let effects = handle_key(
            &mut state,
            &KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        );
        assert!(matches!(
            &effects[0],
            Effect::Send(ClientCommand::CommitMindSpaceProposal {
                proposal_id,
                expected_content_hash,
                ..
            }) if proposal_id == "prop_1" && expected_content_hash == &"b".repeat(64)
        ));
    }

    #[test]
    fn issue_detail_keys_resolve_reassess_and_show_correlated_errors() {
        let mut state = active_state();
        state.mindspace.tab = MindSpaceTab::Issues;
        let _ = tail_queries(&mut state, Instant::now());
        state.mindspace.issue_detail = Some(issue_detail());
        state.mindspace.detail_kind = Some("issue".to_owned());

        let effects = handle_key(
            &mut state,
            &KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
        );
        let Effect::Send(ClientCommand::ReassessMindSpaceIssue {
            issue_id,
            issue_revision,
            query_id,
            ..
        }) = &effects[0]
        else {
            panic!("expected reassess command, got {:?}", effects);
        };
        assert_eq!(issue_id, "iss_1");
        assert_eq!(*issue_revision, 2);
        assert!(query_id.is_some());
        let query = state.mindspace.action_query.clone();
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceActionFinished {
                query_id: query.clone(),
                action: "issue_reassess".to_owned(),
                result: Box::new(UiMindSpaceActionResult {
                    action: "issue_reassess".to_owned(),
                    status: "accepted".to_owned(),
                    ok: true,
                    message: "started".to_owned(),
                    issue_id: Some("iss_1".to_owned()),
                    issue_status: Some("reassessing".to_owned()),
                    ..Default::default()
                }),
            },
        );
        assert!(state.mindspace.action_query.is_none());
        assert!(state.mindspace.issue_detail.is_none());

        state.mindspace.issue_detail = Some(issue_detail());
        state.mindspace.detail_kind = Some("issue".to_owned());
        let effects = handle_key(
            &mut state,
            &KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        assert!(matches!(
            &effects[0],
            Effect::Send(ClientCommand::DecideMindSpaceIssue {
                issue_id,
                issue_revision,
                action: UiMindSpaceIssueAction::Resolve,
                ..
            }) if issue_id == "iss_1" && *issue_revision == 2
        ));

        // A failed action is displayed as the runtime's error, never as success.
        let query = state.mindspace.action_query.clone();
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceActionFinished {
                query_id: query,
                action: "issue_action".to_owned(),
                result: Box::new(UiMindSpaceActionResult {
                    action: "issue_action".to_owned(),
                    status: "failed".to_owned(),
                    ok: false,
                    message: "revision changed".to_owned(),
                    ..Default::default()
                }),
            },
        );
        assert!(
            state
                .mindspace
                .error
                .as_deref()
                .unwrap()
                .contains("revision changed")
        );
        assert!(state.mindspace.notice.is_none());
        let text = rendered(&mut state, 140, 36);
        assert!(text.contains("revision changed"), "{text}");
    }

    #[test]
    fn tail_queries_walks_status_lists_and_preview_with_correlation() {
        let mut state = state();
        state.active_screen = Screen::Memory;
        state.memory.status = Some(UiMemoryStatus {
            rollout: "mindspace".to_owned(),
            enabled: true,
            ..Default::default()
        });
        activate(&mut state);
        let now = Instant::now();
        let effects = tail_queries(&mut state, now);
        let query_id = match &effects[0] {
            Effect::Send(ClientCommand::QueryMindSpace { query_id, .. }) => query_id.clone(),
            other => panic!("expected status query, got {other:?}"),
        };
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Send(ClientCommand::QueryMindSpace { .. })))
        );
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceLoaded {
                query_id,
                status: Box::new(status()),
            },
        );
        let effects = tail_queries(&mut state, now + Duration::from_millis(500));
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::ListMindSpaceNodes { .. })
        )));
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::ListMindSpaceProposals { .. })
        )));
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::ListMindSpaceIssues { .. })
        )));
        let nodes_query = state.mindspace.nodes_query.clone();
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceNodesLoaded {
                query_id: nodes_query,
                page: Some(Box::new(leveler_client_protocol::UiMindSpaceNodePage {
                    space_id: "sp_test".to_owned(),
                    items: vec![node()],
                    total: 1,
                    limit: 200,
                    offset: 0,
                    truncated: false,
                })),
                error: None,
            },
        );
        let effects = tail_queries(&mut state, now + Duration::from_millis(600));
        let preview_query = match effects.iter().find_map(|effect| match effect {
            Effect::Send(ClientCommand::ReadMindSpaceNode {
                query_id, node_id, ..
            }) if node_id == "nd_1" => Some(query_id.clone()),
            _ => None,
        }) {
            Some(query) => query,
            None => panic!("expected preview query, got {effects:?}"),
        };
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceNodeLoaded {
                query_id: preview_query,
                node: Some(Box::new(node_detail())),
                error: None,
            },
        );
        assert!(state.mindspace.preview.is_some());
        assert!(!state.mindspace.preview_loading);
    }

    #[test]
    fn timed_out_action_reports_unknown_and_never_fakes_success() {
        let mut state = active_state();
        state.mindspace.action_query = Some(CommandId::generate());
        state.mindspace.action_started = Some(Instant::now() - Duration::from_secs(25));
        let effects = tail_queries(&mut state, Instant::now());
        assert!(state.mindspace.action_timed_out);
        assert!(
            state
                .mindspace
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("结果未知"))
        );
        assert!(state.mindspace.action_query.is_some());
        assert!(!effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::DecideMindSpaceProposal { .. })
                | Effect::Send(ClientCommand::CommitMindSpaceProposal { .. })
        )));
    }

    #[test]
    fn resources_tab_renders_assets_search_and_grounded_detail() {
        let mut state = active_state();
        state.mindspace.tab = MindSpaceTab::Resources;
        state.mindspace.assets = vec![leveler_client_protocol::UiMindSpaceAssetSummary {
            asset_id: "ast_1".to_owned(),
            original_filename: "manual-zh.pdf".to_owned(),
            display_name: "manual-zh.pdf".to_owned(),
            asset_kind: "pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            size_bytes: 1024,
            content_hash: "a".repeat(64),
            storage_kind: "managed".to_owned(),
            parse_status: "parsed".to_owned(),
            index_state: "indexed".to_owned(),
            storage_state: "present".to_owned(),
            available: true,
            availability: "verified".to_owned(),
            parse_error: None,
            parser_name: Some("lopdf-text-layer".to_owned()),
            parser_version: Some("r4-parser-1".to_owned()),
            chunk_count: 1,
            related_node_count: 1,
            source_ids: vec!["src_1".to_owned()],
            created_at: "2026-12-22T00:00:00Z".to_owned(),
            updated_at: "2026-12-22T00:00:00Z".to_owned(),
            metadata: Some(serde_json::json!({"page_count": 2})),
        }];
        state.mindspace.assets_loaded = true;
        let frame_text = rendered(&mut state, 110, 30);
        assert!(frame_text.contains("manual-zh.pdf"), "{frame_text}");
        assert!(frame_text.contains("parsed"), "{frame_text}");
        assert!(frame_text.contains("[4]"), "{frame_text}");

        state.mindspace.asset_search_results =
            vec![leveler_client_protocol::UiMindSpaceAssetSearchHit {
                asset_id: "ast_1".to_owned(),
                original_filename: "manual-zh.pdf".to_owned(),
                display_name: "manual-zh.pdf".to_owned(),
                asset_kind: "pdf".to_owned(),
                content_hash: "a".repeat(64),
                parse_status: "parsed".to_owned(),
                chunk_id: Some("chk_1".to_owned()),
                chunk_index: Some(0),
                page_number: Some(1),
                paragraph_index: None,
                source_id: Some("src_1".to_owned()),
                snippet: "ALPHA_R4_PDF 第 1 页".to_owned(),
                score: 1.0,
                match_kind: "content".to_owned(),
                origin: Some("extracted_text".to_owned()),
                locator: Some(serde_json::json!({"kind": "pdf_page", "page": 1})),
                available: true,
                availability: "verified".to_owned(),
            }];
        state.mindspace.filter = "ALPHA".to_owned();
        let frame_text = rendered(&mut state, 110, 30);
        assert!(frame_text.contains("p.1"), "{frame_text}");
        assert!(frame_text.contains("ALPHA_R4_PDF"), "{frame_text}");

        state.mindspace.detail_kind = Some("asset".to_owned());
        state.mindspace.asset_detail = Some(UiMindSpaceAssetDetail {
            asset: state.mindspace.assets[0].clone(),
            chunks: vec![leveler_client_protocol::UiMindSpaceAssetChunk {
                chunk_id: "chk_1".to_owned(),
                chunk_index: 0,
                page_number: Some(1),
                paragraph_index: None,
                source_id: "src_1".to_owned(),
                origin: "extracted_text".to_owned(),
                text_hash: "b".repeat(64),
                text: "部署窗口 ALPHA_R4_PDF".to_owned(),
                text_truncated: false,
                locator: Some(serde_json::json!({"kind": "pdf_page", "page": 1})),
                created_at: "2026-12-22T00:00:00Z".to_owned(),
            }],
            chunks_total: 1,
            chunks_truncated: false,
            related_nodes: Vec::new(),
            sources: Vec::new(),
            original_base64: None,
            original_mime: "application/pdf".to_owned(),
            original_truncated: false,
            preview_mode: "extracted_text".to_owned(),
            visual_analyses: Vec::new(),
            vision_models: Vec::new(),
            default_vision_model: None,
            vision_unavailable_reason: None,
            vision_unavailable_code: None,
        });
        let frame_text = rendered(&mut state, 110, 30);
        assert!(frame_text.contains("page 1"), "{frame_text}");
        assert!(frame_text.contains("ALPHA_R4_PDF"), "{frame_text}");
        assert!(frame_text.contains("src_1"), "{frame_text}");
    }

    #[test]
    fn asset_detail_renders_visual_status_result_usage_and_lineage() {
        let mut state = active_state();
        let summary = leveler_client_protocol::UiMindSpaceAssetSummary {
            asset_id: "ast_1".to_owned(),
            original_filename: "scan.png".to_owned(),
            display_name: "scan.png".to_owned(),
            asset_kind: "image".to_owned(),
            mime_type: "image/png".to_owned(),
            size_bytes: 1024,
            content_hash: "a".repeat(64),
            storage_kind: "managed".to_owned(),
            parse_status: "metadata_only".to_owned(),
            index_state: "indexed".to_owned(),
            storage_state: "present".to_owned(),
            available: true,
            availability: "verified".to_owned(),
            parse_error: None,
            parser_name: Some("image-header".to_owned()),
            parser_version: Some("r4-parser-1".to_owned()),
            chunk_count: 1,
            related_node_count: 0,
            source_ids: vec!["src_visual_1".to_owned()],
            created_at: "2026-12-23T00:00:00Z".to_owned(),
            updated_at: "2026-12-23T00:00:01Z".to_owned(),
            metadata: None,
        };
        state.mindspace.assets = vec![summary.clone()];
        state.mindspace.detail_kind = Some("asset".to_owned());
        state.mindspace.asset_detail = Some(UiMindSpaceAssetDetail {
            asset: summary,
            chunks: Vec::new(),
            chunks_total: 0,
            chunks_truncated: false,
            related_nodes: Vec::new(),
            sources: Vec::new(),
            original_base64: None,
            original_mime: "image/png".to_owned(),
            original_truncated: false,
            preview_mode: "original".to_owned(),
            visual_analyses: vec![leveler_client_protocol::UiMindSpaceVisualAnalysis {
                analysis_id: "vsa_1".to_owned(),
                task_id: "vst_1".to_owned(),
                asset_id: "ast_1".to_owned(),
                kind: "ocr".to_owned(),
                page_number: Some(2),
                page_identity: "page:2".to_owned(),
                provider: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                prompt_version: "mindspace-visual-ocr-v1".to_owned(),
                result_schema_version: 1,
                question: None,
                status: "completed".to_owned(),
                validation_status: "model_derived".to_owned(),
                run_index: 1,
                attempt: 1,
                model_derived: true,
                consented: true,
                request_dispatched: true,
                cancel_requested: false,
                remote_result_unknown: false,
                input_sha256: Some("a".repeat(64)),
                input_bytes: Some(12345),
                input_meta: None,
                result: Some(leveler_client_protocol::UiMindSpaceVisualResult {
                    visible_text: "VISUAL_OCR_TUI_TOKEN".to_owned(),
                    has_readable_text: true,
                    text_regions: Vec::new(),
                    visual_description: "A scanned page.".to_owned(),
                    elements: Vec::new(),
                    interpretations: vec!["interpretation-only".to_owned()],
                    unknowns: vec!["unknown-region".to_owned()],
                    unreadable_regions: Vec::new(),
                    answer: None,
                }),
                error_code: None,
                error_message: None,
                usage: leveler_client_protocol::UiMindSpaceVisualUsage {
                    requests: 1,
                    input_tokens: 120,
                    output_tokens: 30,
                    cached_input_tokens: 10,
                    cache_creation_input_tokens: 0,
                    total_tokens: 150,
                    estimated_cost_usd_micros: Some(42),
                    latency_ms: 250,
                },
                index_state: "indexed".to_owned(),
                source_ids: vec!["src_visual_1".to_owned()],
                chunk_ids: vec!["chk_visual_1".to_owned()],
                created_at: "2026-12-23T00:00:00Z".to_owned(),
                updated_at: "2026-12-23T00:00:01Z".to_owned(),
                completed_at: Some("2026-12-23T00:00:01Z".to_owned()),
            }],
            vision_models: vec![leveler_client_protocol::UiMindSpaceVisionModel {
                model_ref: "deepseek/deepseek-flash".to_owned(),
                provider: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                model_id: "deepseek-flash".to_owned(),
                protocol: "openai_chat".to_owned(),
                is_default: true,
            }],
            default_vision_model: Some("deepseek/deepseek-flash".to_owned()),
            vision_unavailable_reason: None,
            vision_unavailable_code: None,
        });
        let text = rendered(&mut state, 140, 45);
        assert!(text.contains("deepseek/deepseek-flash"), "{text}");
        assert!(text.contains("model_derived"), "{text}");
        assert!(text.contains("completed"), "{text}");
        assert!(text.contains("VISUAL_OCR_TUI_TOKEN"), "{text}");
        assert!(text.contains("unknown-region"), "{text}");
        assert!(text.contains("source page: 2"), "{text}");
        assert!(text.contains("requests 1"), "{text}");
        assert!(text.contains("src_visual_1"), "{text}");
    }

    #[test]
    fn narrow_layout_renders_list_without_panicking() {
        let mut state = active_state();
        let text = rendered(&mut state, 50, 20);
        assert!(text.contains("知识空间"), "{text}");
        assert!(text.contains("R3 笔记"), "{text}");
    }
    fn memory_node(id: &str, path: &str, title: &str, status: &str) -> UiMindSpaceNodeSummary {
        UiMindSpaceNodeSummary {
            node_id: id.to_owned(),
            path: path.to_owned(),
            title: title.to_owned(),
            node_type: "memory".to_owned(),
            status: status.to_owned(),
            trust: "user_authored".to_owned(),
            content_hash: "b".repeat(64),
            current_revision_id: "rev_mem".to_owned(),
            ..Default::default()
        }
    }

    fn memory_state() -> AppState {
        let mut state = active_state();
        state.mindspace.tab = MindSpaceTab::Memory;
        state.mindspace.nodes = vec![
            memory_node(
                "nd_g",
                "06-Memory/Preferences/回答偏好.md",
                "回答偏好",
                "active",
            ),
            memory_node(
                "nd_p",
                "06-Memory/Projects/CodeLeveler/Decisions/ADR.md",
                "ADR 决策",
                "draft",
            ),
            memory_node(
                "nd_b",
                "06-Memory/Bots/bot-1/Profile/me.md",
                "Bot 资料",
                "archived",
            ),
            memory_node(
                "nd_bp",
                "06-Memory/Bots/bot-1/Projects/CodeLeveler/Daily/log.md",
                "Bot 项目日志",
                "active",
            ),
            node(),
        ];
        state.mindspace.nodes_loaded = true;
        state
    }

    #[test]
    fn memory_path_parts_mirror_the_host_layout() {
        let global = memory_path_parts("06-Memory/Preferences/a.md").unwrap();
        assert_eq!((global.scope, global.category), ("global", "Preferences"));
        let project = memory_path_parts("06-Memory/Projects/CodeLeveler/Decisions/b.md").unwrap();
        assert_eq!(
            (project.scope, project.project.as_deref(), project.category),
            ("project", Some("CodeLeveler"), "Decisions")
        );
        let bot = memory_path_parts("06-Memory/Bots/b1/Profile/me.md").unwrap();
        assert_eq!(
            (bot.scope, bot.bot.as_deref(), bot.category),
            ("bot", Some("b1"), "Profile")
        );
        let bot_project = memory_path_parts("06-Memory/Bots/b1/Projects/p/Daily/log.md").unwrap();
        assert_eq!(
            (
                bot_project.scope,
                bot_project.bot.as_deref(),
                bot_project.project.as_deref(),
                bot_project.category
            ),
            ("bot_project", Some("b1"), Some("p"), "Daily")
        );
        assert_eq!(
            memory_path_parts("06-Memory/Notes/x.md").unwrap().category,
            "General"
        );
        assert!(memory_path_parts("03-Knowledge/a.md").is_none());
        assert!(memory_path_parts("06-Memory/Projects/only").is_none());
        assert!(memory_path_parts("06-Memory/../a.md").is_none());
    }

    #[test]
    fn memory_tab_filters_by_path_scope_status_and_category() {
        let mut state = memory_state();
        assert_eq!(filtered_nodes(&state).len(), 4);
        state.mindspace.memory_scope = Some("project".to_owned());
        assert_eq!(filtered_nodes(&state)[0].node_id, "nd_p");
        state.mindspace.memory_scope = Some("bot_project".to_owned());
        assert_eq!(filtered_nodes(&state)[0].node_id, "nd_bp");
        state.mindspace.memory_scope = None;
        state.mindspace.memory_status_filter = Some("draft".to_owned());
        assert_eq!(filtered_nodes(&state)[0].node_id, "nd_p");
        state.mindspace.memory_status_filter = None;
        state.mindspace.memory_category = Some("Profile".to_owned());
        assert_eq!(filtered_nodes(&state)[0].node_id, "nd_b");
        state.mindspace.memory_category = None;
        state.mindspace.filter = "bot".to_owned();
        assert_eq!(filtered_nodes(&state).len(), 2);
    }

    #[test]
    fn memory_tab_keys_cycle_scope_status_and_category_filters() {
        let mut state = memory_state();
        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('s')));
        assert_eq!(state.mindspace.memory_scope.as_deref(), Some("global"));
        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('s')));
        assert_eq!(state.mindspace.memory_scope.as_deref(), Some("project"));
        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('t')));
        assert_eq!(
            state.mindspace.memory_status_filter.as_deref(),
            Some("active")
        );
        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('g')));
        assert_eq!(state.mindspace.memory_category.as_deref(), Some("Profile"));
    }

    #[test]
    fn memory_tab_requests_only_the_06_memory_projection() {
        let mut state = memory_state();
        state.mindspace.nodes_loaded = false;
        state.mindspace.nodes_query = None;
        let effects = tail_queries(&mut state, Instant::now());
        let directory = effects.into_iter().find_map(|effect| match effect {
            Effect::Send(ClientCommand::ListMindSpaceNodes { directory, .. }) => Some(directory),
            _ => None,
        });
        assert_eq!(directory, Some(Some("06-Memory".to_owned())));
    }

    #[test]
    fn memory_tab_renders_scope_and_state_labels() {
        let mut state = memory_state();
        let text = rendered(&mut state, 140, 40);
        assert!(text.contains("[5] 记忆"), "{text}");
        assert!(text.contains("全局 · Preferences · active"), "{text}");
        assert!(
            text.contains("项目 CodeLeveler · Decisions · draft"),
            "{text}"
        );
        assert!(text.contains("Bot bot-1 · Profile · archived"), "{text}");
        assert!(
            text.contains("Bot bot-1 × 项目 CodeLeveler · Daily · active"),
            "{text}"
        );
        assert!(text.contains("scope=all"), "{text}");
        assert!(
            text.contains("Memory Dream") || text.contains("记忆整理"),
            "{text}"
        );
    }

    #[test]
    fn memory_tab_keys_send_typed_governance_commands() {
        let mut state = memory_state();
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('a')));
        assert!(
            matches!(effects.as_slice(), [Effect::Send(ClientCommand::ArchiveMemory { path, .. })]
                if path == "06-Memory/Preferences/回答偏好.md"),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "archive".to_owned(),
                ok: true,
                message: "Archived".to_owned(),
                dream: None,
            },
        );
        assert!(!state.mindspace.nodes_loaded);
        assert_eq!(state.mindspace.notice.as_deref(), Some("Archived"));

        state.mindspace.nodes[0].status = "archived".to_owned();
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('a')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::RestoreMemory { .. })]
            ),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "restore".to_owned(),
                ok: true,
                message: "Restored".to_owned(),
                dream: None,
            },
        );

        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('d')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::RunMemoryDream {
                    batch: false,
                    ..
                })]
            ),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "dream".to_owned(),
                ok: false,
                message: "Memory Dream did not run: no new memory content".to_owned(),
                dream: None,
            },
        );
        assert!(
            state
                .mindspace
                .error
                .as_deref()
                .unwrap()
                .contains("Memory Dream")
        );

        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('u')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::ControlMemoryDream {
                    action: MemoryDreamControl::Pause,
                    ..
                })]
            ),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "dream_pause".to_owned(),
                ok: true,
                message: "Memory Dream paused.".to_owned(),
                dream: Some(UiMemoryDreamState {
                    paused: true,
                    running: false,
                    cancel_requested: false,
                    last_dream_at: None,
                }),
            },
        );
        assert!(state.mindspace.memory_dream.as_ref().unwrap().paused);
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('u')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::ControlMemoryDream {
                    action: MemoryDreamControl::Resume,
                    ..
                })]
            ),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "dream_resume".to_owned(),
                ok: true,
                message: "Memory Dream resumed.".to_owned(),
                dream: Some(UiMemoryDreamState::default()),
            },
        );
        assert!(!state.mindspace.memory_dream.as_ref().unwrap().paused);
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('x')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::ControlMemoryDream {
                    action: MemoryDreamControl::Cancel,
                    ..
                })]
            ),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "dream_cancel".to_owned(),
                ok: true,
                message: "No memory Dream pass is running; nothing to cancel.".to_owned(),
                dream: Some(UiMemoryDreamState::default()),
            },
        );
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('i')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::ReindexMemory { .. })]
            ),
            "{effects:?}"
        );
    }

    #[test]
    fn memory_fact_and_promote_prompts_send_typed_commands() {
        let mut state = memory_state();
        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('c')));
        assert!(state.mindspace.memory_prompt.is_some());
        for character in "旧事实".chars() {
            handle_key(&mut state, &KeyEvent::from(KeyCode::Char(character)));
        }
        assert!(handle_key(&mut state, &KeyEvent::from(KeyCode::Enter)).is_empty());
        for character in "新事实".chars() {
            handle_key(&mut state, &KeyEvent::from(KeyCode::Char(character)));
        }
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Enter));
        assert!(
            matches!(effects.as_slice(), [Effect::Send(ClientCommand::CorrectMemoryFact { path, fact, new_fact, .. })]
                if path == "06-Memory/Preferences/回答偏好.md" && fact == "旧事实" && new_fact == "新事实"),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "correct_fact".to_owned(),
                ok: true,
                message: "Corrected fact".to_owned(),
                dream: None,
            },
        );

        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('f')));
        for character in "旧事实".chars() {
            handle_key(&mut state, &KeyEvent::from(KeyCode::Char(character)));
        }
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Enter));
        assert!(
            matches!(effects.as_slice(), [Effect::Send(ClientCommand::ForgetMemoryFact { scope, path, fact, content_hash, .. })]
                if scope == "global" && path == "06-Memory/Preferences/回答偏好.md"
                    && fact == "旧事实" && content_hash == &"b".repeat(64)),
            "{effects:?}"
        );
        let query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&query),
            UiMemoryActionResult {
                action: "forget_fact".to_owned(),
                ok: true,
                message: "Forgot the selected fact.".to_owned(),
                dream: None,
            },
        );

        handle_key(&mut state, &KeyEvent::from(KeyCode::Char('p')));
        assert_eq!(
            state.mindspace.memory_prompt.as_ref().unwrap().input,
            "回答偏好"
        );
        assert!(handle_key(&mut state, &KeyEvent::from(KeyCode::Enter)).is_empty());
        for character in "正文".chars() {
            handle_key(&mut state, &KeyEvent::from(KeyCode::Char(character)));
        }
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Enter));
        assert!(
            matches!(effects.as_slice(), [Effect::Send(ClientCommand::PromoteMemory { paths, title, content, .. })]
                if paths == &vec!["06-Memory/Preferences/回答偏好.md".to_owned()]
                    && title == "回答偏好" && content == "正文"),
            "{effects:?}"
        );

        let mut cancel = memory_state();
        handle_key(&mut cancel, &KeyEvent::from(KeyCode::Char('c')));
        handle_key(&mut cancel, &KeyEvent::from(KeyCode::Esc));
        assert!(cancel.mindspace.memory_prompt.is_none());
    }

    #[test]
    fn memory_dream_status_answer_updates_state_without_consuming_actions() {
        let mut state = memory_state();
        let effect = send_memory_dream_query(&mut state).unwrap();
        let Effect::Send(ClientCommand::ControlMemoryDream {
            query_id,
            action: MemoryDreamControl::Status,
            ..
        }) = effect
        else {
            panic!("dream status query expected");
        };
        apply_memory_action(
            &mut state,
            query_id.as_ref(),
            UiMemoryActionResult {
                action: "dream_status".to_owned(),
                ok: true,
                message: String::new(),
                dream: Some(UiMemoryDreamState {
                    paused: true,
                    running: false,
                    cancel_requested: false,
                    last_dream_at: Some("2026-12-31T00:00:00Z".to_owned()),
                }),
            },
        );
        assert!(state.mindspace.memory_dream.as_ref().unwrap().paused);
        assert!(state.mindspace.memory_dream_query.is_none());
        assert!(state.mindspace.action_query.is_none());
    }

    #[test]
    fn stale_dream_status_answer_does_not_overwrite_newer_pause_result() {
        let mut state = memory_state();
        let effect = send_memory_dream_query(&mut state).unwrap();
        let Effect::Send(ClientCommand::ControlMemoryDream {
            query_id: status_query,
            action: MemoryDreamControl::Status,
            ..
        }) = effect
        else {
            panic!("dream status query expected");
        };
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('u')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::ControlMemoryDream {
                    action: MemoryDreamControl::Pause,
                    ..
                })]
            ),
            "{effects:?}"
        );
        let action_query = state.mindspace.action_query.clone().unwrap();
        apply_memory_action(
            &mut state,
            Some(&action_query),
            UiMemoryActionResult {
                action: "dream_pause".to_owned(),
                ok: true,
                message: "Memory Dream paused.".to_owned(),
                dream: Some(UiMemoryDreamState {
                    paused: true,
                    ..Default::default()
                }),
            },
        );
        assert!(state.mindspace.memory_dream.as_ref().unwrap().paused);
        apply_memory_action(
            &mut state,
            status_query.as_ref(),
            UiMemoryActionResult {
                action: "dream_status".to_owned(),
                ok: true,
                message: String::new(),
                dream: Some(UiMemoryDreamState::default()),
            },
        );
        assert!(
            state.mindspace.memory_dream.as_ref().unwrap().paused,
            "late status answer rolled back the newer pause result"
        );
    }

    #[test]
    fn mindspace_changed_event_keeps_last_dream_snapshot_while_marking_it_stale() {
        let mut state = memory_state();
        state.mindspace.memory_dream = Some(UiMemoryDreamState {
            paused: true,
            ..Default::default()
        });
        apply_runtime_event(
            &mut state,
            RuntimeEvent::MindSpaceChanged {
                space_id: "sp_other".to_owned(),
                version: 9,
            },
        );
        assert!(state.mindspace.memory_dream.is_some());
        let effects = tail_queries(&mut state, Instant::now());
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::Send(ClientCommand::ControlMemoryDream {
                    action: MemoryDreamControl::Status,
                    ..
                })
            )),
            "{effects:?}"
        );
        let effects = handle_key(&mut state, &KeyEvent::from(KeyCode::Char('u')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(ClientCommand::ControlMemoryDream {
                    action: MemoryDreamControl::Resume,
                    ..
                })]
            ),
            "{effects:?}"
        );
    }
}
