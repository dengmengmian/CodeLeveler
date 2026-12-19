//! Real-provider proof that the standalone Sales consumer owns its fold policy.

use leveler_agent_core::{AgentEvent, ModelRound, StopReason, run_model_round};
use leveler_context::compaction::CARRIED_USER_MESSAGES_MARKER;
use leveler_context::{
    WORKING_SET_REFERENCES_MARKER, accepted_summary, compact_messages, compaction_span,
    estimate_tokens, summary_request_for_scope,
};
use leveler_core::RequestId;
use leveler_model::{
    Message, ModelRef, ModelRequest, ModelResponse, ModelRuntime, Role, ToolChoice,
    TranscriptOrigin,
};
use sales_agent_consumer::{Summary, Validation, dataset, oracle, real_registry, run_with_runtime};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

const RECENT_MESSAGES: usize = 2;
const REVIEW_CODE: &str = "SALES-REVIEW-4729";
const BRIEFING: &str = concat!(
    "Write a short sales-audit handoff from this history. Preserve the exact total valid revenue ",
    "in cents, east and west closed revenue in cents, all excluded anomaly IDs, and the user's ",
    "exact review code. Carry forward any earlier audit handoff. Omit routine acknowledgements.",
);
const REPORT_REQUEST: &str = concat!(
    "Using the audit handoff, return a bare JSON object with these fields: total_revenue_cents, ",
    "east_closed_cents, west_closed_cents, anomaly_ids (sorted array), review_code. Do not call tools.",
);

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AuditReport {
    total_revenue_cents: i64,
    east_closed_cents: i64,
    west_closed_cents: i64,
    anomaly_ids: Vec<String>,
    review_code: String,
}

async fn observe_round(
    runtime: &dyn ModelRuntime,
    request: ModelRequest,
    phase: &str,
) -> ModelRound {
    assert!(request.tools.is_empty());
    let mut saw_text_delta = false;
    let round = run_model_round(runtime, request, &CancellationToken::new(), &mut |event| {
        saw_text_delta |= matches!(event, AgentEvent::AssistantDelta(delta) if !delta.is_empty());
    })
    .await
    .unwrap_or_else(|error| panic!("{phase}: {error}"));
    assert!(saw_text_delta, "{phase} produced no streamed text");
    assert!(round.usage.input_tokens > 0 && round.usage.output_tokens > 0);
    println!(
        "REAL_SALES_COMPACTION phase={phase} usage_in={} usage_out={} cached={} ttft_ms={:?}",
        round.usage.input_tokens,
        round.usage.output_tokens,
        round.usage.cached_input_tokens,
        round.ttft_ms
    );
    round
}

async fn chat(
    runtime: &dyn ModelRuntime,
    model: &ModelRef,
    messages: &mut Vec<Message>,
    user: impl Into<String>,
    phase: &str,
) -> String {
    messages.push(Message::user_input(user));
    let mut request = ModelRequest::new(model.clone(), messages.clone());
    request.tool_choice = ToolChoice::None;
    request.max_output_tokens = Some(1024);
    let round = observe_round(runtime, request, phase).await;
    assert_eq!(round.finish_reason, leveler_model::FinishReason::Stop);
    let text = round.message.text_content();
    messages.push(round.message);
    text
}

