//! A recording belongs to this turn's tool instance. The opaque id names
//! one generation, never the current recording of whichever session calls.
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use leveler_cua::recording::{
    RecordingSession, RecordingStartError, RecordingState, RecordingStatus, RecordingTarget,
};
use leveler_execution::RiskLevel;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::computer::{CancelBridge, branch};
use crate::tool::{Tool, ToolContext, ToolError, ToolOutput};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Start {
        window: Option<u64>,
        pid: Option<u32>,
        display: Option<u32>,
        path: String,
        max_seconds: u32,
    },
    Status {
        recording_id: String,
    },
    Stop {
        recording_id: String,
    },
    Cancel {
        recording_id: String,
    },
}

static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "type":"object", "additionalProperties":false, "required":["action"],
        "properties":{
            "action":{"type":"string","enum":["start","status","stop","cancel"]},
            "window":{"type":"integer","minimum":1,"maximum":u32::MAX},
            "pid":{"type":"integer","minimum":1,"maximum":i32::MAX},
            "display":{"type":"integer","minimum":1,"maximum":u32::MAX},
            "max_seconds":{"type":"integer","minimum":1,"maximum":3600},
            "path":{"type":"string","minLength":5,"maxLength":4096,"pattern":"\\.[mM][pP]4$"},
            "recording_id":{"type":"string","minLength":1,"maxLength":128}
        },
        "oneOf":[
            branch("start",&["window","pid","path","max_seconds"],&[]),
            branch("start",&["display","path","max_seconds"],&[]),
            branch("status",&["recording_id"],&[]),
            branch("stop",&["recording_id"],&[]),
            branch("cancel",&["recording_id"],&[])
        ]
    })
});

static VALIDATOR: LazyLock<jsonschema::Validator> =
    LazyLock::new(|| jsonschema::validator_for(&SCHEMA).expect("valid recording schema"));

/// A call can operate an existing recorder without publishing its file.
/// Only the first observed, fully verified publication attests to a write.
#[derive(Clone, Copy, Debug, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingEffect {
    Rejected,
    Executed,
    Published,
    Unknown,
}

fn rejected(message: impl Into<String>) -> ToolOutput {
    ToolOutput::error(message.into())
        .with_metadata(json!({"recording_effect": RecordingEffect::Rejected}))
}

#[derive(Default)]
pub struct ComputerRecordTool {
    #[cfg(target_os = "macos")]
    computer: Option<Arc<leveler_cua::ComputerUse>>,
    current: Mutex<Option<Handle>>,
}

struct Handle {
    id: String,
    owner: String,
    writer: String,
    start_call: Option<Arc<str>>,
    path: String,
    session: Arc<RecordingSession>,
    reported: bool,
    owner_cancel: CancellationToken,
    watcher: tokio::task::JoinHandle<()>,
    terminal: tokio::sync::watch::Sender<Option<RecordingStatus>>,
}

/// A session-scoped observer may request cancellation. It cannot extend the
/// recording lifetime, change its target or choose another output path.
pub struct RecordingActivity {
    pub owner: String,
    pub id: String,
    pub target: String,
    pub cancel: CancellationToken,
    terminal: tokio::sync::watch::Receiver<Option<RecordingStatus>>,
}

impl RecordingActivity {
    pub async fn finished(mut self) -> Option<RecordingStatus> {
        let status = self.terminal.wait_for(Option::is_some).await.ok()?;
        status.clone()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.watcher.abort();
        let status = self.session.status();
        if status.is_terminal() {
            self.terminal.send_replace(Some(status));
        }
    }
}

impl ComputerRecordTool {
    #[cfg(target_os = "macos")]
    pub fn new(computer: &Arc<leveler_cua::ComputerUse>) -> Self {
        Self {
            computer: Some(computer.clone()),
            ..Self::default()
        }
    }
    pub async fn activity(&self, ctx: &ToolContext, id: &str) -> Option<RecordingActivity> {
        let slot = self.current.lock().await;
        let h = slot.as_ref().filter(|h| h.matches(ctx, id))?;
        let target = match h.session.status().target {
            RecordingTarget::Window { id, pid } => format!("window {id} (pid {pid})"),
            RecordingTarget::Display { id } => format!("display {id}"),
        };
        Some(RecordingActivity {
            owner: h.owner.clone(),
            id: h.id.clone(),
            target,
            cancel: h.owner_cancel.clone(),
            terminal: h.terminal.subscribe(),
        })
    }

    /// Preserve the same discard-on-drop contract at a turn boundary. A
    /// publication that already won the race still belongs in the receipt.
    pub async fn settle_turn(&self, ctx: &ToolContext) -> Result<Option<ToolOutput>, ToolError> {
        let mut slot = self.current.lock().await;
        let Some(h) = slot
            .as_mut()
            .filter(|h| h.matches(ctx, &h.id) && !h.reported)
        else {
            return Ok(None);
        };
        let session = h.session.clone();
        let status = tokio::task::spawn_blocking(move || session.cancel())
            .await
            .map_err(join_error)?;
        if !status.is_terminal() {
            return Err(ToolError::Io("recording termination unconfirmed".into()));
        }
        let mut receipt = h.result(status);
        if let Some(call) = &h.start_call {
            receipt.metadata["start_call"] = json!(call.as_ref());
        }
        Ok(Some(receipt))
    }

