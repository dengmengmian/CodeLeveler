//! R3 MindSpace command handlers on top of the R1/R2 services.

use leveler_client_protocol::{
    UiMindSpaceActionResult, UiMindSpaceIssueAction, UiMindSpaceMigrationResult,
    UiMindSpaceProposalAction, UiMindSpaceStatus,
};
use leveler_mindspace::model::{DecisionAction, ProposalState, now_utc_rfc3339};
use leveler_mindspace::proposal::{CommitOutcome, decide_proposal};
use leveler_mindspace::state::{IssueStatus, IssueUserAction, KnowledgeIssue};
use leveler_mindspace::user::{
    UserNoteDraft, UserNoteOutcome, create_user_note, restore_user_revision, update_user_note,
};
use leveler_mindspace::{MindSpaceService, StateStore};

use super::projection;
use super::{Language, MindSpaceRuntime};

pub(crate) struct OpenedSpace {
    pub service: MindSpaceService,
}

pub(crate) fn chat_origin(channel: &str) -> Option<&str> {
    (channel != leveler_client_protocol::mindspace::WORKSPACE_CHANNEL).then_some(channel)
}

impl MindSpaceRuntime {
    /// Open the active bound Space (default) or another authorized Space in
    /// the same MindSpace state. Authorization is decided from the durable
    /// owner principal and access policy, never from a client-supplied name.
    pub(crate) fn open_service_for_space(
        &self,
        requested_space: Option<&str>,
    ) -> Result<OpenedSpace, String> {
        self.open_service_for_space_mode(requested_space, false)
    }

    /// Read-only query access. An initialized but disabled Space remains
    /// browsable without enabling the memory backend; mutations still use
    /// `open_service_for_space` and therefore stay disabled.
    pub(crate) fn open_service_for_read(
        &self,
        requested_space: Option<&str>,
    ) -> Result<OpenedSpace, String> {
        self.open_service_for_space_mode(requested_space, true)
    }

    fn open_service_for_space_mode(
        &self,
        requested_space: Option<&str>,
        allow_disabled: bool,
    ) -> Result<OpenedSpace, String> {
        let settings = self.settings();
        if !settings.enabled && !allow_disabled {
            return Err("MindSpace is disabled".to_owned());
        }
        if !settings.enabled {
            let binding = self
                .resolve_binding_for_read(true)?
                .ok_or_else(|| "MindSpace is disabled".to_owned())?;
            let requested = requested_space
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if requested.is_some_and(|space_id| space_id != binding.space_id) {
                return Err("requested Space is not the configured Space".to_owned());
            }
            let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                .map_err(|error| format!("MindSpace Space could not be opened: {error}"))?;
            if !projection::space_allows_read(&service, service.space()) {
                return Err(format!(
                    "principal is not authorized to read space {}",
                    service.space().space_id
                ));
            }
            return Ok(OpenedSpace { service });
        }
        let config = self.resolved_config(&settings)?;
        let state_db = config.state_db_path();
        if !state_db.is_file() {
            return Err(format!(
                "MindSpace state is not initialized at {}; run `leveler mindspace init` first",
                config.state_path.display()
            ));
        }
        let requested = requested_space
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let bound_from_state = StateStore::open_existing(&state_db)
            .map_err(|error| format!("MindSpace state unavailable: {error}"))?
            .find_space_by_workspace(&self.workspace_key())
            .map_err(|error| format!("MindSpace workspace binding unavailable: {error}"))?
            .map(|space| space.space_id);
        match requested {
            None => {
                let binding = self
                    .resolve_binding()?
                    .ok_or_else(|| "MindSpace is disabled".to_owned())?;
                let service =
                    MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
                        .map_err(|error| format!("MindSpace Space could not be opened: {error}"))?;
                if !projection::space_allows_read(&service, service.space()) {
                    return Err(format!(
                        "principal is not authorized to read space {}",
                        service.space().space_id
                    ));
                }
                Ok(OpenedSpace { service })
            }
            Some(space_id) => {
                if bound_from_state.as_deref() == Some(space_id) {
                    let binding = self
                        .resolve_binding()?
                        .ok_or_else(|| "MindSpace is disabled".to_owned())?;
                    let service = MindSpaceService::open_existing(
                        &binding.config,
                        Some(&binding.space_id),
                    )
                    .map_err(|error| format!("MindSpace Space could not be opened: {error}"))?;
                    if !projection::space_allows_read(&service, service.space()) {
                        return Err(format!(
                            "principal is not authorized to read space {space_id}"
                        ));
                    }
                    return Ok(OpenedSpace { service });
                }
                let state = StateStore::open_existing(&state_db)
                    .map_err(|error| format!("MindSpace state unavailable: {error}"))?;
                let space = state
                    .get_space(space_id)
                    .map_err(|error| format!("MindSpace state unavailable: {error}"))?
                    .ok_or_else(|| format!("space {space_id} not found"))?;
                let policy = space
                    .default_policy_id
                    .as_deref()
                    .and_then(|id| state.get_access_policy(id).ok().flatten());
                let Some(policy) = policy else {
                    return Err(format!("space {space_id} has no access policy"));
                };
                if !policy.allows(&space.principal_id, "read", None) {
                    return Err(format!(
                        "principal is not authorized to read space {space_id}"
                    ));
                }
                let mut config = config.clone();
                config.vault_path = std::path::PathBuf::from(&space.vault_path);
                config.validate().map_err(|error| error.to_string())?;
                let service = MindSpaceService::open_existing(&config, Some(space_id))
                    .map_err(|error| format!("MindSpace Space could not be opened: {error}"))?;
                Ok(OpenedSpace { service })
            }
        }
    }

