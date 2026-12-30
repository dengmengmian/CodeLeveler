//! Model-facing Memory fact tools.
//!
//! `memory_remember` records an explicit remember request immediately as a
//! Memory observation in the chosen scope; `memory_forget` invalidates one
//! stored Memory fact through the same tombstone path the UI uses. Both tools
//! belong to Memory, which is authoritative regardless of whether MindSpace
//! knowledge governance is enabled; neither tool writes or deletes MindSpace
//! Vault documents.

use async_trait::async_trait;
use leveler_execution::RiskLevel;
use leveler_memory::config::MemoryRollout;
use leveler_tools::{Tool, ToolContext, ToolError, ToolOutput};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::{MemoryRuntime, WORKSPACE_EPHEMERAL_MESSAGE};

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum MemoryScopeArg {
    Global,
    Workspace,
}

impl MemoryScopeArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Workspace => "workspace",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RememberInput {
    /// The durable fact or preference to store, stated as one concise sentence.
    content: String,
    /// Where the fact applies: `global` for cross-project personal preferences,
    /// `workspace` for facts that belong to this project only.
    scope: MemoryScopeArg,
}

/// Store one explicit Memory fact immediately.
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
        "Store one explicit long-term memory fact or preference that the user asked you to \
         remember now. It is saved immediately as a Memory observation in `global` scope \
         (personal preferences that follow the user across projects) or `workspace` scope \
         (facts that belong to this project only) and becomes recallable in later sessions \
         without any knowledge-document approval. When the user updates, negates or replaces \
         an already remembered fact, first invalidate the old fact with `memory_forget` \
         (using the scope and relative path shown in the Cross-session memory index or \
         Pending memory observations) and then store the new fact, so conflicting preferences \
         never stay active together. Do not call it for facts the user did not ask to \
         remember; automatic capture handles ordinary conversation. To curate an existing \
         Markdown topic instead, read and edit the topic file directly."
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
        if !config.can_capture() {
            return Ok(ToolOutput::error(
                "Memory capture is paused for this session; nothing was saved.",
            ));
        }
        let scope = input.scope.as_str();
        match self.memory.remember_in_scope(scope, &input.content).await {
            Ok(Some(path)) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Ok(ToolOutput::ok(format!(
                    "Saved to {scope} memory: {name}. This fact is now recallable in matching sessions."
                )))
            }
            Ok(None) => Ok(ToolOutput::error("Nothing was saved: the note is empty.")),
            Err(error) => Ok(ToolOutput::error(format!("Nothing was saved: {error}"))),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ForgetInput {
    /// Which Memory scope the stored fact lives in.
    scope: MemoryScopeArg,
    /// The relative path exactly as shown in the Cross-session memory index,
    /// for example `topics/preferences.md` or `observations/_inbox/<file>.md`.
    path: String,
}

/// Invalidate one stored Memory fact or topic.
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
        "Invalidate (forget) one stored Memory fact or curated topic that the user asked you \
         to forget. Use the scope and relative path shown in the Cross-session memory index \
         or Pending memory observations section. The Memory file is tombstoned and removed \
         from the index, so later sessions no longer recall it. It never deletes MindSpace \
         knowledge documents, other memory files, or chat history. If the user's request \
         does not identify one stored item, ask which one they mean instead of guessing."
    }

    fn requires_workspace(&self) -> bool {
        false
    }

    fn input_schema(&self) -> serde_json::Value {
        let mut schema = leveler_tools::tools::schema_of::<ForgetInput>();
        schema["properties"]["path"]["minLength"] = serde_json::json!(1);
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
        let scope = input.scope.as_str();
        if scope == "workspace" && self.memory.is_workspace_ephemeral() {
            return Ok(ToolOutput::error(WORKSPACE_EPHEMERAL_MESSAGE));
        }
        let preview = self.memory.read_ui_file(scope, &input.path).await;
        if let Some(error) = preview.error.as_deref() {
            return Ok(ToolOutput::error(format!("Could not forget: {error}")));
        }
        if preview.content_hash.is_empty() {
            return Ok(ToolOutput::error(
                "Could not forget: the stored file is too large to bind a deletion to.",
            ));
        }
        let result = self
            .memory
            .forget_ui_file(scope, &input.path, &preview.content_hash)
            .await;
        if result.ok {
            Ok(ToolOutput::ok(format!(
                "Forgot {scope}/{}: {} Later sessions will not recall it.",
                input.path, result.message
            )))
        } else {
            Ok(ToolOutput::error(result.message))
        }
    }
}
