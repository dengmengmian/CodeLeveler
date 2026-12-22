//! Controlled re-evaluation of a persisted defer/conflict attention item.
//!
//! Reuses the same Organizer prompt/schema, quality gates and proposal commit
//! authority as Dream. It never writes the Vault directly, creates no second
//! approval state machine, and ties durable evidence to the persisted archived
//! Observation rows instead of a finished Dream worker's memory.

use std::sync::Arc;

use leveler_core::SessionId;
use leveler_mindspace::model::now_utc_rfc3339;
use leveler_mindspace::state::{IssueStatus, KnowledgeIssue};
use tokio_util::sync::CancellationToken;

use crate::Application;
use crate::language::Language;
use crate::mindspace::dream::{self, ClaimedObservationInfo};
use crate::mindspace::organizer;
use crate::mindspace::r3;

pub(crate) async fn run_issue_reassessment(
    app: Arc<Application>,
    session_id: SessionId,
    requested_space: Option<String>,
    issue_id: String,
    operation_id: String,
) -> (
    IssueStatus,
    Vec<String>,
    Option<String>,
) {
    match run_inner(
        app.clone(),
        session_id,
        requested_space.clone(),
        issue_id.clone(),
        operation_id.clone(),
    )
    .await
    {
        Ok((status, proposals)) => (status, proposals, None),
        Err(error) => {
            let status = fail_issue(
                &app,
                requested_space.as_deref(),
                &issue_id,
                &error,
            )
            .await;
            (status, Vec::new(), Some(error))
        }
    }
}

async fn fail_issue(
    app: &Arc<Application>,
    requested_space: Option<&str>,
    issue_id: &str,
    error: &str,
) -> IssueStatus {
    let app = app.clone();
    let requested_space = requested_space.map(str::to_owned);
    let issue_id = issue_id.to_owned();
    let error = error.to_owned();
    tokio::task::spawn_blocking(move || {
        let opened = match app.mindspace().open_service_for_space(requested_space.as_deref()) {
            Ok(opened) => opened,
            Err(_) => return IssueStatus::Open,
        };
        let space_id = opened.service.space().space_id.clone();
        let now = now_utc_rfc3339();
        opened
            .service
            .state()
            .fail_issue_reassessment(&space_id, &issue_id, &error, &now)
            .map(|issue| issue.status)
            .unwrap_or(IssueStatus::Open)
    })
    .await
    .unwrap_or(IssueStatus::Open)
}

struct ActiveAttempt {
    claimed: Vec<ClaimedObservationInfo>,
    existing_proposals: Vec<String>,
    issue: KnowledgeIssue,
    language: Language,
}

fn deterministic_proposal_operation(operation_id: &str, index: usize) -> Option<String> {
    let seed = format!("{operation_id}:{index}");
    leveler_mindspace::ids::deterministic_id(
        "op",
        "mkp-dream-proposal-op-v1",
        seed.as_bytes(),
    )
    .ok()
}

