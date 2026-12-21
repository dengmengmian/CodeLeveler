//! Native desktop observation and control as one capability.
//!
//! Adapted in part from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI,
//! Inc.): cua-driver-core/src/tool.rs (DesktopLane/admission) and
//! platform-macos/src/tools/invoke_menu.rs (PressAdmission).
//!
//! The crate owns the platform backends, the observation generation and the
//! element references. It does not own an agent loop, a session, an approval
//! decision or a tool surface: those stay with the runtime and `leveler-tools`.
//!
//! One process-lived worker thread serializes every platform call. Serializing
//! GUI work is a correctness property, not a performance shortcut: two actions
//! racing on the same window cannot both claim the observation they acted on.
//!
//! Observation state is per session. Two sessions may drive the desktop at the
//! same time; one session's tree observation must not invalidate another's
//! references. The caller passes a stable session scope on every call.

mod backend;
mod capture_registry;
#[cfg(any(target_os = "macos", windows))]
mod engine;
mod error;
pub mod recording;
mod state;
mod types;

#[cfg(any(target_os = "macos", windows))]
mod platform {
    pub(crate) use crate::engine as imp;
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    pub(crate) use crate::unsupported as imp;
}

#[cfg(not(any(target_os = "macos", windows)))]
mod unsupported {
    use crate::backend::{Backend, Unavailable};

    pub(crate) const NAME: &str = "unsupported";

    pub(crate) fn init_thread() {}

    pub(crate) fn shutdown_thread() {}

    pub(crate) fn new_backend(_: Option<std::path::PathBuf>) -> Box<dyn Backend> {
        Box::new(Unavailable::new(format!(
            "native desktop control is not implemented on {}",
            std::env::consts::OS
        )))
    }
}

use backend::Admission;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use error::{CuaError, CuaResult, PermissionKind};
use state::ObservationState;
pub use types::{
    ActOutcome, ActRequest, ActStatus, AppInfo, Availability, Bounds, ElementInfo, Modifier,
    MouseButton, Observation, PermissionState, Point, Screenshot, WindowInfo, validate_app_id,
    validate_frame, validate_menu_path,
};
use types::{ActionKind, Node, ResolvedAction};

const APPS_TIMEOUT: Duration = Duration::from_secs(10);
const TREE_TIMEOUT: Duration = Duration::from_secs(30);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(30);
const ACT_TIMEOUT: Duration = Duration::from_secs(30);

pub struct ComputerUse {
    inner: Mutex<Inner>,
    instance: u64,
}

struct Inner {
    input_lock: Option<PathBuf>,
    host_executable: Option<PathBuf>,
    tx: Option<Sender<Request>>,
    sessions: HashMap<String, ObservationState>,
    /// Leveler session scopes mapped to process-unique engine session labels.
    scope_sessions: HashMap<String, String>,
    /// Per-instance prefix so labels never collide across `ComputerUse` instances
    /// sharing the process-wide driver.
    session_prefix: String,
}

struct Request {
    input_lock: Option<PathBuf>,
    session: String,
    kind: RequestKind,
    admission: Arc<Admission>,
    reply: SyncSender<CuaResult<Response>>,
}

enum RequestKind {
    Availability,
    Apps,
    Windows {
        app: Option<String>,
    },
    Tree {
        window: u64,
        depth: u32,
        max_nodes: u32,
    },
    Screenshot {
        window: Option<u64>,
        expected: Option<state::ObservedWindow>,
    },
    Verify {
        window: u64,
        pid: u32,
        check: serde_json::Value,
    },
    Act(ResolvedAction),
}

enum Response {
    Availability(Availability),
    Apps(Vec<AppInfo>),
    Windows(Vec<WindowInfo>),
    Tree {
        window: WindowInfo,
        root: Node,
        truncated: bool,
    },
    Screenshot(Screenshot),
    Verification(serde_json::Value),
    Act(ActOutcome),
}

impl Default for ComputerUse {
    fn default() -> Self {
        Self::new()
    }
}