    pub(crate) fn query_status(&self, requested_space: Option<&str>) -> UiMindSpaceStatus {
        match self.open_service_for_read(requested_space) {
            Ok(opened) => projection::build_status(
                self,
                Some(&opened.service),
                Some(&opened.service.space().space_id),
                None,
            ),
            Err(error) => {
                let mut status = projection::build_status(self, None, None, Some(error));
                if status.active_space_id.is_none() {
                    status.active_space_id = self
                        .resolve_binding_for_read(true)
                        .ok()
                        .flatten()
                        .map(|binding| binding.space_id);
                }
                status
            }
        }
    }

    pub(crate) fn query_nodes(
        &self,
        requested_space: Option<&str>,
        directory: Option<&str>,
        limit: u16,
        offset: u32,
    ) -> Result<leveler_client_protocol::UiMindSpaceNodePage, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::list_nodes(&opened.service, directory, limit, offset)
    }

    pub(crate) fn query_node(
        &self,
        requested_space: Option<&str>,
        node_id: &str,
        max_content_bytes: u32,
        links_offset: u32,
    ) -> Result<leveler_client_protocol::UiMindSpaceNodeDetail, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::read_node(&opened.service, node_id, max_content_bytes, links_offset)
    }

    pub(crate) fn query_revision(
        &self,
        requested_space: Option<&str>,
        node_id: &str,
        revision_id: &str,
    ) -> Result<leveler_client_protocol::UiMindSpaceRevisionDetail, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::read_revision(&opened.service, node_id, revision_id)
    }

    pub(crate) fn search(
        &self,
        requested_space: Option<&str>,
        query: &str,
        limit: u16,
        offset: u32,
    ) -> Result<leveler_client_protocol::UiMindSpaceSearchPage, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::search_nodes(&opened.service, query, limit, offset)
    }

    pub(crate) fn query_graph(
        &self,
        requested_space: Option<&str>,
        max_nodes: u16,
        max_edges: u16,
    ) -> Result<leveler_client_protocol::UiMindSpaceGraph, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::graph(&opened.service, max_nodes, max_edges)
    }

    pub(crate) fn query_proposals(
        &self,
        requested_space: Option<&str>,
        state_filter: Option<&str>,
        limit: u16,
        offset: u32,
    ) -> Result<leveler_client_protocol::UiMindSpaceProposalPage, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::list_proposals(&opened.service, state_filter, limit, offset)
    }

    pub(crate) fn query_proposal(
        &self,
        requested_space: Option<&str>,
        proposal_id: &str,
    ) -> Result<leveler_client_protocol::UiMindSpaceProposalDetail, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::read_proposal(&opened.service, proposal_id)
    }

    pub(crate) fn query_issues(
        &self,
        requested_space: Option<&str>,
        status: Option<&str>,
        kind: Option<&str>,
        limit: u16,
        offset: u32,
    ) -> Result<leveler_client_protocol::UiMindSpaceIssuePage, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::list_issues(&opened.service, status, kind, limit, offset)
    }

    pub(crate) fn query_issue(
        &self,
        requested_space: Option<&str>,
        issue_id: &str,
    ) -> Result<leveler_client_protocol::UiMindSpaceIssue, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::read_issue(&opened.service, issue_id)
    }

    pub(crate) fn query_health(
        &self,
        requested_space: Option<&str>,
    ) -> Result<leveler_client_protocol::UiMindSpaceHealth, String> {
        let opened = self.open_service_for_read(requested_space)?;
        let watcher_error = self
            .watcher_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_error
            .clone();
        projection::health_report(&opened.service, watcher_error)
    }

    pub(crate) fn query_layout_plan(
        &self,
        requested_space: Option<&str>,
    ) -> Result<leveler_client_protocol::UiMindSpaceMigrationPlan, String> {
        let opened = self.open_service_for_read(requested_space)?;
        projection::migration_plan(&opened.service)
    }

    pub(crate) fn create_note(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        directory: Option<String>,
        filename: Option<String>,
        title: String,
        content: String,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("create_note", error),
        };
        let now = now_utc_rfc3339();
        let principal = opened.service.space().principal_id.clone();
        match create_user_note(
            &opened.service,
            UserNoteDraft {
                directory,
                filename,
                title,
                content,
            },
            &principal,
            chat_origin(session_id),
            &now,
        ) {
            Ok(outcome) => user_outcome_action("create_note", outcome),
            Err(error) => projection::action_failed_error("create_note", &error),
        }
    }

    pub(crate) fn update_note(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        node_id: &str,
        content: &str,
        expected_content_hash: &str,
        expected_revision_id: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("update_note", error),
        };
        let now = now_utc_rfc3339();
        let principal = opened.service.space().principal_id.clone();
        match update_user_note(
            &opened.service,
            node_id,
            expected_content_hash,
            expected_revision_id,
            content,
            &principal,
            chat_origin(session_id),
            &now,
        ) {
            Ok(outcome) => user_outcome_action("update_note", outcome),
            Err(error) => projection::action_failed_error("update_note", &error),
        }
    }

    pub(crate) fn create_directory(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        parent: Option<String>,
        name: String,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("create_directory", error),
        };
        let principal = opened.service.space().principal_id.clone();
        let _ = session_id;
        match leveler_mindspace::files::create_directory(
            &opened.service,
            parent.as_deref(),
            &name,
            &principal,
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("create_directory", &error),
        }
    }

    pub(crate) fn rename_node(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        node_id: &str,
        new_name: &str,
        expected_hash: Option<&str>,
        expected_revision: Option<&str>,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("rename_node", error),
        };
        let principal = opened.service.space().principal_id.clone();
        match leveler_mindspace::files::rename_node(
            &opened.service,
            node_id,
            new_name,
            expected_hash,
            expected_revision,
            &principal,
            chat_origin(session_id),
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("rename_node", &error),
        }
    }

    pub(crate) fn move_node(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        node_id: &str,
        target_directory: &str,
        expected_hash: Option<&str>,
        expected_revision: Option<&str>,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("move_node", error),
        };
        let principal = opened.service.space().principal_id.clone();
        match leveler_mindspace::files::move_node(
            &opened.service,
            node_id,
            target_directory,
            expected_hash,
            expected_revision,
            &principal,
            chat_origin(session_id),
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("move_node", &error),
        }
    }

    pub(crate) fn rename_directory(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        directory: &str,
        new_name: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("rename_directory", error),
        };
        let principal = opened.service.space().principal_id.clone();
        match leveler_mindspace::files::rename_directory(
            &opened.service,
            directory,
            new_name,
            &principal,
            chat_origin(session_id),
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("rename_directory", &error),
        }
    }

    pub(crate) fn move_directory(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        directory: &str,
        target_parent: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("move_directory", error),
        };
        let principal = opened.service.space().principal_id.clone();
        match leveler_mindspace::files::move_directory(
            &opened.service,
            directory,
            target_parent,
            &principal,
            chat_origin(session_id),
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("move_directory", &error),
        }
    }

    pub(crate) fn delete_node(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        node_id: &str,
        expected_hash: Option<&str>,
        expected_revision: Option<&str>,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("delete_node", error),
        };
        let principal = opened.service.space().principal_id.clone();
        match leveler_mindspace::files::delete_node(
            &opened.service,
            node_id,
            expected_hash,
            expected_revision,
            &principal,
            chat_origin(session_id),
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("delete_node", &error),
        }
    }

    pub(crate) fn delete_directory(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        directory: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("delete_directory", error),
        };
        let principal = opened.service.space().principal_id.clone();
        match leveler_mindspace::files::delete_directory(
            &opened.service,
            directory,
            &principal,
            chat_origin(session_id),
        ) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("delete_directory", &error),
        }
    }

    pub(crate) fn restore_trash(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        trash_id: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("restore_trash", error),
        };
        let principal = opened.service.space().principal_id.clone();
        let _ = session_id;
        match leveler_mindspace::files::restore_trash(&opened.service, trash_id, &principal) {
            Ok(outcome) => file_outcome_action(outcome),
            Err(error) => projection::action_failed_error("restore_trash", &error),
        }
    }

    pub(crate) fn restore_revision(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        node_id: &str,
        revision_id: &str,
        expected_content_hash: &str,
        expected_revision_id: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("restore_revision", error),
        };
        let now = now_utc_rfc3339();
        let principal = opened.service.space().principal_id.clone();
        match restore_user_revision(
            &opened.service,
            node_id,
            revision_id,
            expected_content_hash,
            expected_revision_id,
            &principal,
            chat_origin(session_id),
            &now,
        ) {
            Ok(outcome) => user_outcome_action("restore_revision", outcome),
            Err(error) => projection::action_failed_error("restore_revision", &error),
        }
    }

    /// `/remember <content>` when MindSpace is the active backend. Creates a
    /// user note in the canonical Inbox through the same authority; never
    /// touches Legacy memory. Filename/title follow the effective language.
    pub(crate) fn remember_active(
        &self,
        session_id: Option<&str>,
        content: &str,
    ) -> UiMindSpaceActionResult {
        let body = content.trim();
        if body.is_empty() {
            return projection::action_failed("remember_note", "note is empty");
        }
        let opened = match self.open_service_for_space(None) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("remember_note", error),
        };
        let now = now_utc_rfc3339();
        let language = Language::resolve(self.config.snapshot().loaded.lang.as_deref());
        let (title, filename) = remember_title_and_filename(body, language, &now);
        let principal = opened.service.space().principal_id.clone();
        match create_user_note(
            &opened.service,
            UserNoteDraft {
                directory: None,
                filename: Some(filename),
                title,
                content: body.to_owned(),
            },
            &principal,
            session_id,
            &now,
        ) {
            Ok(outcome) => user_outcome_action("remember_note", outcome),
            Err(error) => projection::action_failed_error("remember_note", &error),
        }
    }

    pub(crate) fn decide_proposal(
        &self,
        requested_space: Option<&str>,
        proposal_id: &str,
        action: UiMindSpaceProposalAction,
        expected_content_hash: &str,
        reason: Option<&str>,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("proposal_decision", error),
        };
        let space_id = opened.service.space().space_id.clone();
        let current = match opened.service.state().get_proposal(&space_id, proposal_id) {
            Ok(Some(proposal)) if proposal.origin.actor != "user" => proposal,
            Ok(_) => {
                return projection::action_failed(
                    "proposal_decision",
                    format!("proposal {proposal_id} not found"),
                );
            }
            Err(error) => {
                return projection::action_failed_error("proposal_decision", &error);
            }
        };
        if current.content_hash != expected_content_hash {
            let mut result = projection::action_failed(
                "proposal_decision",
                format!("proposal {proposal_id} changed; re-read it before deciding"),
            );
            result.status = "conflicted".to_owned();
            result.conflict_kind = Some("stale_content_hash".to_owned());
            result.proposal_id = Some(proposal_id.to_owned());
            result.proposal_state = Some(current.state.as_str().to_owned());
            result.expected_hash = Some(expected_content_hash.to_owned());
            result.content_hash = Some(current.content_hash.clone());
            return result;
        }
        let decision = match action {
            UiMindSpaceProposalAction::Approve => DecisionAction::Approve,
            UiMindSpaceProposalAction::Reject => DecisionAction::Reject,
            UiMindSpaceProposalAction::Defer => DecisionAction::Defer,
            UiMindSpaceProposalAction::Resume => DecisionAction::Resume,
        };
        let now = now_utc_rfc3339();
        let principal = opened.service.space().principal_id.clone();
        match decide_proposal(
            opened.service.state(),
            &space_id,
            proposal_id,
            expected_content_hash,
            decision,
            &principal,
            reason,
            &now,
        ) {
            Ok(updated) => UiMindSpaceActionResult {
                action: "proposal_decision".to_owned(),
                status: "applied".to_owned(),
                ok: true,
                message: format!(
                    "Proposal {} is now {}.",
                    updated.proposal_id,
                    updated.state.as_str()
                ),
                proposal_id: Some(updated.proposal_id),
                proposal_state: Some(updated.state.as_str().to_owned()),
                content_hash: Some(updated.content_hash),
                ..UiMindSpaceActionResult::default()
            },
            Err(error) => {
                let mut result = projection::action_failed_error("proposal_decision", &error);
                result.proposal_id = Some(proposal_id.to_owned());
                result.proposal_state = opened
                    .service
                    .state()
                    .get_proposal(&space_id, proposal_id)
                    .ok()
                    .flatten()
                    .map(|proposal| proposal.state.as_str().to_owned());
                result
            }
        }
    }

    pub(crate) fn commit_proposal(
        &self,
        requested_space: Option<&str>,
        proposal_id: &str,
        expected_content_hash: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("proposal_commit", error),
        };
        let space_id = opened.service.space().space_id.clone();
        let current = match opened.service.state().get_proposal(&space_id, proposal_id) {
            Ok(Some(proposal)) if proposal.origin.actor != "user" => proposal,
            Ok(_) => {
                return projection::action_failed(
                    "proposal_commit",
                    format!("proposal {proposal_id} not found"),
                );
            }
            Err(error) => {
                return projection::action_failed_error("proposal_commit", &error);
            }
        };
        if current.content_hash != expected_content_hash {
            let mut result = projection::action_failed(
                "proposal_commit",
                format!("proposal {proposal_id} changed; re-read it before committing"),
            );
            result.status = "conflicted".to_owned();
            result.conflict_kind = Some("stale_content_hash".to_owned());
            result.proposal_id = Some(proposal_id.to_owned());
            result.proposal_state = Some(current.state.as_str().to_owned());
            result.expected_hash = Some(expected_content_hash.to_owned());
            result.content_hash = Some(current.content_hash.clone());
            return result;
        }
        if current.state == ProposalState::Applied {
            return UiMindSpaceActionResult {
                action: "proposal_commit".to_owned(),
                status: "already_applied".to_owned(),
                ok: true,
                message: format!("Proposal {proposal_id} was already applied."),
                proposal_id: Some(proposal_id.to_owned()),
                proposal_state: Some("applied".to_owned()),
                content_hash: Some(current.content_hash),
                ..UiMindSpaceActionResult::default()
            };
        }
        if current.state != ProposalState::Approved {
            let mut result = projection::action_failed(
                "proposal_commit",
                format!("cannot commit proposal in state {}", current.state.as_str()),
            );
            result.status = "rejected".to_owned();
            result.proposal_id = Some(proposal_id.to_owned());
            result.proposal_state = Some(current.state.as_str().to_owned());
            return result;
        }
        match opened.service.commit_proposal(proposal_id) {
            Ok(CommitOutcome::Applied {
                proposal,
                revision_id,
            }) => {
                let node_id = proposal
                    .changes
                    .first()
                    .and_then(|change| change.target_node_id().map(str::to_owned));
                let path = proposal.changes.first().and_then(|change| match change {
                    leveler_mindspace::model::Change::WriteNode { path, .. } => Some(path.clone()),
                    _ => node_id.as_deref().and_then(|id| {
                        opened
                            .service
                            .state()
                            .get_node(&space_id, id)
                            .ok()
                            .flatten()
                            .map(|node| node.path)
                    }),
                });
                UiMindSpaceActionResult {
                    action: "proposal_commit".to_owned(),
                    status: "applied".to_owned(),
                    ok: true,
                    message: format!(
                        "Proposal {} applied as revision {}.",
                        proposal.proposal_id, revision_id
                    ),
                    node_id,
                    path,
                    revision_id: Some(revision_id),
                    proposal_id: Some(proposal.proposal_id),
                    proposal_state: Some(proposal.state.as_str().to_owned()),
                    content_hash: Some(proposal.content_hash),
                    ..UiMindSpaceActionResult::default()
                }
            }
            Ok(CommitOutcome::Conflicted {
                proposal,
                actual_hash,
            }) => UiMindSpaceActionResult {
                action: "proposal_commit".to_owned(),
                status: "conflicted".to_owned(),
                ok: false,
                message: proposal.last_error.clone().unwrap_or_else(|| {
                    "proposal commit conflicted with current content".to_owned()
                }),
                proposal_id: Some(proposal.proposal_id),
                proposal_state: Some(proposal.state.as_str().to_owned()),
                expected_hash: Some(expected_content_hash.to_owned()),
                content_hash: actual_hash,
                conflict_kind: Some("base_changed".to_owned()),
                reason: proposal.last_error,
                ..UiMindSpaceActionResult::default()
            },
            Ok(CommitOutcome::AlreadyApplied { proposal }) => UiMindSpaceActionResult {
                action: "proposal_commit".to_owned(),
                status: "already_applied".to_owned(),
                ok: true,
                message: format!("Proposal {} was already applied.", proposal.proposal_id),
                proposal_id: Some(proposal.proposal_id),
                proposal_state: Some(proposal.state.as_str().to_owned()),
                content_hash: Some(proposal.content_hash),
                ..UiMindSpaceActionResult::default()
            },
            Err(error) => {
                let mut result = projection::action_failed_error("proposal_commit", &error);
                result.proposal_id = Some(proposal_id.to_owned());
                result.proposal_state = opened
                    .service
                    .state()
                    .get_proposal(&space_id, proposal_id)
                    .ok()
                    .flatten()
                    .map(|proposal| proposal.state.as_str().to_owned());
                result
            }
        }
    }

    pub(crate) fn decide_issue(
        &self,
        requested_space: Option<&str>,
        issue_id: &str,
        issue_revision: u64,
        action: UiMindSpaceIssueAction,
        reason: Option<&str>,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("issue_action", error),
        };
        let space_id = opened.service.space().space_id.clone();
        let principal = opened.service.space().principal_id.clone();
        let now = now_utc_rfc3339();
        let action = match action {
            UiMindSpaceIssueAction::Resolve => IssueUserAction::Resolve,
            UiMindSpaceIssueAction::Defer => IssueUserAction::Defer,
            UiMindSpaceIssueAction::Ignore => IssueUserAction::Ignore,
            UiMindSpaceIssueAction::Reopen => IssueUserAction::Reopen,
        };
        match opened.service.state().decide_knowledge_issue(
            &space_id,
            issue_id,
            issue_revision,
            action,
            &principal,
            reason,
            &now,
        ) {
            Ok(updated) => UiMindSpaceActionResult {
                action: "issue_action".to_owned(),
                status: "applied".to_owned(),
                ok: true,
                message: format!(
                    "Attention item {} is now {}.",
                    updated.issue_id,
                    updated.status.as_str()
                ),
                issue_id: Some(updated.issue_id),
                issue_status: Some(updated.status.as_str().to_owned()),
                ..UiMindSpaceActionResult::default()
            },
            Err(error) => {
                let mut result = projection::action_failed_error("issue_action", &error);
                result.issue_id = Some(issue_id.to_owned());
                result.issue_status = opened
                    .service
                    .state()
                    .get_knowledge_issue(&space_id, issue_id)
                    .ok()
                    .flatten()
                    .map(|issue| issue.status.as_str().to_owned());
                result
            }
        }
    }

    pub(crate) fn set_auto_commit(
        &self,
        requested_space: Option<&str>,
        enabled: bool,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("auto_commit_setting", error),
        };
        let principal = opened.service.space().principal_id.clone();
        let now = now_utc_rfc3339();
        if let Err(error) = opened
            .service
            .set_auto_commit_low_auto(enabled, &principal, &now)
        {
            return projection::action_failed_error("auto_commit_setting", &error);
        }
        let mut auto_committed = 0u32;
        let mut message = if enabled {
            "Low-risk Inbox auto-commit enabled.".to_owned()
        } else {
            "Low-risk Inbox auto-commit disabled.".to_owned()
        };
        if enabled {
            match opened.service.auto_commit_low_auto(16, &now) {
                Ok(report) => {
                    auto_committed = report.applied.len() as u32;
                    if !report.conflicted.is_empty() || !report.failed.is_empty() {
                        message.push_str(&format!(
                            " Auto-commit pass: {} applied, {} conflicted, {} failed.",
                            report.applied.len(),
                            report.conflicted.len(),
                            report.failed.len()
                        ));
                    }
                }
                Err(error) => {
                    message.push_str(&format!(" Auto-commit pass failed: {error}"));
                }
            }
        }
        UiMindSpaceActionResult {
            action: "auto_commit_setting".to_owned(),
            status: "applied".to_owned(),
            ok: true,
            message,
            auto_commit_low_auto: Some(enabled),
            auto_committed: Some(auto_committed),
            ..UiMindSpaceActionResult::default()
        }
    }

    pub(crate) fn apply_layout_migration(
        &self,
        requested_space: Option<&str>,
        expected_plan_hash: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("migrate_layout", error),
        };
        let plan = match projection::migration_plan(&opened.service) {
            Ok(plan) => plan,
            Err(error) => return projection::action_failed("migrate_layout", error),
        };
        if plan.plan_hash != expected_plan_hash {
            let mut result = projection::action_failed(
                "migrate_layout",
                "layout plan changed; preview it again",
            );
            result.status = "conflicted".to_owned();
            result.conflict_kind = Some("stale_plan_hash".to_owned());
            return result;
        }
        if !plan.safe_to_apply {
            let mut result = projection::action_failed(
                "migrate_layout",
                "layout migration is blocked by pending conflicts or proposals",
            );
            result.status = "rejected".to_owned();
            result.conflict_kind = Some("migration_blocked".to_owned());
            return result;
        }
        match leveler_mindspace::migrate_layout(&opened.service, true) {
            Ok(outcome) => {
                let view = projection::migration_result_view(outcome);
                let applied = view.applied;
                UiMindSpaceActionResult {
                    action: "migrate_layout".to_owned(),
                    status: if applied { "applied" } else { "unchanged" }.to_owned(),
                    ok: true,
                    message: if applied {
                        "Vault layout migration applied.".to_owned()
                    } else {
                        "Vault layout needed no migration.".to_owned()
                    },
                    migration: Some(UiMindSpaceMigrationResult { ..view }),
                    ..UiMindSpaceActionResult::default()
                }
            }
            Err(error) => projection::action_failed_error("migrate_layout", &error),
        }
    }
}

