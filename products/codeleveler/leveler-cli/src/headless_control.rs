//! Headless JSONL control channel.
//!
//! One background stdin reader serves every structured control line when a
//! headless run opts into `--approval-channel jsonl` and/or
//! `--control-channel jsonl`:
//!
//! * `approval_response` — routed to the one pending approval (fail-closed on
//!   id mismatch, malformed JSON, oversize line or EOF);
//! * `steer` / `input` — queued for the running turn and injected as mid-turn
//!   user input at the next model round (the same native steering path the
//!   interactive runtime uses);
//! * `cancel` — cancels the run through the same CancellationToken as SIGINT.
//!
//! Outgoing facts are emitted as JSONL on stdout (`steer_queued`,
//! `steer_delivered`, `control_error`, `cancel_accepted`). The channel is a
//! generic product interface: nothing here is specific to one host.

use std::collections::VecDeque;
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

struct ApprovalWaiter {
    id: String,
    reply: oneshot::Sender<Result<String, String>>,
}

struct State {
    approval: Option<ApprovalWaiter>,
    steer: VecDeque<(String, String)>,
    closed: Option<String>,
    cancellation: Option<CancellationToken>,
    admission_closed: bool,
}

/// Process-wide headless control hub. The CLI runs one headless run per
/// process, so a single reader is the whole stdin ownership model.
pub struct HeadlessControl {
    state: Mutex<State>,
    reader_started: AtomicBool,
    allow_plaintext_steer: AtomicBool,
    steer_consumer: AtomicBool,
}

/// Removes a still-pending approval waiter when the caller drops the
/// registration (e.g. a cancelled decide future), so a late reply can never be
/// misrouted to the next approval.
pub struct ApprovalGuard {
    control: Arc<HeadlessControl>,
    id: String,
}
impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        let mut state = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .approval
            .as_ref()
            .is_some_and(|waiter| waiter.id == self.id)
        {
            state.approval = None;
        }
    }
}

static GLOBAL: OnceLock<Arc<HeadlessControl>> = OnceLock::new();

const MAX_LINE_BYTES: usize = 512 * 1024;
const MAX_STEER_BYTES: usize = 32 * 1024;

static STEER_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn emit(value: serde_json::Value) {
    println!("{value}");
}