impl ComputerUse {
    pub fn new() -> Self {
        static NEXT_INSTANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let instance = NEXT_INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            inner: Mutex::new(Inner {
                input_lock: None,
                host_executable: None,
                tx: None,
                sessions: HashMap::new(),
                scope_sessions: HashMap::new(),
                session_prefix: format!("lv-{instance:x}-"),
            }),
            instance,
        }
    }

    fn util_session(&self) -> String {
        format!("lv-{}-util", self.instance)
    }

    /// Share the input lock with other local hosts, even with distinct product homes.
    /// An absent home leaves a relative path, which fails closed on dispatch.
    pub fn for_current_user() -> Self {
        Self::new().with_input_lock(Self::input_lock_path())
    }

    /// Configure the installed macOS host before starting the desktop worker.
    #[cfg(target_os = "macos")]
    pub fn with_host_executable(mut self, path: PathBuf) -> Self {
        self.inner.get_mut().unwrap().host_executable = Some(path);
        self
    }

    #[cfg(target_os = "macos")]
    pub fn host_executable(&self) -> Option<PathBuf> {
        self.lock().host_executable.clone()
    }

    pub fn recording_displays(&self) -> Result<Vec<u32>, String> {
        #[cfg(target_os = "macos")]
        if let Some(host) = self.host_executable() {
            return recording::host_displays(&host);
        }
        recording::displays()
    }

    fn input_lock_path() -> PathBuf {
        std::env::home_dir()
            .unwrap_or_default()
            .join(".leveler-computer-use/input.lock")
    }

    /// Hold this file throughout an embedded SDK action to serialize it with native hosts.
    pub fn acquire_input(cancel: Arc<AtomicBool>) -> CuaResult<std::fs::File> {
        Admission::new(Instant::now() + ACT_TIMEOUT, cancel).lock_input(&Self::input_lock_path())
    }

    /// Coordinate input across hosts sharing a trusted private directory.
    /// Only a worker about to perform an action opens the lock file.
    pub fn with_input_lock(self, path: PathBuf) -> Self {
        self.lock().input_lock = Some(path);
        self
    }

    /// Whether this build has a native backend at all. It says nothing about
    /// the current TCC grant or the presence of a graphical session; those are
    /// call-time facts reported by [`Self::availability`].
    pub const fn platform_supported() -> bool {
        cfg!(any(target_os = "macos", windows))
    }

    pub fn availability(&self) -> CuaResult<Availability> {
        match self.call_read(
            self.util_session(),
            RequestKind::Availability,
            APPS_TIMEOUT,
            None,
        )? {
            Response::Availability(value) => Ok(value),
            _ => Err(unexpected("availability")),
        }
    }

    pub fn apps(&self) -> CuaResult<Vec<AppInfo>> {
        match self.call_read(self.util_session(), RequestKind::Apps, APPS_TIMEOUT, None)? {
            Response::Apps(value) => Ok(value),
            _ => Err(unexpected("apps")),
        }
    }

    pub fn windows(&self, scope: &str, app: Option<&str>) -> CuaResult<Vec<WindowInfo>> {
        let cancel = Arc::new(AtomicBool::new(false));
        let admission = Arc::new(Admission::new(Instant::now() + APPS_TIMEOUT, cancel));
        let mut inner = admission.lock(&self.inner)?;
        let session = inner.vendor_session(scope);
        let windows = match inner.call_admitted(
            session,
            RequestKind::Windows {
                app: app.map(str::to_string),
            },
            admission,
        )? {
            Response::Windows(value) => value,
            _ => return Err(unexpected("windows")),
        };
        inner.state(scope).record_windows(&windows);
        Ok(windows)
    }

    /// Read one window's accessibility tree. The returned references are valid
    /// until the same session's next tree observation, and every action
    /// re-validates them against the live UI.
    pub fn observe_window(
        &self,
        scope: &str,
        window: u64,
        depth: u32,
        max_nodes: u32,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CuaResult<Observation> {
        let cancel = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let admission = Arc::new(Admission::new(Instant::now() + TREE_TIMEOUT, cancel));
        let mut inner = admission.lock(&self.inner)?;
        let session = inner.vendor_session(scope);
        let (window, root, truncated) = match inner.call_admitted(
            session,
            RequestKind::Tree {
                window,
                depth: depth.clamp(1, 8),
                max_nodes: max_nodes.clamp(20, 800),
            },
            admission,
        )? {
            Response::Tree {
                window,
                root,
                truncated,
            } => (window, root, truncated),
            _ => return Err(unexpected("tree")),
        };
        let node_count = root.node_count();
        let state = inner.state(scope);
        let generation = state.begin_tree();
        let root = state.register_tree(generation, &window, &root);
        Ok(Observation {
            window,
            root,
            node_count,
            truncated,
        })
    }

    /// Resolve the original observation before a side effect, even if the
    /// action subsequently closes the window or invalidates a reference.
    pub fn verification_target(
        &self,
        scope: &str,
        window: Option<u64>,
        reference: Option<&str>,
    ) -> CuaResult<(u64, u32)> {
        let inner = self.lock();
        let state = inner.sessions.get(scope).ok_or_else(|| {
            CuaError::InvalidAction("observe the target window in this session first".into())
        })?;
        let id = match reference {
            Some(reference) => state.resolve(reference)?.window,
            None => window
                .ok_or_else(|| CuaError::InvalidAction("verification needs a window".into()))?,
        };
        if window.is_some_and(|w| w != id) {
            return Err(CuaError::InvalidAction(
                "reference belongs to another window".into(),
            ));
        }
        let observed = state
            .observed_window(id)
            .ok_or(CuaError::WindowNotFound(id))?;
        Ok((id, observed.pid))
    }

    pub fn verify(
        &self,
        scope: &str,
        target: (u64, u32),
        check: serde_json::Value,
        cancel: Arc<AtomicBool>,
    ) -> CuaResult<serde_json::Value> {
        let (window, pid) = target;
        let admission = Arc::new(Admission::new(Instant::now() + TREE_TIMEOUT, cancel));
        let mut inner = admission.lock(&self.inner)?;
        if inner
            .state(scope)
            .observed_window(window)
            .is_none_or(|w| w.pid != pid)
        {
            return Err(CuaError::ElementChanged(
                "window owner is no longer bound to this session".into(),
            ));
        }
        let session = inner.vendor_session(scope);
        match inner.call_admitted(
            session,
            RequestKind::Verify { window, pid, check },
            admission,
        )? {
            Response::Verification(value) => Ok(value),
            _ => Err(unexpected("verification")),
        }
    }

    pub fn screenshot(&self, window: Option<u64>) -> CuaResult<Screenshot> {
        self.capture(None, window, Arc::new(AtomicBool::new(false)))
    }

    /// Window captures made on behalf of an agent must match an observation
    /// from the same session. Main-display captures have no window handle.
    pub fn screenshot_cancellable(
        &self,
        scope: &str,
        window: Option<u64>,
        cancel: Arc<AtomicBool>,
    ) -> CuaResult<Screenshot> {
        self.capture(Some(scope), window, cancel)
    }

    fn capture(
        &self,
        scope: Option<&str>,
        window: Option<u64>,
        cancel: Arc<AtomicBool>,
    ) -> CuaResult<Screenshot> {
        let admission = Arc::new(Admission::new(Instant::now() + SCREENSHOT_TIMEOUT, cancel));
        let mut inner = admission.lock(&self.inner)?;
        let session = match scope {
            Some(scope) => inner.vendor_session(scope),
            None => self.util_session(),
        };
        let expected = match (scope, window) {
            (Some(scope), Some(id)) => Some(
                inner
                    .state(scope)
                    .observed_window(id)
                    .cloned()
                    .ok_or_else(|| {
                        CuaError::InvalidAction(
                            "observe this window in the current session before capturing it".into(),
                        )
                    })?,
            ),
            _ => None,
        };
        match inner.call_admitted(
            session,
            RequestKind::Screenshot { window, expected },
            admission.clone(),
        )? {
            Response::Screenshot(mut value) => {
                admission.check()?;
                if let Some(scope) = scope {
                    inner.state(scope).publish_capture(&mut value)?;
                }
                Ok(value)
            }
            _ => Err(unexpected("screenshot")),
        }
    }

    /// Bind the actual dimensions delivered by a trusted image processor.
    /// Do this at most once and before releasing the id to the caller.
    pub fn resize_capture(
        &self,
        scope: &str,
        capture_id: &str,
        width: u32,
        height: u32,
    ) -> CuaResult<()> {
        self.lock()
            .state(scope)
            .resize_capture(capture_id, width, height)
    }

    pub fn act(&self, scope: &str, request: ActRequest, activate: bool) -> CuaResult<ActOutcome> {
        self.act_cancellable(scope, request, activate, Arc::new(AtomicBool::new(false)))
    }

    /// The time budget starts before acquiring the session lock. Cancellation
    /// may prevent a new event but cannot recall a dispatched OS request.
    pub fn act_cancellable(
        &self,
        scope: &str,
        request: ActRequest,
        activate: bool,
        cancel: Arc<AtomicBool>,
    ) -> CuaResult<ActOutcome> {
        self.act_inner(scope, None, request, activate, cancel)
    }

    /// Click or drag in pixels from the latest window screenshot in this
    /// scope. A new screenshot or admitted action retires the prior id.
    pub fn act_on_capture(
        &self,
        scope: &str,
        capture_id: &str,
        request: ActRequest,
        activate: bool,
        cancel: Arc<AtomicBool>,
    ) -> CuaResult<ActOutcome> {
        self.act_inner(scope, Some(capture_id), request, activate, cancel)
    }

    fn act_inner(
        &self,
        scope: &str,
        capture_id: Option<&str>,
        mut request: ActRequest,
        activate: bool,
        cancel: Arc<AtomicBool>,
    ) -> CuaResult<ActOutcome> {
        let mut admission = Admission::new(Instant::now() + ACT_TIMEOUT, cancel);
        let mut inner = admission.lock(&self.inner)?;
        let session = inner.vendor_session(scope);
        let state = inner.state(scope);
        if let Some(id) = capture_id {
            let expires_at = state.project_capture(id, &mut request)?;
            admission.deadline = admission.deadline.min(expires_at);
        }
        let action = resolve_action(state, request, activate)?;
        admission.check()?;
        state.capture = None;
        match inner.call_admitted(session, RequestKind::Act(action), Arc::new(admission))? {
            Response::Act(value) => Ok(value),
            _ => Err(unexpected("act")),
        }
    }

    /// A short label for an approval prompt, from the last observation only.
    /// It never performs I/O and never waits for an in-flight desktop call, so
    /// it is safe to call while admission is deciding.
    pub fn target_label(
        &self,
        scope: &str,
        window: Option<u64>,
        reference: Option<&str>,
    ) -> Option<String> {
        let inner = match self.inner.try_lock() {
            Ok(inner) => inner,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let state = inner.sessions.get(scope)?;
        if let Some(reference) = reference
            && let Ok(record) = state.resolve(reference)
        {
            let name = record
                .title
                .as_deref()
                .or(record.identifier.as_deref())
                .unwrap_or(&record.role);
            return Some(format!("{} {name:?}", record.role));
        }
        window.and_then(|window| {
            state
                .observed_window(window)
                .map(|observed| format!("{} {:?}", observed.app, observed.title))
        })
    }

    fn call_read(
        &self,
        session: String,
        kind: RequestKind,
        timeout: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CuaResult<Response> {
        let cancel = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let admission = Arc::new(Admission::new(Instant::now() + timeout, cancel));
        let mut inner = admission.lock(&self.inner)?;
        inner.call_admitted(session, kind, admission)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Inner {
    fn state(&mut self, scope: &str) -> &mut ObservationState {
        self.sessions.entry(scope.to_string()).or_default()
    }

    fn vendor_session(&mut self, scope: &str) -> String {
        if let Some(session) = self.scope_sessions.get(scope) {
            return session.clone();
        }
        let session = format!(
            "{}scope-{}",
            self.session_prefix,
            self.scope_sessions.len() + 1
        );
        self.scope_sessions
            .insert(scope.to_string(), session.clone());
        session
    }

    #[cfg(test)]
    fn call(
        &mut self,
        kind: RequestKind,
        timeout: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> CuaResult<Response> {
        let cancel = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        self.call_admitted(
            "test".into(),
            kind,
            Arc::new(Admission::new(Instant::now() + timeout, cancel)),
        )
    }

    fn call_admitted(
        &mut self,
        session: String,
        kind: RequestKind,
        admission: Arc<Admission>,
    ) -> CuaResult<Response> {
        admission.check()?;
        self.ensure_worker();
        let (reply, receiver) = sync_channel(1);
        let request = Request {
            input_lock: self.input_lock.clone(),
            session,
            kind,
            admission: admission.clone(),
            reply,
        };
        let Some(tx) = self.tx.as_ref() else {
            return Err(CuaError::Backend {
                backend: platform::imp::NAME,
                detail: "worker is unavailable".into(),
            });
        };
        if tx.send(request).is_err() {
            self.tx = None;
            self.sessions.clear();
            return Err(CuaError::Backend {
                backend: platform::imp::NAME,
                detail: "worker stopped before the request was accepted".into(),
            });
        }
        loop {
            let wait = admission.deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(wait.min(Duration::from_millis(20))) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if let Err(cause) = admission.check() {
                        return Err(admission.stop(cause));
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.tx = None;
                    self.sessions.clear();
                    return Err(admission.stop(CuaError::Backend {
                        backend: platform::imp::NAME,
                        detail: "desktop worker disconnected".into(),
                    }));
                }
            }
        }
    }

    fn ensure_worker(&mut self) {
        if self.tx.is_some() {
            return;
        }
        let (tx, rx) = channel::<Request>();
        let host = self.host_executable.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("leveler-cua-{}", platform::imp::NAME))
            .spawn(move || worker_loop(rx, host));
        match spawned {
            Ok(_) => self.tx = Some(tx),
            Err(error) => {
                tracing::error!(%error, "could not start the desktop backend worker");
            }
        }
    }
}

fn worker_loop(rx: Receiver<Request>, host: Option<PathBuf>) {
    platform::imp::init_thread();
    let mut backend = platform::imp::new_backend(host);
    while let Ok(request) = rx.recv() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            dispatch(&mut *backend, &request)
        }))
        .unwrap_or_else(|_| {
            Err(request.admission.stop(CuaError::Backend {
                backend: platform::imp::NAME,
                detail: "desktop backend panicked".into(),
            }))
        });
        let _ = request.reply.send(result);
    }
    platform::imp::shutdown_thread();
}