async fn run_inner(
    app: Arc<Application>,
    session_id: SessionId,
    requested_space: Option<String>,
    issue_id: String,
    operation_id: String,
) -> Result<(IssueStatus, Vec<String>), String> {
    // 1. Read the persisted attempt/evidence outside the async provider call.
    let prepared = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let issue_id = issue_id.clone();
        let operation_id = operation_id.clone();
        let session_id = session_id.clone();
        tokio::task::spawn_blocking(move || -> Result<ActiveAttempt, String> {
            let opened = app.mindspace().open_service_for_space(requested_space.as_deref())?;
            let space_id = opened.service.space().space_id.clone();
            let issue = opened
                .service
                .state()
                .get_knowledge_issue(&space_id, &issue_id)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("knowledge issue {issue_id} not found"))?;
            if issue.status != IssueStatus::Reassessing
                || issue.reassessment_operation_id.as_deref() != Some(operation_id.as_str())
            {
                return Err(format!(
                    "knowledge issue {issue_id} has no active reassessment {operation_id}"
                ));
            }
            let mut existing_proposals = Vec::new();
            for index in 0..24usize {
                let Some(op) = deterministic_proposal_operation(&operation_id, index) else {
                    continue;
                };
                if let Some(proposal) = opened
                    .service
                    .state()
                    .find_proposal_by_operation(&space_id, &op)
                    .map_err(|error| error.to_string())?
                {
                    existing_proposals.push(proposal.proposal_id);
                }
            }
            let mut claimed = Vec::new();
            for observation_id in &issue.observation_ids {
                let Some(observation) = opened
                    .service
                    .state()
                    .get_observation(&space_id, observation_id)
                    .map_err(|error| error.to_string())?
                else {
                    continue;
                };
                if matches!(
                    observation.status,
                    leveler_mindspace::model::ObservationStatus::Forgotten
                        | leveler_mindspace::model::ObservationStatus::Rejected
                ) {
                    continue;
                }
                claimed.push(ClaimedObservationInfo {
                    relative_path: format!("reassessment/{observation_id}"),
                    source_id: observation.source_id.clone(),
                    observation,
                });
            }
            if claimed.is_empty() {
                return Err("issue has no usable persisted evidence observations".to_owned());
            }
            let language = Language::resolve(
                app.config_manager().snapshot().loaded.lang.as_deref(),
            );
            let _ = session_id;
            Ok(ActiveAttempt {
                claimed,
                existing_proposals,
                issue,
                language,
            })
        })
        .await
        .map_err(|error| format!("reassessment preparation task failed: {error}"))?
    }?;

    // A crash after proposal creation but before issue settlement resumes
    // deterministically without asking the model again.
    if !prepared.existing_proposals.is_empty() {
        let proposals = prepared.existing_proposals.clone();
        let status = finish_issue(
            &app,
            requested_space.as_deref(),
            &issue_id,
            IssueStatus::Open,
            None,
            &serde_json::json!({
                "proposal_ids": proposals,
                "resumed": true,
            }),
        )
        .await?;
        return Ok((status, proposals));
    }

    let db = app
        .open_database()
        .await
        .map_err(|error| format!("reassessment database unavailable: {error}"))?;
    let model = app
        .mindspace()
        .default_model_for_scheduler(&db)
        .await
        .map_err(|error| format!("no model is available for reassessment: {error}"))?;

    // 2. Same Organizer payload/gates as Dream, built from durable evidence.
    let payload = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let session_id = session_id.clone();
        let claimed = prepared.claimed.clone();
        let language = prepared.language;
        tokio::task::spawn_blocking(move || -> Result<String, String> {
            let opened = app.mindspace().open_service_for_space(requested_space.as_deref())?;
            organizer::build_payload(&opened.service, &session_id, &claimed, language)
        })
        .await
        .map_err(|error| format!("reassessment payload task failed: {error}"))??
    };

    let registry = app.config_manager().snapshot().registry.clone();
    let cancel = CancellationToken::new();
    let raw = dream::request_plan(&registry, &model, &db, &session_id, &payload, &cancel).await?;

    // 3. Normalize and apply through the existing Dream/proposal authority.
    let now = now_utc_rfc3339();
    let outcome = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let session_id = session_id.clone();
        let model = model.clone();
        let operation_id = operation_id.clone();
        let claimed = prepared.claimed.clone();
        let language = prepared.language;
        let now = now.clone();
        tokio::task::spawn_blocking(move || -> Result<(IssueStatus, Vec<String>, Option<String>, serde_json::Value), String> {
            let opened = app.mindspace().open_service_for_space(requested_space.as_deref())?;
            let space_id = opened.service.space().space_id.clone();
            let plan = organizer::normalize_plan(
                &opened.service,
                &operation_id,
                &session_id,
                &model,
                raw,
                &claimed,
                language,
                &now,
            )?;
            let applied = dream::apply_stored_plan_with_override(&opened.service, &plan, &now, true)?;
            let summary = dream::plan_summary(&plan);
            let assessment_reason = plan
                .assessments
                .iter()
                .rev()
                .find(|assessment| matches!(assessment.decision.as_str(), "defer" | "conflict"))
                .and_then(|assessment| assessment.reason.clone());
            let has_assessment = plan
                .assessments
                .iter()
                .any(|assessment| matches!(assessment.decision.as_str(), "defer" | "conflict"));
            let (status, reason) = if !applied.proposal_ids.is_empty() {
                (IssueStatus::Open, None)
            } else if has_assessment {
                (IssueStatus::Open, assessment_reason)
            } else {
                (
                    IssueStatus::Resolved,
                    Some("reassessment found no action needed".to_owned()),
                )
            };
            let detail = serde_json::json!({
                "proposal_ids": applied.proposal_ids,
                "operation_id": operation_id,
                "plan": summary,
                "resumed": false,
            });
            let updated = opened
                .service
                .state()
                .finish_issue_reassessment(
                    &space_id,
                    &issue_id,
                    status,
                    reason.as_deref(),
                    detail,
                    "dream",
                    &now,
                )
                .map_err(|error| error.to_string())?;
            if opened.service.auto_commit_low_auto_enabled().unwrap_or(false)
                && let Err(error) = opened.service.auto_commit_low_auto(16, &now)
            {
                tracing::warn!(%error, "MindSpace reassessment low_auto policy pass failed");
            }
            Ok((updated.status, applied.proposal_ids, reason, summary))
        })
        .await
        .map_err(|error| format!("reassessment apply task failed: {error}"))?
    }?;
    let _ = prepared.issue;
    Ok((outcome.0, outcome.1))
}

