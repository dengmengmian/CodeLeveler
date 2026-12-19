//! Wire/DB compatibility golden tests for the Coding workflow split.
//!
//! The physical split out of `leveler-lifecycle` must not change any persisted
//! serde spelling, legacy alias or fail-closed unknown-value behavior.

use std::str::FromStr;

use leveler_coding_workflow::{
    AgentState, ChildAgentSnapshot, ChildSpawnSpec, PlanOrigin, PlanState, PlanStep,
    VerificationStatus,
};
use leveler_lifecycle::{
    ChildLimit, ChildStop, SessionStatus, StopReason, TaskOutcome, TurnOutcome,
};
use serde_json::json;

#[test]
fn agent_state_wire_spelling_is_unchanged() {
    let states = [
        (AgentState::Understand, "understand"),
        (AgentState::Localize, "localize"),
        (AgentState::Plan, "plan"),
        (AgentState::CheckPlan, "check_plan"),
        (AgentState::Execute, "execute"),
        (AgentState::VerifyStep, "verify_step"),
        (AgentState::Repair, "repair"),
        (AgentState::VerifyTask, "verify_task"),
        (AgentState::Review, "review"),
        (AgentState::Complete, "complete"),
        (AgentState::Failed, "failed"),
        (AgentState::Cancelled, "cancelled"),
    ];
    for (state, wire) in states {
        assert_eq!(state.as_str(), wire);
        assert_eq!(serde_json::to_value(state).unwrap(), json!(wire));
        assert_eq!(AgentState::from_str(wire).unwrap(), state);
        assert_eq!(
            serde_json::from_value::<AgentState>(json!(wire)).unwrap(),
            state
        );
    }
    assert!(serde_json::from_value::<AgentState>(json!("bogus")).is_err());
    let error = AgentState::from_str("bogus").unwrap_err();
    assert_eq!(error.kind, "agent state");
    assert_eq!(error.value, "bogus");
}

#[test]
fn verification_status_wire_spelling_is_unchanged() {
    for (status, wire) in [
        (VerificationStatus::Verified, "verified"),
        (VerificationStatus::Reported, "reported"),
        (VerificationStatus::Unverified, "unverified"),
    ] {
        assert_eq!(status.as_str(), wire);
        assert_eq!(serde_json::to_value(status).unwrap(), json!(wire));
        assert_eq!(VerificationStatus::from_str(wire).unwrap(), status);
    }
    assert!(VerificationStatus::from_str("bogus").is_err());
}

#[test]
fn legacy_task_outcome_aliases_still_decode_to_canonical() {
    for legacy in ["verified", "completed_unverified", "canceled"] {
        let decoded: TaskOutcome = serde_json::from_value(json!(legacy)).unwrap();
        let expected = if legacy == "canceled" {
            TaskOutcome::Cancelled
        } else {
            TaskOutcome::Completed
        };
        assert_eq!(decoded, expected, "{legacy}");
    }
    assert_eq!(
        serde_json::to_value(TaskOutcome::Completed).unwrap(),
        json!("completed")
    );
    assert!(TaskOutcome::from_str("done").is_err());
}

#[test]
fn stop_reason_and_session_status_legacy_aliases_still_decode() {
    assert_eq!(
        serde_json::from_value::<StopReason>(json!("closeout_forced")).unwrap(),
        StopReason::Answered
    );
    assert_eq!(
        serde_json::from_value::<StopReason>(json!("policy_blocked")).unwrap(),
        StopReason::Blocked
    );
    assert_eq!(
        serde_json::to_value(StopReason::Answered).unwrap(),
        json!("answered")
    );
    assert_eq!(
        serde_json::to_value(ChildStop::Budget).unwrap(),
        json!("budget")
    );
    assert_eq!(
        serde_json::to_value(ChildLimit::Duration).unwrap(),
        json!("duration")
    );
    assert_eq!(
        serde_json::from_value::<TurnOutcome>(json!("interrupted")).unwrap(),
        TurnOutcome::Interrupted
    );
    assert_eq!(
        SessionStatus::from_str("canceled").unwrap(),
        SessionStatus::Cancelled
    );
    assert!(SessionStatus::from_str("bogus").is_err());
    assert!(serde_json::from_value::<StopReason>(json!("bogus")).is_err());
}

#[test]
fn child_spawn_spec_wire_shape_is_unchanged_and_title_is_optional() {
    let with_title = ChildSpawnSpec {
        title: Some("audit the refund path".into()),
        files: vec!["src/lib.rs".into()],
        model: Some("deepseek/deepseek-flash".into()),
        tools: vec!["read".into()],
        max_rounds: 3,
        background: true,
        agent: Some(Box::new(ChildAgentSnapshot {
            name: "reviewer".into(),
            source: "builtin".into(),
            fingerprint: "sha256:abc".into(),
            capability: "read_only".into(),
            reasoning_effort: None,
            skills: vec![],
            skill_reference_versions: Default::default(),
            write_roots: vec![],
            max_duration_secs: None,
            brief: None,
        })),
    };
    let json = serde_json::to_value(&with_title).unwrap();
    assert_eq!(json["title"], "audit the refund path");
    assert_eq!(json["files"][0], "src/lib.rs");
    assert_eq!(json["agent"]["name"], "reviewer");
    assert_eq!(
        serde_json::from_value::<ChildSpawnSpec>(json).unwrap(),
        with_title
    );

    let legacy: ChildSpawnSpec = serde_json::from_value(json!({})).unwrap();
    assert_eq!(legacy.title, None);
    assert_eq!(legacy.files, Vec::<String>::new());
    assert_eq!(legacy.agent, None);
    let encoded = serde_json::to_value(&legacy).unwrap();
    assert!(encoded.get("title").is_none());
}

#[test]
fn plan_state_wire_shape_is_unchanged() {
    let plan = PlanState {
        steps: vec![PlanStep {
            step: "inspect".into(),
            status: "pending".into(),
            id: Some("step-1".into()),
            origin: PlanOrigin::ModelExplicit,
        }],
    };
    let json = serde_json::to_value(&plan).unwrap();
    let decoded: PlanState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(decoded, plan);
    assert_eq!(json["steps"][0]["origin"], "model_explicit");
}