fn dispatch(backend: &mut dyn backend::Backend, request: &Request) -> CuaResult<Response> {
    request.admission.check()?;
    match &request.kind {
        RequestKind::Availability => backend.availability().map(Response::Availability),
        RequestKind::Apps => backend.apps().map(Response::Apps),
        RequestKind::Windows { app } => backend
            .windows(&request.session, app.as_deref())
            .map(Response::Windows),
        RequestKind::Tree {
            window,
            depth,
            max_nodes,
        } => backend
            .tree(
                &request.session,
                *window,
                *depth,
                *max_nodes,
                &request.admission.cancel,
            )
            .map(|(window, root, truncated)| Response::Tree {
                window,
                root,
                truncated,
            }),
        RequestKind::Screenshot { window, expected } => backend
            .screenshot(
                &request.session,
                *window,
                expected.as_ref(),
                &request.admission,
            )
            .map(Response::Screenshot),
        RequestKind::Verify { window, pid, check } => backend
            .verify(&request.session, *window, *pid, check, &request.admission)
            .map(Response::Verification),
        RequestKind::Act(action) => {
            // Keep the lane until the platform returns, even if the caller
            // timed out. Other ComputerUse handles share the same desktop.
            static LANE: Mutex<()> = Mutex::new(());
            let _lane = request.admission.lock(&LANE)?;
            let _host_lane = if action.requires_input_lock() {
                request
                    .input_lock
                    .as_deref()
                    .map(|path| request.admission.lock_input(path))
                    .transpose()?
            } else {
                None
            };
            backend
                .act(&request.session, action, &request.admission)
                .map(Response::Act)
                .map_err(|error| request.admission.stop(error))
        }
    }
}