    /// This branch can only act on a previously authorized immutable target.
    /// It accepts neither a new destination nor a new capture scope.
    pub fn is_control(input: &Value) -> bool {
        input.get("recording_id").is_some() && VALIDATOR.is_valid(input)
    }

    /// Approval reuse is narrower than the control schema. Dispatch checks
    /// this identity again under the slot lock before accessing the session.
    pub fn owns_control(&self, input: &Value, ctx: &ToolContext) -> bool {
        Self::is_control(input)
            && self.current.try_lock().is_ok_and(|slot| {
                slot.as_ref().is_some_and(|h| {
                    h.matches(ctx, input["recording_id"].as_str().unwrap_or_default())
                })
            })
    }
}

impl Handle {
    fn matches(&self, ctx: &ToolContext, id: &str) -> bool {
        self.owner == ctx.session_scope() && self.writer == ctx.writer_scope() && self.id == id
    }

    fn result(&mut self, status: RecordingStatus) -> ToolOutput {
        let published = status.path.is_some();
        let mut report = json!(status);
        report["recording_id"] = json!(self.id);
        report["path"] = if published {
            json!(self.path)
        } else {
            Value::Null
        };
        let mut metadata = json!({"recording":report});
        let first_publication = published && !self.reported;
        if status.is_terminal() {
            self.reported = true;
            self.terminal.send_replace(Some(status.clone()));
        }
        if first_publication {
            metadata["modified_files"] = json!([self.path]);
        }
        let effect = match status.state {
            RecordingState::Completed
                if first_publication && status.finalized && status.bytes > 0 =>
            {
                RecordingEffect::Published
            }
            RecordingState::Completed if !published || !status.finalized || status.bytes == 0 => {
                RecordingEffect::Unknown
            }
            RecordingState::Failed | RecordingState::Partial => RecordingEffect::Unknown,
            _ => RecordingEffect::Executed,
        };
        metadata["recording_effect"] = json!(effect);
        let result = match status.state {
            RecordingState::Failed | RecordingState::Partial => {
                ToolOutput::error(report.to_string())
            }
            _ => ToolOutput::ok(report.to_string()),
        };
        result.with_metadata(metadata)
    }
}

