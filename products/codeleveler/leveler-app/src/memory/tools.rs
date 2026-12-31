//! Model-facing Memory fact tools.
//!
//! MSM: MindSpace Vault Markdown (`06-Memory/`) is the only long-term memory
//! authority. `memory_remember` creates or corrects a memory note immediately
//! through the Host commit authority; `memory_forget` removes a memory note
//! (or one fact inside a topic note) through the same tombstone path the UI
//! uses. Neither tool writes knowledge documents outside `06-Memory/`.

use async_trait::async_trait;
use leveler_execution::RiskLevel;
use leveler_memory::config::MemoryRollout;
use leveler_tools::{Tool, ToolContext, ToolError, ToolOutput};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::MemoryRuntime;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum MemoryScopeArg {
    Global,
    Project,
    Bot,
    BotProject,
}

impl MemoryScopeArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Bot => "bot",
            Self::BotProject => "bot_project",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum MemoryCategoryArg {
    Profile,
    Preferences,
    Relationships,
    Experiences,
    Decisions,
    Daily,
    General,
}

impl MemoryCategoryArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Preferences => "preferences",
            Self::Relationships => "relationships",
            Self::Experiences => "experiences",
            Self::Decisions => "decisions",
            Self::Daily => "daily",
            Self::General => "general",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RememberInput {
    /// One durable fact or preference. Store independently changeable facts in separate calls.
    content: String,
    /// Where the fact applies: `global` for cross-project personal facts,
    /// `project` for facts about this project only, `bot` for this Bot's
    /// private memory, `bot_project` for this Bot's memory in this project.
    scope: MemoryScopeArg,
    /// Optional memory category; defaults to `preferences`.
    #[serde(default)]
    category: Option<MemoryCategoryArg>,
    /// Optional Vault path (or node id) of the memory note this fact replaces.
    /// The old note is marked `superseded` and stays as dated history.
    #[serde(default)]
    supersedes: Option<String>,
}

/// Store one explicit Memory fact immediately in MindSpace Markdown.
pub(crate) struct MemoryRememberTool {
    memory: MemoryRuntime,
}

impl MemoryRememberTool {
    pub(crate) fn new(memory: MemoryRuntime) -> Self {
        Self { memory }
    }
}

#[async_trait]
impl Tool for MemoryRememberTool {
    fn name(&self) -> &str {
        "memory_remember"
    }