fn unexpected(operation: &str) -> CuaError {
    CuaError::Backend {
        backend: platform::imp::NAME,
        detail: format!("worker answered the wrong value for {operation}"),
    }
}

fn resolve_action(
    state: &ObservationState,
    request: ActRequest,
    activate: bool,
) -> CuaResult<ResolvedAction> {
    let reference_record = |reference: &str| state.resolve(reference);
    let require_observed = |window: u64| {
        state
            .observed_window(window)
            .ok_or_else(|| {
                CuaError::InvalidAction(format!(
                    "observe window {window} before directing input at it; coordinates and focus are only meaningful against an observation"
                ))
            })
    };
    let point_at_element = |record: &state::RefRecord| {
        record
            .bounds
            .map(|bounds| bounds.center())
            .ok_or_else(|| CuaError::ElementChanged("the element has no bounds to click".into()))
    };
    match request {
        ActRequest::OpenApp { app_id } => {
            validate_app_id(&app_id)?;
            Ok(ResolvedAction {
                pid: 0,
                action: ActionKind::OpenApp { app_id },
                activate: true,
            })
        }
        ActRequest::SetWindowFrame { window, bounds } => {
            validate_frame(bounds)?;
            Ok(ResolvedAction {
                pid: require_observed(window)?.pid,
                action: ActionKind::SetWindowFrame { window, bounds },
                activate: false,
            })
        }
        ActRequest::InvokeMenu { window, path } => {
            validate_menu_path(&path)?;
            Ok(ResolvedAction {
                pid: require_observed(window)?.pid,
                action: ActionKind::InvokeMenu { window, path },
                activate,
            })
        }
        ActRequest::ActivateApp { pid } => {
            if pid == 0 {
                return Err(CuaError::InvalidAction("activate_app needs a pid".into()));
            }
            Ok(ResolvedAction {
                pid,
                action: ActionKind::ActivateApp,
                activate: true,
            })
        }
        ActRequest::FocusWindow { window } => Ok(ResolvedAction {
            pid: require_observed(window)?.pid,
            action: ActionKind::FocusWindow { window },
            activate: true,
        }),
        ActRequest::Click {
            window,
            reference,
            point,
            button,
            count,
        } => {
            let count = count.clamp(1, 3);
            match (reference, point) {
                (Some(reference), None) => {
                    let record = reference_record(&reference)?;
                    check_window(window, record.window)?;
                    // A plain left click uses the engine's semantic element
                    // action; other gestures and display-only rows use the
                    // element's centre as a pixel target.
                    let token = (button == MouseButton::Left && count == 1)
                        .then(|| record.token.clone())
                        .flatten();
                    let point = if token.is_some() {
                        None
                    } else {
                        Some(point_at_element(&record)?)
                    };
                    Ok(ResolvedAction {
                        pid: require_observed(record.window)?.pid,
                        action: ActionKind::Click {
                            window: record.window,
                            token,
                            point,
                            guard_bounds: None,
                            button,
                            count,
                        },
                        activate,
                    })
                }
                (None, Some(point)) => {
                    let window = window.ok_or_else(|| {
                        CuaError::InvalidAction(
                            "a coordinate click needs the window it was observed in".into(),
                        )
                    })?;
                    let guard_bounds = require_observed(window)?.bounds;
                    guard_bounds.require_point(point)?;
                    Ok(ResolvedAction {
                        pid: require_observed(window)?.pid,
                        action: ActionKind::Click {
                            window,
                            token: None,
                            point: Some(point),
                            guard_bounds: Some(guard_bounds),
                            button,
                            count,
                        },
                        activate,
                    })
                }
                (Some(_), Some(_)) => Err(CuaError::InvalidAction(
                    "pass either an element reference or a screen point, not both".into(),
                )),
                (None, None) => Err(CuaError::InvalidAction(
                    "click needs an element reference or an x/y screen point".into(),
                )),
            }
        }
        ActRequest::Type {
            window,
            reference,
            text,
            submit,
        } => {
            if text.is_empty() {
                return Err(CuaError::InvalidAction("type needs non-empty text".into()));
            }
            match reference {
                Some(reference) => {
                    let record = reference_record(&reference)?;
                    check_window(window, record.window)?;
                    let token = record.token.clone().ok_or_else(|| {
                        CuaError::ElementChanged(
                            "the element is not addressable for text input; observe again".into(),
                        )
                    })?;
                    Ok(ResolvedAction {
                        pid: require_observed(record.window)?.pid,
                        action: ActionKind::Type {
                            window: record.window,
                            token: Some(token),
                            text,
                            submit,
                        },
                        activate,
                    })
                }
                None => {
                    let window = window.ok_or_else(|| {
                        CuaError::InvalidAction(
                            "keyboard input needs the window it was observed in".into(),
                        )
                    })?;
                    Ok(ResolvedAction {
                        pid: require_observed(window)?.pid,
                        action: ActionKind::Type {
                            window,
                            token: None,
                            text,
                            submit,
                        },
                        activate,
                    })
                }
            }
        }
        ActRequest::Key {
            window,
            key,
            modifiers,
        } => {
            if key.trim().is_empty() {
                return Err(CuaError::InvalidAction("key needs a key name".into()));
            }
            Ok(ResolvedAction {
                pid: require_observed(window)?.pid,
                action: ActionKind::Key {
                    window,
                    key,
                    modifiers,
                },
                activate,
            })
        }
        ActRequest::Drag { window, start, end } => {
            let observed = require_observed(window)?;
            observed.bounds.require_point(start)?;
            observed.bounds.require_point(end)?;
            if start == end {
                return Err(CuaError::InvalidAction(
                    "drag needs different start and end points".into(),
                ));
            }
            Ok(ResolvedAction {
                pid: observed.pid,
                action: ActionKind::Drag {
                    window,
                    start,
                    end,
                    bounds: observed.bounds,
                },
                activate,
            })
        }
        ActRequest::Scroll {
            window,
            point,
            guard_bounds,
            dx,
            dy,
        } => {
            let observed = require_observed(window)?.bounds;
            if let Some(point) = point {
                observed.require_point(point)?;
            }
            if guard_bounds.is_some_and(|guard| guard != observed) {
                return Err(CuaError::InvalidAction(
                    "scroll bounds differ from the observation".into(),
                ));
            }
            let guard_bounds = match (guard_bounds, point) {
                (Some(bounds), _) => Some(bounds),
                (None, Some(_)) => Some(observed),
                (None, None) => None,
            };
            Ok(ResolvedAction {
                pid: require_observed(window)?.pid,
                action: ActionKind::Scroll {
                    window,
                    point,
                    guard_bounds,
                    dx,
                    dy,
                },
                activate,
            })
        }
        ActRequest::SetValue {
            window,
            reference,
            value,
        } => {
            let record = reference_record(&reference)?;
            check_window(window, record.window)?;
            let token = record.token.clone().ok_or_else(|| {
                CuaError::ElementChanged(
                    "the element does not expose a settable value; observe again".into(),
                )
            })?;
            Ok(ResolvedAction {
                pid: require_observed(record.window)?.pid,
                action: ActionKind::SetValue {
                    window: record.window,
                    token,
                    value,
                },
                activate,
            })
        }
        ActRequest::PerformAction {
            window,
            reference,
            action,
        } => {
            if action.trim().is_empty() {
                return Err(CuaError::InvalidAction(
                    "perform_action needs an accessibility action name".into(),
                ));
            }
            let record = reference_record(&reference)?;
            check_window(window, record.window)?;
            let token = record.token.clone().ok_or_else(|| {
                CuaError::ElementChanged(
                    "the element exposes no accessibility actions; observe again".into(),
                )
            })?;
            Ok(ResolvedAction {
                pid: require_observed(record.window)?.pid,
                action: ActionKind::PerformAction {
                    window: record.window,
                    token,
                    action,
                },
                activate,
            })
        }
    }
}