pub(crate) fn user_outcome_action(
    action: &str,
    outcome: UserNoteOutcome,
) -> UiMindSpaceActionResult {
    let ok = !outcome.is_conflicted();
    let message = match outcome.status.as_str() {
        "applied" => match action {
            "restore_revision" => "Revision restored as a new revert revision.".to_owned(),
            "update_note" => "Note saved as a new revision.".to_owned(),
            _ => "Note created.".to_owned(),
        },
        "unchanged" => "Content is unchanged.".to_owned(),
        _ => outcome
            .reason
            .clone()
            .unwrap_or_else(|| "Edit conflicted with current content.".to_owned()),
    };
    let conflict_kind = outcome
        .is_conflicted()
        .then(|| "user_note_conflict".to_owned());
    UiMindSpaceActionResult {
        action: action.to_owned(),
        status: outcome.status.clone(),
        ok,
        message,
        node_id: outcome.node_id,
        path: Some(outcome.path),
        revision_id: outcome.revision_id,
        content_hash: outcome.content_hash,
        content: outcome.content.clone(),
        expected_hash: outcome.expected_hash,
        expected_revision_id: outcome.expected_revision_id,
        actual_revision_id: outcome.actual_revision_id,
        current_content: outcome.content,
        conflict_kind,
        reason: outcome.reason,
        ..UiMindSpaceActionResult::default()
    }
}

