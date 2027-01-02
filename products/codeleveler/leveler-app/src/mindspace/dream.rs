//! MindSpace Dream: versioned Organizer plan -> durable external plan ->
//! Proposal state machine.
//!
//! Dream never writes a Vault file. The model returns organizer decisions via
//! the forced `record_mindspace_proposals` tool; `organizer` validates gates,
//! generates the single canonical path and produces deterministic drafts. This
//! module persists the normalized `StoredPlan` on the existing consolidation
//! claim before creating proposals through `MindSpaceService`/`StateStore`.

use std::collections::BTreeSet;
use std::time::Duration;

use leveler_core::SessionId;
use leveler_mindspace::MindSpaceService;
use leveler_mindspace::model::{
    BaseTarget, Change, Observation, ObservationStatus, ProposalKind, ProposalOrigin, ProposalRisk,
};
use leveler_mindspace::proposal::{ProposalDraft, create_proposal};
use leveler_mindspace::state::IssueKind as KnowledgeIssueKind;
use leveler_model::{
    ContentPart, FinishReason, ModelRef, ModelRequest, ModelRuntime, Role, ToolChoice,
    ToolDefinition,
};
use leveler_provider::ProviderRegistry;
use leveler_storage::{Database, ModelCallKind};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::mindspace::organizer::{self, RawOrganizerPlan};

