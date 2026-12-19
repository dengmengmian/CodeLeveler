//! A recorder is scoped to one turn. The background task list already
//! supports session-scoped cancellation without a process id.
use super::*;
use leveler_client_protocol::UiActiveBackgroundTask;
use leveler_tools::tools::{RecordingActivity, RecordingState};
use std::time::Instant;

const PROGRAM: &str = "computer_record";

struct Live {
    started: Instant,
    target: String,
    cancel: CancellationToken,
}

#[derive(Clone, Default)]
pub(super) struct LiveRecordings(Arc<Mutex<HashMap<(SessionId, String), Live>>>);

impl LiveRecordings {
    pub(super) fn insert(
        &self,
        session: SessionId,
        id: String,
        target: String,
        cancel: CancellationToken,
    ) {
        self.0.lock().unwrap().insert(
            (session, id),
            Live {
                started: Instant::now(),
                target,
                cancel,
            },
        );
    }

    pub(super) fn cancel(&self, session: SessionId, task_id: String) -> Result<(), ClientError> {
        let tasks = self.0.lock().unwrap();
        let active = tasks
            .get(&(session, task_id))
            .filter(|live| !live.cancel.is_cancelled())
            .ok_or_else(|| {
                ClientError::Runtime("no cancellable recording for this session".into())
            })?;
        active.cancel.cancel();
        Ok(())
    }

    pub(super) fn track(
        &self,
        session: SessionId,
        activity: RecordingActivity,
        events: crate::event_bridge::RuntimeEventSender,
    ) {
        if activity.owner != session.as_str() {
            tracing::warn!("recording owner does not match steering session");
            return;
        }
        let task_id = format!("recording-{}", activity.id);
        let target = format!("{} · 停止将丢弃未保存的视频", activity.target);
        self.insert(
            session.clone(),
            task_id.clone(),
            target.clone(),
            activity.cancel.clone(),
        );
        let _ = events.send(RuntimeEvent::BackgroundTaskStarted {
            task_id: task_id.clone(),
            program: PROGRAM.into(),
            args: vec![target],
            pid: None,
        });
        let active = self.clone();
        tokio::spawn(async move {
            let result = activity.finished().await;
            let Some(live) = active.0.lock().unwrap().remove(&(session, task_id.clone())) else {
                return;
            };
            let duration_ms = live.started.elapsed().as_millis() as u64;
            let output = match &result {
                Some(r) => format!(
                    "Recording {:?}, {} ms, {} bytes",
                    r.state, r.duration_ms, r.bytes
                ),
                None => "Recording outcome unknown".into(),
            };
            let event = match result {
                Some(r)
                    if r.state == RecordingState::Cancelled
                        || (r.state == RecordingState::Completed
                            && r.finalized
                            && r.path.is_some()
                            && r.bytes > 0) =>
                {
                    RuntimeEvent::BackgroundTaskExited {
                        task_id,
                        exit_code: None,
                        duration_ms,
                        ok: r.state == RecordingState::Completed,
                        stopped: r.state == RecordingState::Cancelled,
                        output,
                    }
                }
                _ => RuntimeEvent::BackgroundTaskUnknown {
                    task_id,
                    duration_ms,
                    output,
                },
            };
            let _ = events.send(event);
        });
    }

    pub(super) fn extend(
        &self,
        session: &SessionId,
        mut tasks: Vec<UiActiveBackgroundTask>,
    ) -> Vec<UiActiveBackgroundTask> {
        for ((owner, id), live) in self.0.lock().unwrap().iter() {
            if owner == session {
                tasks.push(UiActiveBackgroundTask {
                    task_id: id.clone(),
                    program: PROGRAM.into(),
                    args: vec![live.target.clone()],
                    elapsed_ms: live.started.elapsed().as_millis() as u64,
                    pid: None,
                    ready_evidence: None,
                    lifetime: None,
                });
            }
        }
        tasks
    }
}