/// Begin a controlled reassessment attempt: persist the `reassessing` state
/// and return the attempt's operation id. The async worker calls the shared
/// Organizer pipeline with the issue's durable observations.
pub(crate) fn begin_issue_reassessment(
    runtime: &MindSpaceRuntime,
    requested_space: Option<&str>,
    issue_id: &str,
    issue_revision: u64,
) -> Result<(KnowledgeIssue, String), String> {
    let opened = runtime.open_service_for_space(requested_space)?;
    let space_id = opened.service.space().space_id.clone();
    let principal = opened.service.space().principal_id.clone();
    let now = now_utc_rfc3339();
    let updated = opened
        .service
        .state()
        .begin_issue_reassessment(
            &space_id,
            issue_id,
            Some(issue_revision),
            None,
            &principal,
            &now,
        )
        .map_err(|error| error.to_string())?;
    let operation_id = updated
        .reassessment_operation_id
        .clone()
        .ok_or_else(|| "reassessment operation id was not recorded".to_owned())?;
    Ok((updated, operation_id))
}

pub(crate) fn begin_proposal_reassessment(
    runtime: &MindSpaceRuntime,
    requested_space: Option<&str>,
    proposal_id: &str,
    expected_content_hash: &str,
) -> Result<(leveler_mindspace::model::Proposal, String), String> {
    let opened = runtime.open_service_for_space(requested_space)?;
    let space_id = opened.service.space().space_id.clone();
    let proposal = opened
        .service
        .state()
        .get_proposal(&space_id, proposal_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("proposal {proposal_id} not found"))?;
    if proposal.origin.actor == "user" {
        return Err(format!("proposal {proposal_id} not found"));
    }
    if proposal.content_hash != expected_content_hash {
        return Err(format!(
            "proposal {proposal_id} changed; re-read it before reassessing"
        ));
    }
    if !matches!(
        proposal.state,
        ProposalState::Conflicted | ProposalState::Rejected
    ) {
        return Err(format!(
            "proposal {proposal_id} is {}, not a conflicted proposal",
            proposal.state.as_str()
        ));
    }
    let seed = format!("{proposal_id}\0{expected_content_hash}");
    let operation_id =
        leveler_mindspace::ids::deterministic_id("op", "mkp-proposal-reassess-v1", seed.as_bytes())
            .map_err(|error| error.to_string())?;
    Ok((proposal, operation_id))
}