async fn fold(runtime: &dyn ModelRuntime, model: &ModelRef, messages: &[Message]) -> Vec<Message> {
    let (head_end, tail_start) =
        compaction_span(messages, RECENT_MESSAGES, 0).expect("history has a foldable middle");
    let request = summary_request_for_scope(
        runtime,
        model,
        None,
        &messages[head_end..tail_start],
        BRIEFING,
        1536,
        None,
    )
    .await
    .expect("summary fits the selected route");
    assert_eq!(request.messages.last().unwrap().text_content(), BRIEFING);
    assert_eq!(request.tool_choice, ToolChoice::None);

    let round = observe_round(runtime, request, "briefing").await;
    let summary = accepted_summary(&ModelResponse {
        request_id: RequestId::new(round.request_id),
        message: round.message,
        finish_reason: round.finish_reason,
        usage: round.usage,
    })
    .expect("provider produced an acceptable briefing");
    let folded = compact_messages(messages, RECENT_MESSAGES, 0, Some(&summary), None);
    assert!(folded.len() < messages.len());
    assert!(!folded.iter().any(|message| message.role == Role::Tool));
    assert_eq!(&folded[..head_end], &messages[..head_end]);
    assert!(folded.ends_with(&messages[tail_start..]));
    let briefing = &folded[head_end];
    assert!(briefing.text_content().contains(&summary));
    assert!(
        !briefing
            .text_content()
            .contains(WORKING_SET_REFERENCES_MARKER)
    );
    assert!(matches!(
        briefing.origin,
        Some(TranscriptOrigin::CompactionSummary { .. })
    ));
    let carried = &folded[head_end + 1];
    assert!(
        carried
            .text_content()
            .starts_with(CARRIED_USER_MESSAGES_MARKER)
    );
    assert!(carried.text_content().contains(REVIEW_CODE));
    assert_eq!(folded.len(), head_end + 2 + RECENT_MESSAGES);
    println!(
        "REAL_SALES_COMPACTION projected_messages={}->{} estimated_tokens={}->{}",
        messages.len(),
        folded.len(),
        estimate_tokens(messages),
        estimate_tokens(&folded)
    );
    folded
}

#[tokio::test]
#[ignore = "real provider: needs TAOTOKEN_API_KEY and spends real tokens"]
async fn real_provider_repeated_sales_compaction_preserves_audit_oracle() {
    let (runtime, model) =
        real_registry("TAOTOKEN_API_KEY", "https://taotoken.net/api/v1").expect("real sales route");
    let (summary, validation) = oracle(&dataset());
    let mut anomaly_ids = [
        validation.duplicate_id.clone(),
        validation.missing_region.clone(),
        validation.negative_revenue.clone(),
    ]
    .concat();
    anomaly_ids.sort();
    let expected = AuditReport {
        total_revenue_cents: summary.total_revenue_cents,
        east_closed_cents: summary.regions["east"].closed_revenue_cents,
        west_closed_cents: summary.regions["west"].closed_revenue_cents,
        anomaly_ids,
        review_code: REVIEW_CODE.into(),
    };

    let initial = run_with_runtime(
        runtime.clone(),
        model.clone(),
        dataset(),
        concat!(
            "Start the sales audit. Call sales_validate and sales_summary for the whole dataset. ",
            "Then write the exact revenue totals in cents and the excluded record IDs.",
        ),
        CancellationToken::new(),
        None,
    )
    .await
    .expect("real sales turn");
    assert_eq!(initial.stop.reason, StopReason::ModelEnd);
    assert!(initial.stop.model_steps >= 2);
    assert!(initial.calls.iter().all(|call| !call.is_error));
    let observed_validation = initial
        .calls
        .iter()
        .find(|call| call.name == "sales_validate")
        .unwrap();
    let observed_summary = initial
        .calls
        .iter()
        .find(|call| call.name == "sales_summary")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Validation>(&observed_validation.content).unwrap(),
        validation
    );
    assert_eq!(
        serde_json::from_str::<Summary>(&observed_summary.content).unwrap(),
        summary
    );

    let mut active = initial.stop.messages;
    let review_note =
        format!("The exact review code for the sales audit is {REVIEW_CODE}. Reply noted.");
    chat(
        runtime.as_ref(),
        &model,
        &mut active,
        &review_note,
        "review-code",
    )
    .await;

    for (marker, phase) in [
        ("DESK-READY", "report-after-first-fold"),
        ("DESK-OPEN", "report-after-second-fold"),
    ] {
        chat(
            runtime.as_ref(),
            &model,
            &mut active,
            format!("Acknowledge that the audit desk is ready. Reply exactly {marker}."),
            "working-set",
        )
        .await;
        active = fold(runtime.as_ref(), &model, &active).await;
        assert!(
            !active
                .iter()
                .any(|message| message.text_content() == review_note)
        );
        let answer = chat(runtime.as_ref(), &model, &mut active, REPORT_REQUEST, phase).await;
        let actual: AuditReport = serde_json::from_str(answer.trim())
            .unwrap_or_else(|error| panic!("{phase}: {error}: {answer}"));
        assert_eq!(actual, expected, "{phase}");
    }

    println!(
        "REAL_SALES_COMPACTION_ORACLE provider=taotoken model=deepseek-flash folds=2 report={:?}",
        expected,
    );
}
