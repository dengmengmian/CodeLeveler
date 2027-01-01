//! A standalone, non-Coding Agent Runtime consumer.
//!
//! The fixture owns a controlled sales dataset and three domain tools
//! (`sales_list`, `sales_summary`, `sales_validate`). It embeds the generic
//! kernel (`leveler-agent-core`) and, in real mode, the generic Model Runtime
//! (`leveler-provider`). It has no Git repository, workspace, coding tools,
//! CodeLeveler app/CLI/TUI, or `~/.leveler` dependency. Business correctness
//! is checked by a deterministic oracle over the tool results; the model's own
//! completion claim is never accepted as evidence.

mod audit_context;
pub mod audit_store;
pub mod runtime_sales;
pub mod sales_control;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use leveler_agent_core::{
    Agent, AgentEvent, AgentCoreError, BasicHarness, LoopStop, ModelStepLimits, StopReason,
    ToolOutcome, ToolRuntime, ToolRuntimeError,
};
use leveler_core::ToolCallId;
use leveler_lifecycle::{SessionStatus, TaskOutcome};
use leveler_model::{
    ContentPart, ModelEventStream, ModelProfile, ModelRef, ModelRequest, ModelResponse,
    ModelRuntime, TokenUsage, ToolCall, ToolDefinition, stream_from_response,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaleRecord {
    pub id: String,
    pub region: String,
    pub rep: String,
    pub revenue_cents: i64,
    pub status: String,
}

/// Controlled business dataset. The anomalies are intentional:
/// - S-1004 is duplicated (both rows are anomalous),
/// - S-1005 has negative revenue,
/// - S-1007 has a missing region.
pub fn dataset() -> Vec<SaleRecord> {
    let row = |id: &str, region: &str, rep: &str, revenue_cents: i64, status: &str| SaleRecord {
        id: id.into(),
        region: region.into(),
        rep: rep.into(),
        revenue_cents,
        status: status.into(),
    };
    vec![
        row("S-1001", "east", "alice", 420_000, "closed"),
        row("S-1002", "east", "bob", 310_000, "closed"),
        row("S-1003", "west", "carol", 560_000, "closed"),
        row("S-1004", "west", "dave", 150_000, "pending"),
        row("S-1005", "north", "erin", -50_000, "closed"),
        row("S-1006", "east", "alice", 120_000, "closed"),
        row("S-1007", "", "frank", 90_000, "closed"),
        row("S-1004", "west", "dave", 150_000, "pending"),
    ]
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegionSummary {
    pub valid_records: usize,
    pub closed_revenue_cents: i64,
    pub pending_revenue_cents: i64,
    pub total_revenue_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Summary {
    pub valid_records: usize,
    pub excluded_anomalies: usize,
    pub closed_revenue_cents: i64,
    pub pending_revenue_cents: i64,
    pub total_revenue_cents: i64,
    pub regions: BTreeMap<String, RegionSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Validation {
    pub negative_revenue: Vec<String>,
    pub missing_region: Vec<String>,
    pub duplicate_id: Vec<String>,
    pub duplicate_rows: usize,
    pub excluded_anomalies: usize,
}

/// The deterministic business oracle. It is written directly over the dataset
/// and never reuses the tool implementation, so a tool bug cannot make the
/// oracle agree with it.
pub fn oracle(rows: &[SaleRecord]) -> (Summary, Validation) {
    let mut id_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for row in rows {
        *id_counts.entry(&row.id).or_default() += 1;
    }

    let mut negative_revenue = Vec::new();
    let mut missing_region = Vec::new();
    let mut duplicate_id = Vec::new();
    let mut excluded_anomalies = 0usize;
    let mut duplicate_rows = 0usize;

    for row in rows {
        let negative = row.revenue_cents < 0;
        let missing = row.region.trim().is_empty();
        let duplicate = id_counts.get(row.id.as_str()).copied().unwrap_or(0) > 1;
        if negative {
            negative_revenue.push(row.id.clone());
        }
        if missing {
            missing_region.push(row.id.clone());
        }
        if duplicate {
            duplicate_rows += 1;
            if !duplicate_id.contains(&row.id) {
                duplicate_id.push(row.id.clone());
            }
        }
        if negative || missing || duplicate {
            excluded_anomalies += 1;
        }
    }
    negative_revenue.sort();
    missing_region.sort();
    duplicate_id.sort();

    let is_valid = |row: &SaleRecord| {
        row.revenue_cents >= 0
            && !row.region.trim().is_empty()
            && id_counts.get(row.id.as_str()).copied().unwrap_or(0) == 1
    };

    let mut regions: BTreeMap<String, RegionSummary> = BTreeMap::new();
    let mut summary = Summary {
        valid_records: 0,
        excluded_anomalies,
        closed_revenue_cents: 0,
        pending_revenue_cents: 0,
        total_revenue_cents: 0,
        regions: BTreeMap::new(),
    };
    for row in rows.iter().filter(|row| is_valid(row)) {
        let region = row.region.to_ascii_lowercase();
        let entry = regions.entry(region).or_insert(RegionSummary {
            valid_records: 0,
            closed_revenue_cents: 0,
            pending_revenue_cents: 0,
            total_revenue_cents: 0,
        });
        entry.valid_records += 1;
        summary.valid_records += 1;
        entry.total_revenue_cents += row.revenue_cents;
        summary.total_revenue_cents += row.revenue_cents;
        if row.status == "closed" {
            entry.closed_revenue_cents += row.revenue_cents;
            summary.closed_revenue_cents += row.revenue_cents;
        } else if row.status == "pending" {
            entry.pending_revenue_cents += row.revenue_cents;
            summary.pending_revenue_cents += row.revenue_cents;
        }
    }
    summary.regions = regions;
    let validation = Validation {
        negative_revenue,
        missing_region,
        duplicate_id,
        duplicate_rows,
        excluded_anomalies,
    };
    (summary, validation)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolInvocation {
    pub name: String,
    pub arguments: Value,
    pub content: String,
    pub is_error: bool,
}

pub struct SalesTools {
    rows: Arc<Vec<SaleRecord>>,
    calls: Arc<Mutex<Vec<ToolInvocation>>>,
}

impl SalesTools {
    pub fn new(rows: Vec<SaleRecord>) -> (Self, Arc<Mutex<Vec<ToolInvocation>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                rows: Arc::new(rows),
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }

    fn region_arg(arguments: &Value) -> Result<Option<String>, String> {
        match arguments {
            Value::Null => Ok(None),
            Value::Object(map) => {
                if let Some(extra) = map.keys().find(|key| key.as_str() != "region") {
                    return Err(format!("unknown argument `{extra}`"));
                }
                match map.get("region") {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(region)) => {
                        let region = region.trim().to_ascii_lowercase();
                        Ok((!region.is_empty()).then_some(region))
                    }
                    Some(_) => Err("region must be a string".into()),
                }
            }
            _ => Err("arguments must be an object".into()),
        }
    }

    fn list(&self, region: Option<&str>) -> Value {
        let rows: Vec<&SaleRecord> = self
            .rows
            .iter()
            .filter(|row| {
                region.is_none_or(|region| row.region.to_ascii_lowercase() == region)
            })
            .collect();
        json!(rows)
    }

    fn summarize(&self, region: Option<&str>) -> Value {
        let (mut summary, _) = oracle(&self.rows);
        if let Some(region) = region {
            if let Some(entry) = summary.regions.get(region).cloned() {
                summary.regions = BTreeMap::from([(region.to_string(), entry)]);
                // Region-filtered totals are the filtered regions' totals.
                summary.valid_records = summary.regions.values().map(|r| r.valid_records).sum();
                summary.closed_revenue_cents =
                    summary.regions.values().map(|r| r.closed_revenue_cents).sum();
                summary.pending_revenue_cents = summary
                    .regions
                    .values()
                    .map(|r| r.pending_revenue_cents)
                    .sum();
                summary.total_revenue_cents = summary
                    .regions
                    .values()
                    .map(|r| r.total_revenue_cents)
                    .sum();
            } else {
                summary.regions.clear();
                summary.valid_records = 0;
                summary.closed_revenue_cents = 0;
                summary.pending_revenue_cents = 0;
                summary.total_revenue_cents = 0;
            }
        }
        serde_json::to_value(summary).expect("summary serializes")
    }
}

#[async_trait]
impl ToolRuntime for SalesTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![
            ToolDefinition {
                name: "sales_list".into(),
                description: "List controlled sales records, optionally filtered by region.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "region": { "type": "string", "description": "Optional region filter, e.g. east or west." } },
                    "required": [],
                    "additionalProperties": false
                }),
            },
            ToolDefinition {
                name: "sales_summary".into(),
                description: "Summarize valid sales revenue (cents) by region, excluding anomalies. Optional region filter.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "region": { "type": "string" } },
                    "required": [],
                    "additionalProperties": false
                }),
            },
            ToolDefinition {
                name: "sales_validate".into(),
                description: "Validate the sales dataset and return anomaly ids: negative revenue, missing region, duplicate ids.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {},
                    "required": [],
                    "additionalProperties": false
                }),
            },
        ]
    }

    async fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutcome, ToolRuntimeError> {
        let outcome = match call.name.as_str() {
            "sales_list" => match Self::region_arg(&call.arguments) {
                Ok(region) => ToolOutcome::ok(self.list(region.as_deref()).to_string()),
                Err(error) => ToolOutcome::error(error),
            },
            "sales_summary" => match Self::region_arg(&call.arguments) {
                Ok(region) => ToolOutcome::ok(self.summarize(region.as_deref()).to_string()),
                Err(error) => ToolOutcome::error(error),
            },
            "sales_validate" => {
                if call.arguments.is_object() && call.arguments.as_object().unwrap().is_empty() {
                    let (_, validation) = oracle(&self.rows);
                    ToolOutcome::ok(
                        serde_json::to_string(&validation).expect("validation serializes"),
                    )
                } else {
                    ToolOutcome::error("sales_validate takes no arguments")
                }
            }
            other => ToolOutcome::error(format!("unknown tool: {other}")),
        };
        self.calls.lock().expect("calls lock").push(ToolInvocation {
            name: call.name,
            arguments: call.arguments,
            content: outcome.content.clone(),
            is_error: outcome.is_error,
        });
        Ok(outcome)
    }
}