pub(crate) fn proposal_reassessment_accepted(
    proposal: &leveler_mindspace::model::Proposal,
) -> UiMindSpaceActionResult {
    UiMindSpaceActionResult {
        action: "proposal_reassess".to_owned(),
        status: "accepted".to_owned(),
        ok: true,
        message: format!(
            "Reassessment of conflicted proposal {} started; results arrive asynchronously.",
            proposal.proposal_id
        ),
        proposal_id: Some(proposal.proposal_id.clone()),
        proposal_state: Some(proposal.state.as_str().to_owned()),
        ..UiMindSpaceActionResult::default()
    }
}

pub(crate) fn proposal_reassessment_result(
    proposal_id: &str,
    new_proposal_ids: &[String],
    error: Option<&str>,
) -> UiMindSpaceActionResult {
    match error {
        Some(error) => UiMindSpaceActionResult {
            action: "proposal_reassess".to_owned(),
            status: "failed".to_owned(),
            ok: false,
            message: format!("Proposal reassessment failed: {error}"),
            proposal_id: Some(proposal_id.to_owned()),
            reason: Some(error.to_owned()),
            ..UiMindSpaceActionResult::default()
        },
        None => UiMindSpaceActionResult {
            action: "proposal_reassess".to_owned(),
            status: "applied".to_owned(),
            ok: true,
            message: if new_proposal_ids.is_empty() {
                format!(
                    "Reassessment of {proposal_id} settled with no new proposals; the conflicted proposal remains."
                )
            } else {
                format!(
                    "Reassessment of {proposal_id} created {} controlled proposal(s).",
                    new_proposal_ids.len()
                )
            },
            proposal_id: new_proposal_ids
                .first()
                .cloned()
                .or_else(|| Some(proposal_id.to_owned())),
            ..UiMindSpaceActionResult::default()
        },
    }
}

