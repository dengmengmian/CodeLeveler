use std::sync::Arc;

use sales_agent_consumer::{dataset, run_with_runtime, ScriptedSalesModel, SYSTEM_CONTEXT};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() {
    let real = std::env::args().any(|arg| arg == "--real");
    let rows = dataset();
    let (runtime, model): (Arc<dyn leveler_model::ModelRuntime>, leveler_model::ModelRef) = if real {
        let (registry, model) = sales_agent_consumer::real_registry(
            "TAOTOKEN_API_KEY",
            "https://taotoken.net/api/v1",
        )
        .expect("real provider configuration");
        (registry, model)
    } else {
        (
            Arc::new(ScriptedSalesModel::new()),
            leveler_model::ModelRef::new("scripted", "sales-double"),
        )
    };
    let report = run_with_runtime(
        runtime,
        model,
        rows,
        SYSTEM_CONTEXT,
        CancellationToken::new(),
        None,
    )
    .await
    .expect("agent run");
    println!("stop_reason={:?}", report.stop.reason);
    println!("model_steps={}", report.stop.model_steps);
    println!(
        "usage input={} output={} cached={} reasoning={:?}",
        report.usage.input_tokens,
        report.usage.output_tokens,
        report.usage.cached_input_tokens,
        report.usage.reasoning_tokens
    );
    for call in &report.calls {
        println!(
            "[tool] {} args={} error={} content={}",
            call.name, call.arguments, call.is_error, call.content
        );
    }
    println!("final_answer={}", report.stop.last_text);
}