    fn description(&self) -> &str {
        "Store one durable long-term memory fact or preference: one the user explicitly asked \
         you to remember or correct, or a clear, stable personal/project fact, preference, habit \
         or decision the user states as current truth for future sessions. Use a separate call \
         for each independently correctable or forgettable fact, even from the same message. \
         Never combine independent facts in a note. This also applies when the user states such \
         a durable fact without saying \"remember\": save it now instead of waiting for \
         background extraction. First compare the subject, scope and meaning against the \
         available memory. Do not save an already recorded fact again, even when paraphrased or \
         translated. An unresolved contradiction is not a correction: leave it for background \
         review. Store only the current fact in a replacement, without restating the obsolete \
         value. Only save statements the user presents as true, current and durable about \
         themselves or the project. Never use it without an explicit user request for future \
         plans or intentions, temporary states or moods, conditional (\"if ...\") or \
         hypothetical (\"suppose ...\") statements, uncertain possibilities or speculation, \
         third-party reports, gossip, quotations, details about other people, inferences, \
         guesses, temporary task constraints, credentials, or ordinary conversation; reply \
         conversationally instead. Background capture classifies inferred material as pending \
         rather than active. It is saved immediately as a Markdown memory note under \
         `06-Memory/` in the MindSpace Vault and is recallable in later sessions without any \
         knowledge-document approval. Choose `scope`: `global` for personal facts that follow \
         the user across projects, `project` for facts about this project only (an ordinary \
         Agent cannot write Bot scopes; a Bot writes only its own `bot`/`bot_project` scopes). \
         Choose `category` (profile, preferences, relationships, experiences, decisions, daily, \
         general). For a change to an existing fact, perform exactly one write: use \
         `memory_correct` for one fact within a topic, or replace the entire note here with \
         its old note ID or Vault path as `supersedes`. Never also create a separate note \
         for that change."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = leveler_tools::tools::schema_of::<RememberInput>();
        schema["properties"]["content"]["minLength"] = serde_json::json!(1);
        schema
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: RememberInput = leveler_tools::tools::parse_input(self.name(), input)?;
        let session = context.session_scope.as_deref();
        let config = self.memory.config_for(session);
        if config.rollout == MemoryRollout::Off {
            return Ok(ToolOutput::error(
                "Memory is off in this configuration; nothing was saved.",
            ));
        }
        let scope = input.scope.as_str();
        match self
            .memory
            .remember_outcome_in_scope_for_session(
                session,
                scope,
                input.category.map(MemoryCategoryArg::as_str),
                &input.content,
                input.supersedes.as_deref(),
            )
            .await
        {
            Ok(Some(outcome)) => {
                // Host-structured status: `unchanged`/`existing` means the
                // fact was already current, not a fresh write.
                let status = if matches!(outcome.status.as_str(), "unchanged" | "existing") {
                    "already_current"
                } else {
                    "committed"
                };
                let text = if status == "already_current" {
                    format!(
                        "Already stored in {scope} memory: {}. This fact is recallable in matching sessions.",
                        outcome.path
                    )
                } else {
                    format!(
                        "Saved to {scope} memory: {}. This fact is now recallable in matching sessions.",
                        outcome.path
                    )
                };
                Ok(ToolOutput::ok(text).with_metadata(serde_json::json!({
                    "kind": "memory_operation",
                    "operation": "remember",
                    "status": status,
                    "scope": scope,
                    "path": outcome.path,
                    "node_id": outcome.node_id,
                })))
            }
            Ok(None) => Ok(ToolOutput::error("Nothing was saved: the note is empty.")),
            Err(error) => Ok(ToolOutput::error(format!("Nothing was saved: {error}"))),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CorrectInput {
    /// Vault path (for example `06-Memory/Preferences/user-preferences.md`) or
    /// node id of the topic memory note holding the fact.
    path: String,
    /// The existing fact text to replace; it must match exactly one line.
    fact: String,
    /// Replacement fact text for that line.
    new_fact: String,
}

/// Correct one fact inside a memory topic note in place.
pub(crate) struct MemoryCorrectTool {
    memory: MemoryRuntime,
}

impl MemoryCorrectTool {
    pub(crate) fn new(memory: MemoryRuntime) -> Self {
        Self { memory }
    }
}

#[async_trait]
impl Tool for MemoryCorrectTool {
    fn name(&self) -> &str {
        "memory_correct"
    }

    fn description(&self) -> &str {
        "Correct one fact inside an existing long-term memory topic note in place when the \
         user changes a fact that shares its note with other facts. Pass the note's Vault path \
         or node id, the exact existing `fact` text (it must match one line) and the \
         replacement `new_fact`. The entire matching line is replaced. Preserve any unchanged \
         information on that line. The note keeps its identity, frontmatter, other facts and \
         history; the old fact is suppressed from later automatic capture. The replacement is \
         saved immediately. Never also save the replacement separately. Use `memory_remember` \
         with `supersedes` instead when the whole note \
         is replaced by a new one."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = leveler_tools::tools::schema_of::<CorrectInput>();
        schema["properties"]["path"]["minLength"] = serde_json::json!(1);
        schema["properties"]["fact"]["minLength"] = serde_json::json!(1);
        schema["properties"]["new_fact"]["minLength"] = serde_json::json!(1);
        schema
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: CorrectInput = leveler_tools::tools::parse_input(self.name(), input)?;
        let session = context.session_scope.as_deref();
        if self.memory.config_for(session).rollout == MemoryRollout::Off {
            return Ok(ToolOutput::error(
                "Memory is off in this configuration; nothing was updated.",
            ));
        }
        // The model may request a correction, but cannot supply the human
        // owner's authority to re-establish evidence after Markdown recovery.
        let mindspace = self.memory.mindspace_runtime();
        let actor = mindspace.memory_context(session).await.write_actor();
        match mindspace
            .update_memory_fact(actor, &input.path, &input.fact, &input.new_fact)
            .await
        {
            Ok(outcome) => {
                let status = match outcome.status.as_str() {
                    "applied" => "committed",
                    "unchanged" | "existing" => "already_current",
                    other => other,
                };
                let text = if status == "already_current" {
                    format!(
                        "Memory {} already contains the corrected fact ({}). Later sessions recall the updated fact.",
                        outcome.path, outcome.status
                    )
                } else {
                    format!(
                        "Corrected memory {}: {}. Later sessions recall the updated fact.",
                        outcome.path, outcome.status
                    )
                };
                Ok(ToolOutput::ok(text).with_metadata(serde_json::json!({
                    "kind": "memory_operation",
                    "operation": "correct",
                    "status": status,
                    "path": outcome.path,
                    "node_id": outcome.node_id,
                    "revision_id": outcome.revision_id,
                })))
            }
            Err(error) => Ok(ToolOutput::error(format!("Nothing was updated: {error}"))),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ForgetInput {
    /// The Vault path (for example `06-Memory/Preferences/rust.md`) or node id
    /// of the stored memory note, as shown by recall or the memory list.
    path: String,
    /// The entire matching line is removed, even for a substring match.
    /// Omit only when the user wants the entire note forgotten.
    #[serde(default)]
    fact: Option<String>,
}

/// Invalidate one stored Memory fact or note.
pub(crate) struct MemoryForgetTool {
    memory: MemoryRuntime,
}

impl MemoryForgetTool {
    pub(crate) fn new(memory: MemoryRuntime) -> Self {
        Self { memory }
    }
}

#[async_trait]
impl Tool for MemoryForgetTool {
    fn name(&self) -> &str {
        "memory_forget"
    }

    fn description(&self) -> &str {
        "Invalidate (forget) one stored long-term memory note or a single fact inside a memory \
         topic document that the user asked you to forget. Pass the Vault path or node id shown \
         in the long-term memory section or the memory list (for example \
         `06-Memory/Preferences/rust.md`). The note is tombstoned, removed from the Vault and \
         index, and its text stays suppressed so later capture or Dream cannot resurrect it. \
         When a topic note holds several facts, pass the exact `fact` line to forget only that \
         line. Omitting it or removing the last fact forgets the entire note. If the line also \
         contains an unrelated fact to keep, leave it intact and ask the user before proceeding. \
         It never deletes knowledge documents outside `06-Memory/`, other memory notes or \
         chat history. If the request does not identify one stored item, ask which one instead \
         of guessing."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = leveler_tools::tools::schema_of::<ForgetInput>();
        schema["properties"]["path"]["minLength"] = serde_json::json!(1);
        if let Some(fact) = schema["properties"].get_mut("fact") {
            fact["minLength"] = serde_json::json!(1);
        }
        schema
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::WorkspaceWrite
    }

    async fn execute(
        &self,
        input: serde_json::Value,
        context: ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let input: ForgetInput = leveler_tools::tools::parse_input(self.name(), input)?;
        let session = context.session_scope.as_deref();
        let config = self.memory.config_for(session);
        if config.rollout == MemoryRollout::Off {
            return Ok(ToolOutput::error(
                "Memory is off in this configuration; there is nothing to forget.",
            ));
        }
        match self
            .memory
            .forget_outcome_for_session(session, &input.path, input.fact.as_deref())
            .await
        {
            Ok(report) => {
                let status = if report.already_forgotten {
                    "already_forgotten"
                } else {
                    "forgotten"
                };
                Ok(ToolOutput::ok(format!(
                    "Forgot memory {}: {} Later sessions will not recall it.",
                    input.path, report.message
                ))
                .with_metadata(serde_json::json!({
                    "kind": "memory_operation",
                    "operation": "forget",
                    "status": status,
                    "fact_level": report.fact_level,
                    "path": input.path,
                })))
            }
            Err(error) => Ok(ToolOutput::error(format!("Could not forget: {error}"))),
        }
    }
}