pub(crate) fn issue_reassessment_accepted(issue: &KnowledgeIssue) -> UiMindSpaceActionResult {
    UiMindSpaceActionResult {
        action: "issue_reassess".to_owned(),
        status: "accepted".to_owned(),
        ok: true,
        message: format!(
            "Reassessment of {} started; results arrive asynchronously.",
            issue.issue_id
        ),
        issue_id: Some(issue.issue_id.clone()),
        issue_status: Some(issue.status.as_str().to_owned()),
        ..UiMindSpaceActionResult::default()
    }
}

pub(crate) fn issue_reassessment_result(
    issue_id: &str,
    issue_status: IssueStatus,
    proposals: &[String],
    error: Option<&str>,
) -> UiMindSpaceActionResult {
    match error {
        Some(error) => UiMindSpaceActionResult {
            action: "issue_reassess".to_owned(),
            status: "failed".to_owned(),
            ok: false,
            message: format!("Reassessment failed: {error}"),
            issue_id: Some(issue_id.to_owned()),
            issue_status: Some(issue_status.as_str().to_owned()),
            reason: Some(error.to_owned()),
            ..UiMindSpaceActionResult::default()
        },
        None => UiMindSpaceActionResult {
            action: "issue_reassess".to_owned(),
            status: "applied".to_owned(),
            ok: true,
            message: if proposals.is_empty() {
                format!("Reassessment of {issue_id} settled with no new proposals.")
            } else {
                format!(
                    "Reassessment of {issue_id} created {} proposal(s).",
                    proposals.len()
                )
            },
            issue_id: Some(issue_id.to_owned()),
            issue_status: Some(issue_status.as_str().to_owned()),
            proposal_id: proposals.first().cloned(),
            ..UiMindSpaceActionResult::default()
        },
    }
}