async fn finish_issue(
    app: &Arc<Application>,
    requested_space: Option<&str>,
    issue_id: &str,
    status: IssueStatus,
    reason: Option<String>,
    detail: &serde_json::Value,
) -> Result<IssueStatus, String> {
    let app = app.clone();
    let requested_space = requested_space.map(str::to_owned);
    let issue_id = issue_id.to_owned();
    let detail = detail.clone();
    let now = now_utc_rfc3339();
    tokio::task::spawn_blocking(move || -> Result<IssueStatus, String> {
        let opened = app.mindspace().open_service_for_space(requested_space.as_deref())?;
        let space_id = opened.service.space().space_id.clone();
        let updated = opened
            .service
            .state()
            .finish_issue_reassessment(
                &space_id,
                &issue_id,
                status,
                reason.as_deref(),
                detail,
                "dream",
                &now,
            )
            .map_err(|error| error.to_string())?;
        Ok(updated.status)
    })
    .await
    .map_err(|error| format!("reassessment settlement task failed: {error}"))?
}

/// Emit helper used by the interactive dispatcher.
pub(crate) fn reassessment_result_event(
    query_id: Option<leveler_core::CommandId>,
    issue_id: &str,
    status: IssueStatus,
    proposals: &[String],
    error: Option<&str>,
) -> leveler_client_protocol::RuntimeEvent {
    leveler_client_protocol::RuntimeEvent::MindSpaceIssueReassessmentFinished {
        query_id,
        issue_id: issue_id.to_owned(),
        result: Box::new(r3::issue_reassessment_result(
            issue_id,
            status,
            proposals,
            error,
        )),
    }
}

pub(crate) async fn run_proposal_reassessment(
    app: Arc<Application>,
    session_id: SessionId,
    requested_space: Option<String>,
    proposal_id: String,
    expected_content_hash: String,
    operation_id: String,
) -> (Vec<String>, Option<String>) {
    match run_proposal_inner(
        app,
        session_id,
        requested_space,
        proposal_id,
        expected_content_hash,
        operation_id,
    )
    .await
    {
        Ok(ids) => (ids, None),
        Err(error) => (Vec::new(), Some(error)),
    }
}