#[async_trait]
impl Tool for ComputerRecordTool {
    fn name(&self) -> &'static str {
        "computer_record"
    }

    fn description(&self) -> &'static str {
        "Record a local silent MP4 for this turn. Start with a window and its pid from windows, \
         or one display id from availability. Use a new .mp4 path in an existing directory and \
         max_seconds (1-3600). Use the returned recording_id to check status, stop and finalize, \
         or cancel and discard. Stop before ending the turn. Never infer completion from start."
    }

    fn risk(&self) -> RiskLevel {
        RiskLevel::Destructive
    }
    fn mutates_files(&self) -> bool {
        true
    }
    fn exact_call_consent(&self) -> bool {
        true
    }
    fn input_schema(&self) -> Value {
        SCHEMA.clone()
    }

    fn approval_reason(&self, input: &Value, _: &ToolContext) -> Option<String> {
        if input["action"] != "start" {
            return None;
        }
        let target = if let Some(window) = input["window"].as_u64() {
            format!("window {window} (pid {})", input["pid"].as_u64()?)
        } else {
            format!("entire display {}", input["display"].as_u64()?)
        };
        Some(format!(
            "Record {target} without audio for up to {}s to {:?}",
            input["max_seconds"].as_u64()?,
            input["path"].as_str()?
        ))
    }

    async fn execute(
        &self,
        args: Value,
        ctx: ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        if !VALIDATOR.is_valid(&args) {
            return Ok(rejected(
                "Expected one recording target, a new .mp4 path and max_seconds, or an action with its recording_id.",
            ));
        }
        let input: Input = super::parse_input(self.name(), args)?;
        let mut slot = self.current.lock().await;
        if cancel.is_cancelled() {
            return Ok(rejected("recording request cancelled"));
        }
        if let Input::Start {
            window,
            pid,
            display,
            path,
            max_seconds,
        } = input
        {
            if let Some(h) = slot.as_ref() {
                let status = h.session.status();
                if !status.is_terminal() {
                    return Ok(rejected("a recording is already in progress"));
                }
                if status.path.is_some() && !h.reported {
                    return Ok(rejected(
                        "a previous recording has an unreported file. Check its status before starting another",
                    ));
                }
            }
            if let Some(reason) = ctx.write_path_denied(&path) {
                return Ok(rejected(reason));
            }
            let destination = match ctx
                .execution_workspace()?
                .resolve_for_write(&path, &ctx.write_scope())
            {
                Ok(path) => path,
                Err(error) => return Ok(rejected(error.to_string())),
            };
            // A dangling link is an existing output too. Never follow it to
            // publish the recording under a different name.
            let named = ctx.require_workspace()?.root().join(&path);
            if named.symlink_metadata().is_ok() {
                return Ok(rejected("recording output already exists"));
            }
            let target = match (window, pid, display) {
                (Some(id), Some(pid), None) => RecordingTarget::Window { id, pid },
                (None, None, Some(id)) => RecordingTarget::Display { id },
                _ => return Ok(rejected("ambiguous recording target")),
            };
            let bridge = CancelBridge::new(cancel.clone());
            let flag = bridge.cancel.clone();
            let lease = match &ctx.execution.output_lease {
                Some((bound, _)) if *bound != destination => {
                    return Ok(rejected("recording destination changed after admission"));
                }
                Some((_, guard)) => Some(guard.clone()),
                None => None,
            };
            #[cfg(target_os = "macos")]
            let computer = self.computer.clone();
            let start = tokio::task::spawn_blocking(move || {
                #[cfg(target_os = "macos")]
                {
                    let host = computer.as_ref().and_then(|c| c.host_executable());
                    // ScreenCaptureKit snapshots window exclusions when the stream starts.
                    // Prepare the shared action worker even when recording is the first tool.
                    if host.is_some()
                        && matches!(target, RecordingTarget::Display { .. })
                        && let Some(computer) = computer
                    {
                        computer
                            .availability()
                            .map_err(|error| RecordingStartError::Rejected(error.to_string()))?;
                    }
                    RecordingSession::start_on_host(
                        host,
                        target,
                        &destination,
                        max_seconds,
                        flag,
                        lease,
                    )
                }
                #[cfg(not(target_os = "macos"))]
                RecordingSession::start_with_lease(target, &destination, max_seconds, flag, lease)
            });
            let session = match start.await.map_err(join_error)? {
                Ok(session) => Arc::new(session),
                Err(RecordingStartError::Rejected(reason)) => return Ok(rejected(reason)),
                Err(RecordingStartError::Unknown(reason)) => {
                    return Ok(ToolOutput::error(reason)
                        .with_metadata(json!({"recording_effect":RecordingEffect::Unknown})));
                }
            };
            drop(bridge);
            let owner_cancel = cancel.child_token();
            let cancel = owner_cancel.clone();
            let weak = Arc::downgrade(&session);
            let (terminal, _) = tokio::sync::watch::channel(None);
            let notification = terminal.clone();
            let watcher = tokio::spawn(async move {
                let mut cancellation_sent = false;
                loop {
                    tokio::select! {
                        _ = cancel.cancelled(), if !cancellation_sent => {
                            cancellation_sent = true;
                            if let Some(active) = weak.upgrade()
                                && let Ok(status) = tokio::task::spawn_blocking(move || active.cancel()).await
                                && status.is_terminal()
                            {
                                notification.send_replace(Some(status));
                                return;
                            }
                            // The native close can exceed cancel's bounded wait.
                            // Keep observing until a terminal state or handle drop.
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(150)) => {
                            let Some(active) = weak.upgrade() else { return };
                            let status = active.status();
                            if status.is_terminal() {
                                notification.send_replace(Some(status));
                                return;
                            }
                        }
                    }
                }
            });
            let handle = slot.insert(Handle {
                reported: false,
                id: leveler_core::new_uuid_string(),
                owner: ctx.session_scope().into(),
                writer: ctx.writer_scope().into(),
                start_call: ctx.tool_call_scope.clone(),
                session,
                path,
                owner_cancel,
                watcher,
                terminal,
            });
            // A delayed startup poll can race a publication. Retain the
            // handle before any await and report what actually happened.
            let status = if handle.owner_cancel.is_cancelled() {
                let active = handle.session.clone();
                tokio::task::spawn_blocking(move || active.cancel())
                    .await
                    .map_err(join_error)?
            } else {
                handle.session.status()
            };
            return Ok(handle.result(status));
        }
        let id = match &input {
            Input::Status { recording_id }
            | Input::Stop { recording_id }
            | Input::Cancel { recording_id } => recording_id,
            Input::Start { .. } => unreachable!(),
        };
        let Some(handle) = slot.as_mut().filter(|h| h.matches(&ctx, id)) else {
            return Ok(rejected("recording unavailable in this turn"));
        };
        let session = handle.session.clone();
        let owner_cancel = handle.owner_cancel.clone();
        let status = tokio::task::spawn_blocking(move || match input {
            _ if owner_cancel.is_cancelled() => session.cancel(),
            Input::Stop { .. } => session.stop(),
            Input::Cancel { .. } => session.cancel(),
            _ => session.status(),
        })
        .await
        .map_err(join_error)?;
        Ok(handle.result(status))
    }
}

fn join_error(error: tokio::task::JoinError) -> ToolError {
    ToolError::Io(format!("recording worker failed: {error}"))
}