impl HeadlessControl {
    fn start() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                approval: None,
                steer: VecDeque::new(),
                closed: None,
                cancellation: None,
                admission_closed: false,
            }),
            reader_started: AtomicBool::new(false),
            allow_plaintext_steer: AtomicBool::new(false),
            steer_consumer: AtomicBool::new(false),
        })
    }

    /// The shared hub. The single stdin reader starts only after the caller
    /// has registered its cancellation token or approval waiter, so early
    /// cancel/approval lines are processed against real state instead of
    /// being dropped by a racing reader.
    pub fn global() -> Arc<Self> {
        GLOBAL.get_or_init(Self::start).clone()
    }

    fn ensure_reader(self: &Arc<Self>) {
        if self.reader_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let reader = self.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("headless-control".into())
            .spawn(move || reader.read_stdin())
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = Some(format!("control reader could not start: {error}"));
            if let Some(waiter) = state.approval.take() {
                let _ = waiter
                    .reply
                    .send(Err("control reader could not start".into()));
            }
            drop(state);
            emit(serde_json::json!({
                "type": "control_error",
                "reason": format!("control reader could not start: {error}"),
            }));
        }
    }

    /// Register the run's cancellation token so a `cancel` control line stops
    /// the same way SIGINT does.
    pub fn set_cancellation(self: &Arc<Self>, token: CancellationToken) {
        if let Ok(mut state) = self.state.lock() {
            state.cancellation = Some(token);
        }
        self.ensure_reader();
    }

    /// Mark that this run actively consumes steer lines. Approval-only JSONL
    /// runs start the stdin reader for approvals but have no steering source,
    /// so a queued steer there would never be delivered.
    pub fn enable_steer(&self) {
        self.steer_consumer.store(true, Ordering::SeqCst);
    }

    /// Match `run --allow-plaintext-secrets`: only an explicit opt-in may send
    /// a detected credential through the headless steer channel.
    pub fn set_steer_plaintext_ack(&self, allow: bool) {
        self.allow_plaintext_steer.store(allow, Ordering::SeqCst);
    }

    fn read_stdin(self: Arc<Self>) {
        use std::io::Read;
        let stdin = std::io::stdin();
        loop {
            let mut bytes = Vec::new();
            let read = {
                let mut lock = stdin.lock();
                // Bound a single line: read up to the cap, then decide.
                let mut limited = (&mut lock).take((MAX_LINE_BYTES + 1) as u64);
                limited.read_until(b'\n', &mut bytes).unwrap_or_default()
            };
            if read == 0 {
                self.close("stdin closed");
                return;
            }
            if bytes.len() > MAX_LINE_BYTES {
                self.close("control line exceeds the maximum size");
                return;
            }
            let line = match String::from_utf8(bytes) {
                Ok(line) => line,
                Err(_) => {
                    emit(serde_json::json!({
                        "type": "control_error",
                        "reason": "control line is not valid UTF-8",
                    }));
                    continue;
                }
            };
            self.dispatch(line.trim());
        }
    }

    fn close(&self, reason: &str) {
        let (waiter, had_cancellation) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = Some(reason.to_string());
            // EOF only stops accepting new control input; already accepted
            // steer lines stay queued for the running turn to deliver.
            (state.approval.take(), state.cancellation.is_some())
        };
        if let Some(waiter) = waiter {
            let _ = waiter.reply.send(Err(reason.to_string()));
        }
        if had_cancellation {
            emit(serde_json::json!({
                "type": "control_closed",
                "reason": reason,
            }));
        }
    }

    fn dispatch(&self, line: &str) {
        if line.is_empty() {
            return;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            emit(serde_json::json!({
                "type": "control_error",
                "reason": "malformed control JSON",
            }));
            return;
        };
        match value["type"].as_str().unwrap_or("") {
            "approval_response" => self.route_approval(value, line),
            "steer" | "input" => self.route_steer(value),
            "cancel" => self.route_cancel(),
            other => {
                emit(serde_json::json!({
                    "type": "control_error",
                    "reason": format!("unknown control type `{other}`"),
                }));
            }
        }
    }

    fn route_approval(&self, value: serde_json::Value, line: &str) {
        let waiter = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(waiter) = state.approval.take() else {
                emit(serde_json::json!({
                    "type": "control_error",
                    "reason": "approval_response arrived with no pending approval",
                }));
                return;
            };
            waiter
        };
        let returned = value["approval_id"].as_str().unwrap_or("");
        let result = if returned.is_empty() || returned == waiter.id {
            Ok(line.to_string())
        } else {
            Err(format!(
                "approval_response id `{returned}` does not match pending approval"
            ))
        };
        let _ = waiter.reply.send(result);
    }

    fn reject_steer(&self, id: &str, reason: impl Into<String>) {
        emit(serde_json::json!({
            "type": "steer_rejected",
            "id": id,
            "reason": reason.into(),
        }));
    }

    fn route_steer(&self, value: serde_json::Value) {
        let text = value["text"]
            .as_str()
            .or_else(|| value["message"].as_str())
            .unwrap_or("");
        let id = value["id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "steer-{}-{}",
                    std::process::id(),
                    STEER_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                )
            });
        if !self.steer_consumer.load(Ordering::SeqCst) {
            self.reject_steer(
                &id,
                "steer is only accepted when --control-channel jsonl is active",
            );
            return;
        }
        if text.trim().is_empty() {
            self.reject_steer(&id, "steer text must not be empty");
            return;
        }
        if text.len() > MAX_STEER_BYTES {
            self.reject_steer(&id, format!("steer text exceeds {MAX_STEER_BYTES} bytes"));
            return;
        }
        let allow_plaintext = self.allow_plaintext_steer.load(Ordering::SeqCst);
        if let Err(reason) =
            leveler_app::secret_input::admit_uninteractive_input(text, allow_plaintext)
        {
            self.reject_steer(&id, reason);
            return;
        }
        // Explicit plaintext opt-in must preserve the operator-provided steer
        // exactly as the run seed does; sanitize only in the default mode.
        let sanitized;
        let text = if allow_plaintext {
            text
        } else {
            sanitized = leveler_core::sanitize_model_visible(text).0;
            sanitized.as_str()
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(reason) = &state.closed {
                self.reject_steer(&id, reason);
                return;
            }
            if state.admission_closed {
                self.reject_steer(&id, "turn input admission is closed");
                return;
            }
            state.steer.push_back((id.clone(), text.to_string()));
        }
        emit(serde_json::json!({
            "type": "steer_queued",
            "id": id,
            "text_len": text.len(),
        }));
    }

    fn route_cancel(&self) {
        let token = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.cancellation.clone()
        };
        match token {
            Some(token) => {
                token.cancel();
                emit(serde_json::json!({"type": "cancel_accepted"}));
            }
            None => emit(serde_json::json!({
                "type": "control_error",
                "reason": "cancel arrived before the run registered a cancellation token",
            })),
        }
    }

    /// Register the waiter for the next `approval_response` BEFORE emitting
    /// the request so an immediate reply cannot arrive with no waiter.
    /// Fail-closed: EOF/closed channel, mismatched id and malformed JSON all
    /// produce `Err`.
    pub fn register_approval(
        self: &Arc<Self>,
        id: String,
    ) -> Result<(oneshot::Receiver<Result<String, String>>, ApprovalGuard), String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(reason) = &state.closed {
                return Err(reason.clone());
            }
            state.approval = Some(ApprovalWaiter {
                id: id.clone(),
                reply: tx,
            });
        }
        self.ensure_reader();
        Ok((
            rx,
            ApprovalGuard {
                control: self.clone(),
                id,
            },
        ))
    }

    fn has_pending_steers(&self) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .steer
            .is_empty()
    }

    fn close_admission_if_drained(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.steer.is_empty() {
            return false;
        }
        state.admission_closed = true;
        true
    }

    fn take_steers(&self) -> Vec<String> {
        let items: Vec<(String, String)> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.steer.drain(..).collect()
        };
        items
            .into_iter()
            .map(|(id, text)| {
                // This is the exact round boundary where the executor asked
                // for mid-turn input: the text enters the current turn's
                // transcript before the next model request.
                emit(serde_json::json!({
                    "type": "steer_delivered",
                    "id": id,
                    "text_len": text.len(),
                }));
                text
            })
            .collect()
    }
}