async fn run_proposal_inner(
    app: Arc<Application>,
    session_id: SessionId,
    requested_space: Option<String>,
    proposal_id: String,
    expected_content_hash: String,
    operation_id: String,
) -> Result<Vec<String>, String> {
    struct Prepared {
        claimed: Vec<ClaimedObservationInfo>,
        existing_proposals: Vec<String>,
        language: Language,
        original_hash: String,
    }
    let prepared = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let proposal_id = proposal_id.clone();
        let operation_id = operation_id.clone();
        let expected_content_hash = expected_content_hash.clone();
        tokio::task::spawn_blocking(move || -> Result<Prepared, String> {
            let opened = app.mindspace().open_service_for_space(requested_space.as_deref())?;
            let space_id = opened.service.space().space_id.clone();
            let proposal = opened
                .service
                .state()
                .get_proposal(&space_id, &proposal_id)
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
                leveler_mindspace::model::ProposalState::Conflicted
                    | leveler_mindspace::model::ProposalState::Rejected
            ) {
                return Err(format!(
                    "proposal {proposal_id} is {} and is not reassessable",
                    proposal.state.as_str()
                ));
            }
            let mut existing_proposals = Vec::new();
            for index in 0..24usize {
                let seed = format!("{operation_id}:{index}");
                let Ok(op) = leveler_mindspace::ids::deterministic_id(
                    "op",
                    "mkp-dream-proposal-op-v1",
                    seed.as_bytes(),
                ) else {
                    continue;
                };
                if let Some(existing) = opened
                    .service
                    .state()
                    .find_proposal_by_operation(&space_id, &op)
                    .map_err(|error| error.to_string())?
                {
                    existing_proposals.push(existing.proposal_id);
                }
            }
            let mut claimed = Vec::new();
            for observation_id in &proposal.evidence_observation_ids {
                let Some(observation) = opened
                    .service
                    .state()
                    .get_observation(&space_id, observation_id)
                    .map_err(|error| error.to_string())?
                else {
                    continue;
                };
                if matches!(
                    observation.status,
                    leveler_mindspace::model::ObservationStatus::Forgotten
                        | leveler_mindspace::model::ObservationStatus::Rejected
                ) {
                    continue;
                }
                claimed.push(ClaimedObservationInfo {
                    relative_path: format!("reassessment/{observation_id}"),
                    source_id: observation.source_id.clone(),
                    observation,
                });
            }
            if claimed.is_empty() {
                return Err("proposal has no usable persisted evidence observations".to_owned());
            }
            let language =
                Language::resolve(app.config_manager().snapshot().loaded.lang.as_deref());
            Ok(Prepared {
                claimed,
                existing_proposals,
                language,
                original_hash: proposal.content_hash,
            })
        })
        .await
        .map_err(|error| format!("proposal reassessment preparation task failed: {error}"))?
    }?;

    if !prepared.existing_proposals.is_empty() {
        let ids = prepared.existing_proposals.clone();
        reject_superseded(
            &app,
            requested_space.as_deref(),
            &proposal_id,
            &prepared.original_hash,
            &ids,
        )
        .await;
        return Ok(ids);
    }

    let db = app
        .open_database()
        .await
        .map_err(|error| format!("reassessment database unavailable: {error}"))?;
    let model = app
        .mindspace()
        .default_model_for_scheduler(&db)
        .await
        .map_err(|error| format!("no model is available for reassessment: {error}"))?;
    let payload = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let session_id = session_id.clone();
        let claimed = prepared.claimed.clone();
        let language = prepared.language;
        tokio::task::spawn_blocking(move || -> Result<String, String> {
            let opened = app
                .mindspace()
                .open_service_for_space(requested_space.as_deref())?;
            organizer::build_payload(&opened.service, &session_id, &claimed, language)
        })
        .await
        .map_err(|error| format!("reassessment payload task failed: {error}"))??
    };
    let registry = app.config_manager().snapshot().registry.clone();
    let cancel = CancellationToken::new();
    let raw = dream::request_plan(&registry, &model, &db, &session_id, &payload, &cancel).await?;
    let now = now_utc_rfc3339();
    let ids = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let session_id = session_id.clone();
        let model = model.clone();
        let operation_id = operation_id.clone();
        let claimed = prepared.claimed.clone();
        let language = prepared.language;
        let now = now.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
            let opened = app
                .mindspace()
                .open_service_for_space(requested_space.as_deref())?;
            let plan = organizer::normalize_plan(
                &opened.service,
                &operation_id,
                &session_id,
                &model,
                raw,
                &claimed,
                language,
                &now,
            )?;
            let applied = dream::apply_stored_plan_with_override(
                &opened.service,
                &plan,
                &now,
                true,
            )?;
            if opened.service.auto_commit_low_auto_enabled().unwrap_or(false)
                && !applied.proposal_ids.is_empty()
                && let Err(error) = opened.service.auto_commit_low_auto(16, &now)
            {
                tracing::warn!(%error, "MindSpace proposal reassessment low_auto policy failed");
            }
            Ok(applied.proposal_ids)
        })
        .await
        .map_err(|error| format!("reassessment apply task failed: {error}"))??
    };
    reject_superseded(
        &app,
        requested_space.as_deref(),
        &proposal_id,
        &prepared.original_hash,
        &ids,
    )
    .await;
    Ok(ids)
}

async fn reject_superseded(
    app: &Arc<Application>,
    requested_space: Option<&str>,
    proposal_id: &str,
    original_hash: &str,
    new_proposal_ids: &[String],
) {
    if new_proposal_ids.is_empty() {
        return;
    }
    let app = app.clone();
    let requested_space = requested_space.map(str::to_owned);
    let proposal_id = proposal_id.to_owned();
    let original_hash = original_hash.to_owned();
    let now = now_utc_rfc3339();
    let _ = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let opened = app
            .mindspace()
            .open_service_for_space(requested_space.as_deref())?;
        let space_id = opened.service.space().space_id.clone();
        let principal = opened.service.space().principal_id.clone();
        let current = opened
            .service
            .state()
            .get_proposal(&space_id, &proposal_id)
            .map_err(|error| error.to_string())?;
        if current
            .as_ref()
            .is_some_and(|proposal| {
                proposal.state == leveler_mindspace::model::ProposalState::Conflicted
            })
        {
            let _ = leveler_mindspace::proposal::decide_proposal(
                opened.service.state(),
                &space_id,
                &proposal_id,
                &original_hash,
                leveler_mindspace::model::DecisionAction::Reject,
                &principal,
                Some("superseded by user-requested reassessment"),
                &now,
            );
        }
        Ok(())
    })
    .await;
}

pub(crate) fn proposal_reassessment_result_event(
    query_id: Option<leveler_core::CommandId>,
    proposal_id: &str,
    proposals: &[String],
    error: Option<&str>,
) -> leveler_client_protocol::RuntimeEvent {
    leveler_client_protocol::RuntimeEvent::MindSpaceProposalReassessmentFinished {
        query_id,
        proposal_id: proposal_id.to_owned(),
        result: Box::new(crate::mindspace::r3::proposal_reassessment_result(
            proposal_id,
            proposals,
            error,
        )),
    }
}