pub(crate) const DREAM_TOOL_NAME: &str = "record_mindspace_proposals";
const DREAM_MAX_OUTPUT_TOKENS: u32 = 16 * 1024;
const DREAM_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DREAM_PLAN_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredPlan {
    pub schema_version: u32,
    pub operation_id: String,
    #[serde(default)]
    pub prompt_version: Option<String>,
    #[serde(default)]
    pub evolution_prompt_version: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub proposals: Vec<StoredProposal>,
    #[serde(default)]
    pub assessments: Vec<PlanAssessment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PlanAssessment {
    pub decision: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub observation_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredProposal {
    pub operation_id: String,
    pub kind: ProposalKind,
    pub risk: ProposalRisk,
    pub base_targets: Vec<BaseTarget>,
    pub changes: Vec<Change>,
    pub evidence_observation_ids: Vec<String>,
    pub source_ids: Vec<String>,
    pub actor: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ClaimedObservationInfo {
    pub relative_path: String,
    pub observation: Observation,
}

/// Ask the model for a structured organizer plan. Retries only schema/tool-call
/// rejections; transport failures propagate to the claim release path.
pub(crate) async fn request_plan(
    registry: &ProviderRegistry,
    route: &ModelRef,
    db: &Database,
    session_id: &SessionId,
    payload: &str,
    cancel: &CancellationToken,
) -> Result<RawOrganizerPlan, String> {
    request_plan_with_kind(
        registry,
        route,
        db,
        session_id,
        payload,
        cancel,
        ModelCallKind::MemoryDream,
    )
    .await
}

/// Asset-evidence Organizer run, including model-derived OCR/visual chunks:
/// recorded under its own ledger lane so visual-knowledge proposal cost is
/// separable from automatic Dream.
pub(crate) async fn request_asset_plan(
    registry: &ProviderRegistry,
    route: &ModelRef,
    db: &Database,
    session_id: &SessionId,
    payload: &str,
    cancel: &CancellationToken,
) -> Result<RawOrganizerPlan, String> {
    request_plan_with_kind(
        registry,
        route,
        db,
        session_id,
        payload,
        cancel,
        ModelCallKind::MindSpaceAssetProposal,
    )
    .await
}

async fn request_plan_with_kind(
    registry: &ProviderRegistry,
    route: &ModelRef,
    db: &Database,
    session_id: &SessionId,
    payload: &str,
    cancel: &CancellationToken,
    kind: ModelCallKind,
) -> Result<RawOrganizerPlan, String> {
    let mut last_error = String::new();
    for attempt in 1..=DREAM_PLAN_ATTEMPTS {
        match request_plan_once(registry, route, db, session_id, payload, cancel, kind).await {
            Ok(plan) => return Ok(plan),
            Err(error) => {
                last_error = error;
                if attempt < DREAM_PLAN_ATTEMPTS && !cancel.is_cancelled() {
                    tracing::warn!(
                        attempt,
                        error = %last_error,
                        "MindSpace Organizer plan rejected; retrying forced tool call"
                    );
                } else {
                    break;
                }
            }
        }
    }
    Err(last_error)
}

async fn request_plan_once(
    registry: &ProviderRegistry,
    route: &ModelRef,
    db: &Database,
    session_id: &SessionId,
    payload: &str,
    cancel: &CancellationToken,
    call_kind: ModelCallKind,
) -> Result<RawOrganizerPlan, String> {
    let mut request = ModelRequest::new(
        route.clone(),
        vec![
            leveler_model::Message::text(Role::System, organizer::system_prompt()),
            leveler_model::Message::text(Role::User, payload.to_owned()),
        ],
    );
    request.tools = vec![ToolDefinition {
        name: DREAM_TOOL_NAME.to_owned(),
        description: "Record structured MindSpace knowledge organization decisions for claimed observations (knowledge-organizer-v1).".to_owned(),
        input_schema: organizer::tool_schema(),
    }];
    request.tool_choice = if registry.supports_forced_tool_choice(route) {
        ToolChoice::Tool(DREAM_TOOL_NAME.to_owned())
    } else {
        ToolChoice::Auto
    };
    let profile = registry
        .profile(route)
        .await
        .map_err(|error| format!("could not resolve model limits for {route}: {error}"))?;
    crate::clamp_auxiliary_request_budget(&profile, &mut request, DREAM_MAX_OUTPUT_TOKENS)?;
    request.temperature = Some(0.0);
    request.thinking_disabled = registry.thinking_off_mode(route).is_some();
    let estimated_input = crate::observability::estimate_request_tokens(&request);
    let request_id = request.request_id.clone();
    let started = std::time::Instant::now();
    let mut cancelled = false;
    let outcome = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            cancelled = true;
            Err(leveler_model::ModelError::cancelled())
        }
        result = tokio::time::timeout(DREAM_TIMEOUT, registry.generate(request, cancel.clone())) => match result {
            Ok(result) => result,
            Err(_) => Err(leveler_model::ModelError::new(
                leveler_model::ModelErrorKind::Timeout,
                format!(
                    "MindSpace Dream timed out after {} seconds",
                    DREAM_TIMEOUT.as_secs()
                ),
            )),
        },
    };
    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    crate::observability::record_auxiliary_call_in_registry(
        registry,
        db,
        session_id,
        call_kind,
        &route.provider,
        &route.model,
        None,
        request_id.as_str(),
        &outcome,
        latency_ms,
        None,
        Some(estimated_input),
    )
    .await
    .map_err(|error| format!("could not record the MindSpace Dream call: {error}"))?;
    if cancelled {
        return Err("MindSpace Dream cancelled".to_owned());
    }
    let response = outcome.map_err(|error| format!("MindSpace Dream model failed: {error}"))?;
    if response.finish_reason == FinishReason::Length {
        return Err("MindSpace Dream output was truncated".to_owned());
    }
    let arguments = response
        .message
        .content
        .iter()
        .find_map(|part| match part {
            ContentPart::ToolCall { call } if call.name == DREAM_TOOL_NAME => {
                Some(call.arguments.clone())
            }
            _ => None,
        })
        .ok_or_else(|| "MindSpace Dream model did not call the required tool".to_owned())?;
    serde_json::from_value::<RawOrganizerPlan>(arguments)
        .map_err(|error| format!("invalid MindSpace Organizer plan: {error}"))
}

#[derive(Debug, Default)]
pub(crate) struct ApplyOutcome {
    pub proposal_ids: Vec<String>,
    pub suppressed_skipped: usize,
}

/// Create every proposal in a stored plan through the shared R1 proposal
/// state machine. Repeating the call after a crash is idempotent because each
/// proposal carries a deterministic `origin.operation_id`.
#[cfg(test)]
pub(crate) fn apply_stored_plan(
    service: &MindSpaceService,
    plan: &StoredPlan,
    now: &str,
) -> Result<ApplyOutcome, String> {
    apply_stored_plan_with_override(service, plan, now, false)
}

/// Explicit user-initiated reassessment may override an earlier rejected
/// suppression for the same evidence; normal Dream never does.
pub(crate) fn apply_stored_plan_with_override(
    service: &MindSpaceService,
    plan: &StoredPlan,
    now: &str,
    user_override: bool,
) -> Result<ApplyOutcome, String> {
    let mut outcome = ApplyOutcome::default();
    for stored in &plan.proposals {
        let draft = ProposalDraft {
            kind: stored.kind,
            origin: ProposalOrigin {
                actor: stored.actor.clone(),
                operation_id: Some(stored.operation_id.clone()),
                session_id: stored.session_id.clone(),
                model: stored.model.clone(),
            },
            risk: stored.risk,
            base_targets: stored.base_targets.clone(),
            changes: stored.changes.clone(),
            evidence_observation_ids: stored.evidence_observation_ids.clone(),
            source_ids: stored.source_ids.clone(),
            supersedes: None,
        };
        match create_proposal(
            service.state(),
            &service.space().space_id,
            draft,
            now,
            user_override,
        ) {
            Ok(proposal) => {
                if !outcome.proposal_ids.contains(&proposal.proposal_id) {
                    outcome.proposal_ids.push(proposal.proposal_id);
                }
            }
            Err(leveler_mindspace::MindSpaceError::Suppressed(text)) => {
                outcome.suppressed_skipped += 1;
                tracing::info!(error = %text, "MindSpace Organizer skipped a suppressed proposal");
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(outcome)
}

/// Turn defer/conflict assessments in an applied plan into durable attention
/// items. `no_op` never becomes pending work. The archived Observation rows
/// stay the durable evidence references, so issues survive process restarts
/// without depending on the finished Dream worker.
pub(crate) fn record_plan_issues(
    service: &MindSpaceService,
    plan: &StoredPlan,
    now: &str,
) -> Result<usize, String> {
    let state = service.state();
    let space_id = service.space().space_id.clone();
    let mut recorded = 0usize;
    for assessment in &plan.assessments {
        let kind = match assessment.decision.as_str() {
            "defer" => KnowledgeIssueKind::Defer,
            "conflict" => KnowledgeIssueKind::Conflict,
            // no_op is a settled assessment, never human work.
            _ => continue,
        };
        if assessment.observation_ids.is_empty() {
            continue;
        }
        let mut source_ids = Vec::new();
        for observation_id in &assessment.observation_ids {
            if let Some(observation) = state
                .get_observation(&space_id, observation_id)
                .map_err(|error| error.to_string())?
                && let Some(source_id) = observation.source_id
                && !source_ids.contains(&source_id)
            {
                source_ids.push(source_id);
            }
        }
        let node_snapshot = match assessment.node_id.as_deref() {
            Some(node_id) => state
                .get_node(&space_id, node_id)
                .map_err(|error| error.to_string())?
                .map(|node| {
                    serde_json::json!({
                        "node_id": node.node_id,
                        "path": node.path,
                        "title": node.title,
                        "content_hash": node.content_hash,
                        "revision_id": node.current_revision_id,
                    })
                }),
            None => None,
        };
        let detail = serde_json::json!({
            "source": "organizer",
            "operation_id": plan.operation_id,
            "decision": assessment.decision,
            "node_snapshot": node_snapshot,
        });
        state
            .record_knowledge_issue(
                &space_id,
                kind,
                assessment.node_id.as_deref(),
                assessment.reason.as_deref(),
                &assessment.observation_ids,
                &source_ids,
                &plan.operation_id,
                Some(&detail),
                "organizer",
                now,
            )
            .map_err(|error| error.to_string())?;
        recorded += 1;
    }
    Ok(recorded)
}

/// Update claimed observations after the external plan is applied. Cited
/// observations of proposals become `proposed`; assessment-only observations
/// (no_op/defer/conflict) and uncited/suppressed ones are archived so they are
/// not claimed again as fresh evidence.
pub(crate) fn settle_observations(
    service: &MindSpaceService,
    claimed: &[ClaimedObservationInfo],
    proposal_cited: &BTreeSet<String>,
    assessment_cited: &BTreeSet<String>,
    batch_operation_id: &str,
    plan_empty_or_all_suppressed: bool,
) -> Result<(), String> {
    let _ = assessment_cited;
    for info in claimed {
        let Some(mut observation) = service
            .state()
            .get_observation(&service.space().space_id, &info.observation.observation_id)
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        if observation.status == ObservationStatus::Forgotten {
            continue;
        }
        if observation.status == ObservationStatus::Proposed {
            continue;
        }
        observation.status = if proposal_cited.contains(&observation.observation_id)
            && !plan_empty_or_all_suppressed
        {
            ObservationStatus::Proposed
        } else {
            ObservationStatus::Archived
        };
        observation.consumed_by_operation = Some(batch_operation_id.to_owned());
        service
            .state()
            .insert_observation(&observation)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Mark claimed observations as `claimed` when the Dream worker takes its
/// durable snapshot. Idempotent and preserves forgotten observations.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn mark_observations_claimed(
    service: &MindSpaceService,
    claimed: &[ClaimedObservationInfo],
    batch_operation_id: &str,
) -> Result<(), String> {
    for info in claimed {
        let Some(mut observation) = service
            .state()
            .get_observation(&service.space().space_id, &info.observation.observation_id)
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        if matches!(
            observation.status,
            ObservationStatus::Pending | ObservationStatus::Claimed
        ) {
            observation.status = ObservationStatus::Claimed;
            observation.consumed_by_operation = Some(batch_operation_id.to_owned());
            service
                .state()
                .insert_observation(&observation)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

pub(crate) fn cited_ids(plan: &StoredPlan) -> BTreeSet<String> {
    plan.proposals
        .iter()
        .flat_map(|proposal| proposal.evidence_observation_ids.iter().cloned())
        .collect()
}

pub(crate) fn assessment_cited_ids(plan: &StoredPlan) -> BTreeSet<String> {
    plan.assessments
        .iter()
        .flat_map(|assessment| assessment.observation_ids.iter().cloned())
        .collect()
}

/// Bounded, content-free decision summary for activity diagnostics.
pub(crate) fn plan_summary(plan: &StoredPlan) -> serde_json::Value {
    let mut no_op = 0usize;
    let mut deferred = 0usize;
    let mut conflicts = Vec::new();
    let mut update_existing = 0usize;
    let mut create_new = 0usize;
    let mut propose_relation = 0usize;
    for assessment in &plan.assessments {
        match assessment.decision.as_str() {
            "no_op" => no_op += 1,
            "defer" => deferred += 1,
            "conflict" => {
                if let Some(node_id) = &assessment.node_id {
                    conflicts.push(node_id.clone());
                }
            }
            _ => {}
        }
    }
    for proposal in &plan.proposals {
        match proposal.kind {
            ProposalKind::UpdateNode => update_existing += 1,
            ProposalKind::CreateNode => create_new += 1,
            ProposalKind::CreateRelation => propose_relation += 1,
            _ => {}
        }
    }
    serde_json::json!({
        "no_op": no_op,
        "deferred": deferred,
        "conflict_node_ids": conflicts,
        "update_existing": update_existing,
        "create_new": create_new,
        "propose_relation": propose_relation,
        "schema_version": plan.schema_version,
        "prompt_version": plan.prompt_version,
        "evolution_prompt_version": plan.evolution_prompt_version,
        "language": plan.language,
    })
}

// Kept for tests and settle logic: an observation with a proposal citation is
// never archived when the plan is non-empty; assessment-only ones are.
#[allow(dead_code)]
fn _settled_status(
    observation_id: &str,
    proposal_cited: &BTreeSet<String>,
    plan_empty_or_all_suppressed: bool,
) -> ObservationStatus {
    if proposal_cited.contains(observation_id) && !plan_empty_or_all_suppressed {
        ObservationStatus::Proposed
    } else {
        ObservationStatus::Archived
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_r2_persisted_plan_deserializes_without_new_fields() {
        let legacy = serde_json::json!({
            "schema_version": 1,
            "operation_id": "op_batch",
            "proposals": [{
                "operation_id": "op_1",
                "kind": "create_node",
                "risk": "low_auto",
                "base_targets": [{
                    "node_id": "nd_1",
                    "path": "00-收件箱/old-plan.md",
                    "base_revision_id": null,
                    "base_content_hash": null
                }],
                "changes": [{
                    "op": "write_node",
                    "node_id": "nd_1",
                    "path": "00-收件箱/old-plan.md",
                    "content": "# Old\n\nlegacy body\n",
                    "base_hash": null
                }],
                "evidence_observation_ids": ["obs_1"],
                "source_ids": [],
                "actor": "dream",
                "session_id": null,
                "model": "mock/m"
            }]
        });
        let plan: StoredPlan = serde_json::from_value(legacy).unwrap();
        assert_eq!(plan.schema_version, 1);
        assert_eq!(plan.proposals.len(), 1);
        assert!(plan.prompt_version.is_none());
        assert!(plan.assessments.is_empty());
        // Persisted R2 plan paths are applied verbatim and never reinterpreted
        // by the new Organizer prompt.
        match &plan.proposals[0].changes[0] {
            Change::WriteNode { path, .. } => assert_eq!(path, "00-收件箱/old-plan.md"),
            _ => panic!("write node"),
        }
    }

    #[test]
    fn assessment_summary_counts_conflicts_and_decisions() {
        let plan = StoredPlan {
            schema_version: 2,
            operation_id: "op".into(),
            prompt_version: Some("knowledge-organizer-v1".into()),
            evolution_prompt_version: Some("knowledge-evolution-v1".into()),
            language: Some("zh".into()),
            proposals: vec![],
            assessments: vec![
                PlanAssessment {
                    decision: "no_op".into(),
                    reason: None,
                    node_id: None,
                    observation_ids: vec![],
                },
                PlanAssessment {
                    decision: "conflict".into(),
                    reason: Some("contradicts".into()),
                    node_id: Some("nd_old".into()),
                    observation_ids: vec![],
                },
            ],
        };
        let summary = plan_summary(&plan);
        assert_eq!(summary["no_op"], 1);
        assert_eq!(summary["conflict_node_ids"][0], "nd_old");
        assert_eq!(summary["prompt_version"], "knowledge-organizer-v1");
        assert_eq!(
            _settled_status("obs_1", &BTreeSet::new(), false),
            ObservationStatus::Archived
        );
        let mut cited = BTreeSet::new();
        cited.insert("obs_1".to_owned());
        assert_eq!(
            _settled_status("obs_1", &cited, false),
            ObservationStatus::Proposed
        );
        assert_eq!(
            _settled_status("obs_1", &cited, true),
            ObservationStatus::Archived
        );
    }
}