/// SteeringSource over the headless control hub. Delivered input is appended
/// as an ordinary user message in the running turn (non-journalled id), which
/// is exactly what the interactive runtime's SessionSteering delivers.
pub struct ControlSteering {
    control: Arc<HeadlessControl>,
}

impl ControlSteering {
    pub fn new() -> Self {
        let control = HeadlessControl::global();
        control.enable_steer();
        Self { control }
    }
}

impl leveler_agent::SteeringSource for ControlSteering {
    fn take_pending(&self) -> Vec<String> {
        self.control.take_steers()
    }

    fn try_close_input_admission(
        &self,
        _cancellation: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<bool, leveler_engine::ports::PortError>>
                + Send
                + '_,
        >,
    > {
        let pending = self.control.has_pending_steers();
        let drained = if pending {
            false
        } else {
            self.control.close_admission_if_drained()
        };
        Box::pin(async move { Ok(drained) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control() -> Arc<HeadlessControl> {
        let hub = HeadlessControl::start();
        hub.enable_steer();
        hub
    }

    #[test]
    fn steer_is_queued_and_survives_stdin_eof_until_delivered() {
        let hub = control();
        hub.dispatch(r#"{"type":"steer","id":"s1","text":"add boundary"}"#);
        assert_eq!(
            hub.state.lock().unwrap().steer.len(),
            1,
            "valid steer must queue"
        );
        hub.close("stdin closed");
        assert_eq!(
            hub.state.lock().unwrap().steer.len(),
            1,
            "EOF must not discard accepted steer"
        );
        let steering = ControlSteering {
            control: hub.clone(),
        };
        assert_eq!(
            steering.control.take_steers(),
            vec!["add boundary".to_string()]
        );
        assert!(!hub.has_pending_steers());
    }

    #[test]
    fn detected_credentials_are_rejected_unless_plaintext_is_opted_in() {
        let hub = control();
        hub.set_steer_plaintext_ack(false);
        hub.dispatch(r#"{"type":"steer","text":"密码：sk-2f8a1c9e4b7d6a5f3e2c1b0a"}"#);
        assert!(hub.state.lock().unwrap().steer.is_empty());
        hub.set_steer_plaintext_ack(true);
        hub.dispatch(r#"{"type":"steer","text":"密码：sk-2f8a1c9e4b7d6a5f3e2c1b0a"}"#);
        {
            let state = hub.state.lock().unwrap();
            assert_eq!(state.steer.len(), 1);
            assert_eq!(
                state.steer.front().unwrap().1,
                "密码：sk-2f8a1c9e4b7d6a5f3e2c1b0a",
                "explicit plaintext opt-in must preserve the operator steer text"
            );
        }
    }

    #[tokio::test]
    async fn admission_close_waits_for_pending_steers_and_rejects_late_ones() {
        let hub = control();
        hub.dispatch(r#"{"type":"steer","text":"first"}"#);
        let steering = ControlSteering {
            control: hub.clone(),
        };
        let token = CancellationToken::new();
        assert!(
            !leveler_agent::SteeringSource::try_close_input_admission(&steering, token.clone())
                .await
                .unwrap()
        );
        hub.dispatch(r#"{"type":"steer","text":"second"}"#);
        assert_eq!(hub.take_steers().len(), 2);
        assert!(
            leveler_agent::SteeringSource::try_close_input_admission(&steering, token.clone())
                .await
                .unwrap()
        );
        hub.dispatch(r#"{"type":"steer","text":"late"}"#);
        assert!(hub.state.lock().unwrap().steer.is_empty());
    }
}