/// Deterministic scripted model (test double only): calls each domain tool in
/// turn and composes the final answer from the REAL tool result content.
pub struct ScriptedSalesModel {
    step: Mutex<u32>,
}

impl ScriptedSalesModel {
    pub fn new() -> Self {
        Self {
            step: Mutex::new(0),
        }
    }

    fn all_tool_results(request: &ModelRequest) -> String {
        request
            .messages
            .iter()
            .filter(|message| message.role == leveler_model::Role::Tool)
            .flat_map(|message| message.content.iter())
            .filter_map(|part| match part {
                ContentPart::ToolResult { result } => Some(result.content.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

impl Default for ScriptedSalesModel {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ModelRuntime for ScriptedSalesModel {
    async fn stream(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelEventStream, leveler_model::ModelError> {
        Ok(stream_from_response(
            self.generate(request, cancellation).await?,
        ))
    }

    async fn generate(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, leveler_model::ModelError> {
        let mut step = self.step.lock().expect("script lock");
        let calls = [
            (
                "validate-1",
                "sales_validate",
                json!({}),
            ),
            (
                "summary-1",
                "sales_summary",
                json!({}),
            ),
            (
                "list-1",
                "sales_list",
                json!({"region": "east"}),
            ),
        ];
        let (content, finish_reason) = if let Some((id, name, arguments)) = calls.get(*step as usize)
        {
            (
                vec![ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new(*id),
                        name: (*name).into(),
                        arguments: arguments.clone(),
                    },
                }],
                leveler_model::FinishReason::ToolCalls,
            )
        } else {
            let results = Self::all_tool_results(&request);
            (
                vec![ContentPart::Text {
                    text: format!(
                        "Business summary from tool results: {results}"
                    ),
                }],
                leveler_model::FinishReason::Stop,
            )
        };
        *step += 1;
        Ok(ModelResponse {
            request_id: leveler_core::RequestId::generate(),
            message: leveler_model::Message {
                origin: None,
                role: leveler_model::Role::Assistant,
                content,
                route: None,
            },
            finish_reason,
            usage: TokenUsage {
                input_tokens: 120,
                output_tokens: 40,
                cached_input_tokens: 0,
                cached_input_tokens_reported: false,
                cache_creation_input_tokens: 0,
                reasoning_tokens: None,
            },
        })
    }

    async fn profile(&self, _model: &ModelRef) -> Result<ModelProfile, leveler_model::ModelError> {
        Err(leveler_model::ModelError::new(
            leveler_model::ModelErrorKind::Other,
            "scripted sales model has no provider profile",
        ))
    }
}

#[derive(Debug)]
pub struct RunReport {
    pub stop: LoopStop,
    pub events: Vec<AgentEvent>,
    pub calls: Vec<ToolInvocation>,
    pub usage: TokenUsage,
    pub task_outcome: TaskOutcome,
    pub session_status: SessionStatus,
}

/// Consumer-owned completion policy: a natural model end is the business
/// workflow's completed run; cancellation is terminal; an exhausted budget is
/// resumable; hitting a host-pinned window ends without a business verdict.
pub fn outcome_for_stop(reason: &StopReason) -> TaskOutcome {
    match reason {
        StopReason::ModelEnd => TaskOutcome::Completed,
        StopReason::Cancelled => TaskOutcome::Cancelled,
        StopReason::BudgetExhausted(_) => TaskOutcome::BudgetLimited,
        StopReason::ModelStepCeiling { .. } => TaskOutcome::Failed,
        StopReason::ModelStepWindowLimit { .. } => TaskOutcome::Yielded,
    }
}

pub fn session_status_for_outcome(outcome: TaskOutcome) -> SessionStatus {
    match outcome {
        TaskOutcome::Completed => SessionStatus::Completed,
        TaskOutcome::Blocked => SessionStatus::Blocked,
        TaskOutcome::Yielded | TaskOutcome::BudgetLimited => SessionStatus::Incomplete,
        TaskOutcome::Failed => SessionStatus::Failed,
        TaskOutcome::Interrupted => SessionStatus::Interrupted,
        TaskOutcome::Cancelled => SessionStatus::Cancelled,
    }
}

pub async fn run_with_runtime(
    runtime: Arc<dyn ModelRuntime>,
    model: ModelRef,
    rows: Vec<SaleRecord>,
    prompt: &str,
    cancellation: CancellationToken,
    event_sink: Option<Arc<Mutex<Vec<AgentEvent>>>>,
) -> Result<RunReport, String> {
    let (tools, calls) = SalesTools::new(rows);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_for_harness = Arc::clone(&events);
    let sink = event_sink.clone();
    let mut harness = BasicHarness::new(tools).with_events(move |event| {
        if let Some(sink) = &sink {
            sink.lock().expect("event sink lock").push(event.clone());
        }
        events_for_harness
            .lock()
            .expect("events lock")
            .push(event);
    });
    let agent = Agent::new(runtime, model).with_limits(ModelStepLimits {
        model_step_ceiling: Some(8),
        model_step_window_limit: Some(8),
        max_duration: Some(std::time::Duration::from_secs(180)),
        ..ModelStepLimits::default()
    });
    let stop = match agent
        .run(
            vec![
                leveler_model::Message::text(leveler_model::Role::System, SYSTEM_CONTEXT),
                leveler_model::Message::user_input(prompt),
            ],
            &mut harness,
            cancellation,
        )
        .await
    {
        Ok(stop) => stop,
        Err(AgentCoreError::Cancelled) => LoopStop {
            reason: StopReason::Cancelled,
            model_steps: 0,
            last_text: String::new(),
            messages: Vec::new(),
        },
        Err(error) => return Err(error.to_string()),
    };
    let events = events.lock().expect("events lock").clone();
    let calls = calls.lock().expect("calls lock").clone();
    let usage = events
        .iter()
        .fold(TokenUsage::default(), |mut total, event| {
            if let AgentEvent::Usage(usage) = event {
                total.input_tokens += usage.input_tokens;
                total.output_tokens += usage.output_tokens;
                total.cached_input_tokens += usage.cached_input_tokens;
                total.cache_creation_input_tokens += usage.cache_creation_input_tokens;
                total.reasoning_tokens = match (total.reasoning_tokens, usage.reasoning_tokens) {
                    (Some(a), Some(b)) => Some(a + b),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
            }
            total
        });
    let task_outcome = outcome_for_stop(&stop.reason);
    let session_status = session_status_for_outcome(task_outcome);
    Ok(RunReport {
        stop,
        events,
        calls,
        usage,
        task_outcome,
        session_status,
    })
}

pub const SYSTEM_CONTEXT: &str = "You are a sales operations assistant for a controlled dataset. \
Use the provided domain tools (sales_validate, sales_summary, sales_list) instead of guessing. \
First validate anomalies, then summarize valid revenue, then inspect rows if needed. \
Report revenue totals in cents exactly as returned by the tools and list anomaly ids.";

/// Build a real provider-backed registry and model profile for the shared
/// test route. The key is read from the process environment and never printed.
pub fn real_registry(key_env: &str, base_url: &str) -> Result<(Arc<leveler_provider::ProviderRegistry>, ModelRef), String> {
    let api_key = std::env::var(key_env)
        .map_err(|_| format!("{key_env} is not set"))?
        .trim()
        .to_string();
    if api_key.is_empty() {
        return Err(format!("{key_env} is empty"));
    }
    let profile: ModelProfile = serde_yaml::from_str(
        r#"
id: deepseek-flash
provider: taotoken
model_id: deepseek-flash
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: true
  vision: false
reasoning:
  style: thinking_flag
  supported_efforts: [low, high, max]
  default_effort: low
limits:
  context_window: 131072
  reliable_context: 98304
  max_output_tokens: 4096
  max_tool_schema_bytes: 32768
  max_parallel_tool_calls: 1
compatibility:
  thinking_supports_forced_tool_choice: false
"#,
    )
    .map_err(|error| format!("profile parse: {error}"))?;
    let config = leveler_provider::ProviderConfig {
        id: "taotoken".into(),
        protocol: leveler_model::ProtocolKind::OpenAiChat,
        base_url: base_url.into(),
        api_key_env: key_env.into(),
        api_key: Some(api_key.clone()),
        headers: Default::default(),
        timeouts: leveler_provider::Timeouts {
            connect_seconds: 20,
            request_seconds: 120,
            idle_stream_seconds: 90,
        },
    };
    let registry = leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
        providers: vec![(config, Some(api_key))],
        models: vec![profile],
    })
    .map_err(|error| format!("registry build: {error}"))?;
    Ok((
        Arc::new(registry),
        ModelRef::new("taotoken", "deepseek-flash"),
    ))
}
