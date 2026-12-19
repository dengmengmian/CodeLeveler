use std::sync::Arc;

use sales_agent_consumer::{
    dataset, oracle, run_with_runtime, ScriptedSalesModel, SYSTEM_CONTEXT,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn scripted_non_coding_agent_calls_custom_tools_and_matches_oracle() {
    let rows = dataset();
    let (expected_summary, expected_validation) = oracle(&rows);
    let report = run_with_runtime(
        Arc::new(ScriptedSalesModel::new()),
        leveler_model::ModelRef::new("scripted", "sales-double"),
        rows.clone(),
        SYSTEM_CONTEXT,
        CancellationToken::new(),
        None,
    )
    .await
    .expect("scripted run");

    assert_eq!(report.stop.reason, leveler_agent_core::StopReason::ModelEnd);
    assert_eq!(report.stop.model_steps, 4);
    assert_eq!(report.task_outcome, leveler_lifecycle::TaskOutcome::Completed);
    assert_eq!(report.session_status, leveler_lifecycle::SessionStatus::Completed);
    let names: Vec<&str> = report.calls.iter().map(|call| call.name.as_str()).collect();
    assert_eq!(names, vec!["sales_validate", "sales_summary", "sales_list"]);
    assert!(report.calls.iter().all(|call| !call.is_error));

    let summary_call = &report.calls[1];
    let summary: sales_agent_consumer::Summary =
        serde_json::from_str(&summary_call.content).unwrap();
    assert_eq!(summary, expected_summary);
    assert_eq!(summary.valid_records, 4);
    assert_eq!(summary.excluded_anomalies, 4);
    assert_eq!(summary.total_revenue_cents, 1_410_000);
    assert_eq!(summary.regions["east"].closed_revenue_cents, 850_000);
    assert_eq!(summary.regions["west"].closed_revenue_cents, 560_000);

    let validation: sales_agent_consumer::Validation =
        serde_json::from_str(&report.calls[0].content).unwrap();
    assert_eq!(validation, expected_validation);
    assert_eq!(validation.negative_revenue, vec!["S-1005"]);
    assert_eq!(validation.missing_region, vec!["S-1007"]);
    assert_eq!(validation.duplicate_id, vec!["S-1004"]);
    assert_eq!(validation.duplicate_rows, 2);

    assert!(report.stop.last_text.contains("1410000"));
    assert!(report.events.iter().any(|event| matches!(
        event,
        leveler_agent_core::AgentEvent::Usage(_)
    )));
}