fn check_window(given: Option<u64>, resolved: u64) -> CuaResult<()> {
    match given {
        Some(window) if window != resolved => Err(CuaError::InvalidAction(format!(
            "the reference belongs to window {resolved}, not {window}"
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Bounds, MouseButton, Point, WindowInfo};

    fn observed_state() -> ObservationState {
        let mut state = ObservationState::default();
        state.record_windows(&[WindowInfo {
            id: 9,
            pid: 77,
            app: "Fixture".into(),
            title: "Fixture Window".into(),
            bounds: Bounds {
                x: 100.0,
                y: 100.0,
                width: 400.0,
                height: 300.0,
            },
            on_screen: true,
            focused: true,
        }]);
        state
    }

    #[test]
    fn a_coordinate_click_must_name_a_window_that_was_observed() {
        let state = ObservationState::default();
        let error = resolve_action(
            &state,
            ActRequest::Click {
                window: Some(9),
                reference: None,
                point: Some(Point { x: 101.0, y: 102.0 }),
                button: MouseButton::Left,
                count: 1,
            },
            false,
        )
        .unwrap_err();
        assert!(matches!(error, CuaError::InvalidAction(_)));

        let action = resolve_action(
            &observed_state(),
            ActRequest::Click {
                window: Some(9),
                reference: None,
                point: Some(Point { x: 101.0, y: 102.0 }),
                button: MouseButton::Left,
                count: 1,
            },
            false,
        )
        .expect("observed window");
        match action.action {
            ActionKind::Click {
                guard_bounds: Some(bounds),
                ..
            } => assert_eq!(bounds.width, 400.0),
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn a_reference_and_a_point_are_mutually_exclusive() {
        let error = resolve_action(
            &observed_state(),
            ActRequest::Click {
                window: Some(9),
                reference: Some("e0-0".into()),
                point: Some(Point { x: 101.0, y: 102.0 }),
                button: MouseButton::Left,
                count: 1,
            },
            false,
        )
        .unwrap_err();
        assert!(matches!(error, CuaError::InvalidAction(_)));
    }

    #[test]
    fn input_lock_covers_physical_input_and_focus_but_not_semantic_mutations() {
        let action = |kind: ActionKind| ResolvedAction {
            pid: 9,
            action: kind,
            activate: false,
        };
        let input = [
            ActionKind::Click {
                window: 9,
                token: Some("s1:1".into()),
                point: None,
                guard_bounds: None,
                button: MouseButton::Left,
                count: 1,
            },
            ActionKind::Drag {
                window: 9,
                start: Point { x: 1., y: 1. },
                end: Point { x: 2., y: 2. },
                bounds: Bounds {
                    x: 0.,
                    y: 0.,
                    width: 10.,
                    height: 10.,
                },
            },
            ActionKind::Scroll {
                window: 9,
                point: None,
                guard_bounds: None,
                dx: 0.,
                dy: 1.,
            },
            ActionKind::Type {
                window: 9,
                token: None,
                text: "x".into(),
                submit: false,
            },
            ActionKind::Key {
                window: 9,
                key: "escape".into(),
                modifiers: vec![],
            },
            ActionKind::SetValue {
                window: 9,
                token: "s1:1".into(),
                value: "v".into(),
            },
            ActionKind::FocusWindow { window: 9 },
            ActionKind::ActivateApp,
            ActionKind::SetWindowFrame {
                window: 9,
                bounds: Bounds {
                    x: 0.,
                    y: 0.,
                    width: 10.,
                    height: 10.,
                },
            },
        ];
        for kind in input {
            assert!(action(kind).requires_input_lock());
        }
        let semantic = [
            ActionKind::PerformAction {
                window: 9,
                token: "s1:1".into(),
                action: "AXPress".into(),
            },
            ActionKind::InvokeMenu {
                window: 9,
                path: vec!["File".into()],
            },
            ActionKind::OpenApp {
                app_id: "com.example.App".into(),
            },
        ];
        for kind in semantic {
            assert!(!action(kind).requires_input_lock());
        }
    }

    #[test]
    fn verification_is_bound_to_the_observing_session_and_process() {
        let computer = ComputerUse::new();
        computer
            .lock()
            .sessions
            .insert("mine".into(), observed_state());
        assert_eq!(
            computer.verification_target("mine", Some(9), None).unwrap(),
            (9, 77)
        );
        assert!(
            computer
                .verification_target("other", Some(9), None)
                .is_err()
        );
        assert!(matches!(
            computer.verify(
                "mine",
                (9, 78),
                serde_json::json!({}),
                Arc::new(AtomicBool::new(false))
            ),
            Err(CuaError::ElementChanged(_))
        ));
        assert!(computer.lock().tx.is_none());
    }

    #[test]
    fn late_queued_action_is_revoked_after_timeout() {
        let (tx, rx) = channel();
        let mut inner = Inner {
            input_lock: None,
            host_executable: None,
            tx: Some(tx),
            sessions: HashMap::new(),
            scope_sessions: HashMap::new(),
            session_prefix: "lv-test-".into(),
        };
        let act = resolve_action(
            &observed_state(),
            ActRequest::FocusWindow { window: 9 },
            true,
        )
        .unwrap();
        assert!(matches!(
            inner.call(RequestKind::Act(act), Duration::from_millis(1), None),
            Err(CuaError::Timeout(_))
        ));
        let request = rx.try_recv().unwrap();
        assert!(
            request
                .admission
                .cancel
                .load(std::sync::atomic::Ordering::Acquire)
        );
    }

    #[test]
    fn no_pointer_input_outside_observed_window() {
        for point in [
            Point { x: 99., y: 100. },
            Point { x: 500., y: 100. },
            Point { x: 200., y: 400. },
            Point { x: f64::NAN, y: 1. },
        ] {
            for request in [
                ActRequest::Click {
                    window: Some(9),
                    reference: None,
                    point: Some(point),
                    button: MouseButton::Left,
                    count: 1,
                },
                ActRequest::Scroll {
                    window: 9,
                    point: Some(point),
                    guard_bounds: None,
                    dx: 1.,
                    dy: 0.,
                },
            ] {
                assert!(matches!(
                    resolve_action(&observed_state(), request, false),
                    Err(CuaError::InvalidAction(_))
                ));
            }
        }
    }

    #[test]
    fn drag_needs_distinct_endpoints_inside_the_same_observed_window() {
        let state = observed_state();
        let inside = Point { x: 100., y: 120. };
        let other = Point { x: 410., y: 390. };
        let outside = Point { x: 500., y: 101. };
        let drag = |start, end| ActRequest::Drag {
            window: 9,
            start,
            end,
        };
        assert!(resolve_action(&state, drag(inside, other), false).is_ok());
        for (start, end) in [(outside, inside), (inside, outside), (inside, inside)] {
            assert!(matches!(
                resolve_action(&state, drag(start, end), false),
                Err(CuaError::InvalidAction(_))
            ));
        }
        assert!(resolve_action(&ObservationState::default(), drag(inside, other), true).is_err());
    }

    #[test]
    fn cancelled_call_returns_even_if_another_call_holds_the_session() {
        let computer = Arc::new(ComputerUse::new());
        let lock = computer.lock();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let waiter = computer.clone();
        let token = cancel.clone();
        let task = std::thread::spawn(move || {
            let result =
                waiter.act_cancellable("s", ActRequest::FocusWindow { window: 9 }, false, token);
            tx.send(result).unwrap();
        });
        cancel.store(true, std::sync::atomic::Ordering::Release);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(Err(CuaError::Cancelled))
        ));
        assert!(lock.tx.is_none());
        drop(lock);
        task.join().unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn input_lock_is_lazy_and_never_follows_symlinks_or_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/locks/desktop.lock");
        let engine = ComputerUse::new().with_input_lock(path.clone());
        assert!(!path.exists());
        let (reply, _) = sync_channel(1);
        let act = resolve_action(
            &observed_state(),
            ActRequest::FocusWindow { window: 9 },
            true,
        )
        .unwrap();
        let request = Request {
            kind: RequestKind::Act(act),
            session: "test".into(),
            input_lock: engine.lock().input_lock.clone(),
            admission: Arc::new(Admission::new(
                Instant::now() + Duration::from_secs(2),
                Arc::new(AtomicBool::new(false)),
            )),
            reply,
        };
        let mut fake = backend::Unavailable::new("test");
        assert!(matches!(
            dispatch(&mut fake, &request),
            Err(CuaError::Unsupported(_))
        ));
        assert!(path.is_file());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            path.parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&path, b"sentinel").unwrap();
        let held = std::fs::File::open(&path).unwrap();
        held.try_lock().unwrap();
        let mut waiting = request;
        waiting.admission = Arc::new(Admission::new(
            Instant::now() + Duration::from_millis(40),
            Arc::new(AtomicBool::new(false)),
        ));
        assert!(matches!(
            dispatch(&mut fake, &waiting),
            Err(CuaError::Timeout(_))
        ));
        drop(held);
        waiting.admission = Arc::new(Admission::new(
            Instant::now() + Duration::from_secs(2),
            Arc::new(AtomicBool::new(false)),
        ));
        assert!(matches!(
            dispatch(&mut fake, &waiting),
            Err(CuaError::Unsupported(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"sentinel");
        let link = path.with_file_name("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        waiting.input_lock = Some(link);
        assert!(matches!(
            dispatch(&mut fake, &waiting),
            Err(CuaError::Backend { .. })
        ));
    }

    #[test]
    fn screenshot_requires_an_observation_in_this_session_and_honors_cancellation() {
        let desktop = ComputerUse::new();
        desktop.lock().sessions.insert("a".into(), observed_state());
        assert!(matches!(
            desktop.screenshot_cancellable("b", Some(9), Arc::new(AtomicBool::new(false))),
            Err(CuaError::InvalidAction(_))
        ));
        assert!(matches!(
            desktop.screenshot_cancellable("a", Some(9), Arc::new(AtomicBool::new(true))),
            Err(CuaError::Cancelled)
        ));
        assert!(desktop.lock().tx.is_none());
    }
}

#[cfg(test)]
mod read_liveness_tests {
    use super::*;

    #[test]
    fn a_read_times_out_when_another_call_holds_the_desktop_lane() {
        let computer = Arc::new(ComputerUse::new());
        let held = computer.inner.lock().unwrap();
        let waiting = {
            let computer = computer.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let result = computer.call_read(
                    "test".into(),
                    RequestKind::Availability,
                    Duration::from_millis(40),
                    None,
                );
                (matches!(result, Err(CuaError::Timeout(_))), start.elapsed())
            })
        };
        std::thread::sleep(Duration::from_millis(200));
        drop(held);
        let (timed_out, elapsed) = waiting.join().unwrap();
        assert!(
            timed_out,
            "read blocked for {elapsed:?} instead of timing out"
        );
        assert!(elapsed < Duration::from_millis(180), "{elapsed:?}");
    }

    #[test]
    fn a_queued_read_can_be_cancelled_while_it_waits() {
        let computer = Arc::new(ComputerUse::new());
        let held = computer.inner.lock().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let waiting = {
            let computer = computer.clone();
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let result = computer.call_read(
                    "test".into(),
                    RequestKind::Availability,
                    Duration::from_secs(5),
                    Some(cancel),
                );
                (matches!(result, Err(CuaError::Cancelled)), start.elapsed())
            })
        };
        std::thread::sleep(Duration::from_millis(30));
        cancel.store(true, std::sync::atomic::Ordering::Release);
        let deadline = Instant::now() + Duration::from_millis(150);
        while !waiting.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let cancelled_early = waiting.is_finished();
        drop(held);
        let (cancelled, elapsed) = waiting.join().unwrap();
        assert!(cancelled && cancelled_early, "cancel took {elapsed:?}");
        assert!(elapsed < Duration::from_millis(180), "{elapsed:?}");
    }
}