pub(crate) fn remember_title_and_filename(
    body: &str,
    language: Language,
    now_rfc3339: &str,
) -> (String, String) {
    let first_line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Remembered");
    let title = first_line
        .trim_start_matches(|character: char| {
            matches!(character, '#' | '>' | '-' | '*' | ' ' | '\t')
        })
        .trim();
    let mut title: String = if title.is_empty() {
        "Remembered".to_owned()
    } else {
        title.chars().take(60).collect()
    };
    if title.chars().all(|character| character.is_whitespace()) {
        title = "Remembered".to_owned();
    }
    let sanitized = sanitize_filename_text(&title);
    let has_han = sanitized.chars().any(is_han);
    let has_latin = sanitized
        .chars()
        .any(|character| character.is_ascii_alphabetic());
    let stamp = now_rfc3339
        .chars()
        .filter(|character| character.is_ascii_digit())
        .take(14)
        .collect::<String>();
    let fallback = match language {
        Language::Zh => format!("记忆-{stamp}"),
        Language::En => format!("remember-{stamp}"),
    };
    let stem = match language {
        Language::Zh if has_han => sanitized,
        Language::En if has_latin && !has_han => sanitized,
        _ => fallback,
    };
    (title, stem)
}

fn sanitize_filename_text(text: &str) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for character in text.chars() {
        let illegal = character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '.'
            );
        if illegal || character.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(character);
            last_space = false;
        }
    }
    let trimmed = out
        .trim_matches([' ', '.'])
        .chars()
        .take(60)
        .collect::<String>();
    if trimmed.is_empty() {
        "note".to_owned()
    } else {
        trimmed
    }
}

fn is_han(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn file_outcome_action(
    outcome: leveler_mindspace::files::FileOperationOutcome,
) -> UiMindSpaceActionResult {
    let ok = !matches!(outcome.status.as_str(), "conflicted" | "failed");
    let message = match outcome.status.as_str() {
        "applied" => match outcome.action.as_str() {
            "create_directory" => "Directory created.".to_owned(),
            "rename_node" => "Note renamed.".to_owned(),
            "move_node" => "Note moved.".to_owned(),
            "rename_directory" => "Directory renamed and links migrated.".to_owned(),
            "move_directory" => "Directory moved and links migrated.".to_owned(),
            "delete_node" | "delete_directory" => "Moved to Vault trash.".to_owned(),
            "restore_trash" => "Restored from Vault trash.".to_owned(),
            _ => "Applied.".to_owned(),
        },
        "unchanged" => "No change was needed.".to_owned(),
        _ => outcome
            .reason
            .clone()
            .unwrap_or_else(|| "Operation could not be applied.".to_owned()),
    };
    let conflict_kind =
        (outcome.status == "conflicted").then(|| "file_operation_conflict".to_owned());
    UiMindSpaceActionResult {
        action: outcome.action,
        status: outcome.status.clone(),
        ok,
        message,
        node_id: outcome.node_id,
        path: outcome.path,
        revision_id: outcome.revision_id,
        content_hash: outcome.content_hash,
        expected_hash: outcome.expected_hash,
        expected_revision_id: outcome.expected_revision_id,
        actual_revision_id: outcome.actual_revision_id,
        conflict_kind,
        reason: outcome.reason,
        warnings: Vec::new(),
        affected_paths: outcome.affected_paths,
        trash_id: outcome.trash_id,
        ..UiMindSpaceActionResult::default()
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn independent_notes_do_not_record_the_event_channel_as_a_chat() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let layout = leveler_project::Layout::from_parts(
            root.join("repo"),
            root.join("configs"),
            root.join("runtime"),
        );
        std::fs::create_dir_all(root.join("repo")).unwrap();
        let app = crate::Application::assemble_for_home(layout).unwrap();
        let runtime = app.mindspace();
        let id = runtime
            .configure_space(
                true,
                "Personal",
                root.join("notes").to_str().unwrap(),
                root.join("state").to_str().unwrap(),
            )
            .await
            .unwrap();
        for (origin, title) in [
            (
                leveler_client_protocol::mindspace::WORKSPACE_CHANNEL,
                "Independent",
            ),
            ("chat-1", "Chat"),
        ] {
            let result = runtime.create_note(None, origin, None, None, title.into(), "body".into());
            assert!(result.ok, "{result:?}");
        }
        let service = runtime.open_service_for_space(None).unwrap().service;
        let proposals = service.state().list_proposals(&id, None).unwrap();
        assert_eq!(proposals.len(), 2);
        assert!(proposals.iter().any(|p| p.origin.session_id.is_none()));
        assert!(
            proposals
                .iter()
                .any(|p| p.origin.session_id.as_deref() == Some("chat-1"))
        );
        runtime.shutdown_workers().await;
    }
}
