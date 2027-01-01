//! A basic async command runner for `run_command` (spec §18 run_command, §19).
//!
//! Provides: argument-array execution (no shell), separate stdout/stderr
//! captured without deadlock, timeout, cancellation, exit-code capture, and
//! scrubbing of known secret environment variables. Process-tree supervision:
//! Unix process groups (`killpg`) and Windows Job Objects via `process-wrap`
//! (WS1; no in-crate `unsafe`).

use std::path::{Component, Path, PathBuf};

use crate::WriteScope;
use crate::encoding::{OutputDecoder, decode_output};
use crate::read_allowlist;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

// The credential-name policy lives in `leveler-core` (next to the environment
// snapshot it filters); re-exported here so existing callers keep working.
use leveler_core::environment::SECRET_ENV_DENYLIST;
pub use leveler_core::is_credential_env_name;

/// Credential-like variables currently present in the parent environment,
/// plus caller-declared names. External subprocess adapters use this one policy
/// instead of maintaining incomplete local denylists.
pub fn credential_env_names(additional: &[String]) -> Vec<std::ffi::OsString> {
    credential_env_names_from(leveler_core::environment(), additional)
}

pub fn credential_env_names_from(
    environment: &leveler_core::EnvSnapshot,
    additional: &[String],
) -> Vec<std::ffi::OsString> {
    let mut names: Vec<std::ffi::OsString> = environment
        .vars_os()
        .filter_map(|(name, _)| {
            name.to_str()
                .is_some_and(is_credential_env_name)
                .then_some(name.clone())
        })
        .collect();
    for name in SECRET_ENV_DENYLIST
        .iter()
        .map(std::ffi::OsString::from)
        .chain(additional.iter().map(std::ffi::OsString::from))
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

/// A request to run one program with explicit arguments.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProcessRequest {
    #[serde(default)]
    pub pty: Option<PtySize>,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub timeout: Duration,
    /// Deny network access for this process. macOS seatbelt and Linux bwrap
    /// enforce it; Windows cannot, and refuses the request rather than running
    /// it with the network open.
    pub deny_network: bool,
    /// Frozen destination scope. Legacy denial always takes precedence.
    #[serde(default = "default_process_network_scope")]
    pub network_scope: crate::NetworkScope,
    /// Trusted host authority; tool input schemas never expose this field.
    #[serde(default)]
    pub unrestricted_execution: bool,
    /// The one write boundary this process runs under. The OS wrappers
    /// (seatbelt / bwrap / `leveler-confine.exe`) enforce it: `Workspace` confines
    /// writes to that root plus temp/toolchain caches, `None` mounts the
    /// workspace read-only (scratch and caches stay writable so builds run),
    /// `Unrestricted` applies no write fence. Reads are confined only by
    /// [`Self::read_scope`], which is independent of the write boundary.
    pub write_scope: WriteScope,
    /// The read boundary this process runs under. Ordinary agent work leaves
    /// the product's broad-read contract in place; a read-only role's command
    /// gets an allowlist of task roots (its workspace or review snapshot) and
    /// the host adds platform/toolchain roots at spawn. Host authority, never
    /// model input.
    #[serde(default)]
    pub read_scope: crate::ReadScope,
    /// Managed paths whose access requires a host API. A confined process
    /// cannot perform that check, even for a path inside its workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandbox_protected_roots: Vec<PathBuf>,
    /// Per-stream cap on captured output. The process keeps running (its pipes
    /// are drained to EOF) but only the first and last halves of this many
    /// bytes are kept in memory; the middle is dropped and counted.
    pub max_output_bytes: usize,
    /// Additional environment variable names scrubbed from the child, on top
    /// of the built-in denylist and the secret-suffix patterns. Populated from
    /// the configured providers' `api_key_env` names.
    pub deny_env: Vec<String>,
    /// Credential-like variables intentionally granted to this trusted child.
    /// Tool/model-controlled requests must leave this empty.
    pub allow_env: Vec<String>,
    /// Host-authority environment applied last, after the immutable snapshot and
    /// the deny/allow policy, so the host can pin a child's configuration (for
    /// example Git config isolation). Never derived from tool or model input.
    #[serde(default)]
    pub authority_env: Vec<(String, String)>,
    /// Extra write roots the host authorizes for this confined command, on top
    /// of the scope's own roots (for example a frozen Git execution target).
    /// Never derived from tool or model input.
    #[serde(default)]
    pub sandbox_write_roots: Vec<PathBuf>,
    /// This command is a verification check: its verdict is read as "does the
    /// current source build", so it runs under the build-state contract of
    /// [`verify_source`] — output in build state this workspace owns, and bound
    /// to the content the check is about to judge. Host authority, never model
    /// input; only [`process_request_for_verify_check`] sets it.
    #[serde(default)]
    pub verify_check: bool,
    /// This command is Agent-initiated work. The runtime control directory
    /// (socket, lock, access token) is read-denied to it in every non-Full
    /// profile, including `WriteScope::Unrestricted`: the local access token
    /// authorizes a connection that can submit direct execution, so it is a
    /// control-plane credential, not ordinary user data. Host authority; never
    /// model input. A user's own shell (`!command`, the integrated terminal)
    /// leaves this false.
    #[serde(default)]
    pub agent_execution: bool,
}

/// Default per-stream output cap (1 MiB).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Where a streamed run writes its exact raw bytes.
///
/// The in-memory capture is deliberately capped; this sink is how a caller
/// that must offer the COMPLETE output (the user shell) keeps every byte
/// without an unbounded buffer. One file per stream preserves each stream's
/// bytes exactly; the order within a stream is the order the pipe delivered.
/// A `<stream>.meta.json` sidecar records the byte count and whether the copy
/// finished, so an incomplete capture is visible, never claimed as complete.
#[derive(Debug, Clone)]
pub struct OutputTee {
    pub directory: PathBuf,
}

/// Create a capture directory readable only by this user.
///
/// Captured stdout/stderr may contain credentials or other secrets. The
/// process umask is not a sufficient boundary, so the directory is forced to
/// `0700` and every file to `0600` on Unix. Windows uses the user's profile
/// ACL; this helper is a no-op there.
fn create_private_directory(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn create_private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_private_file(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = create_private_file(path)?;
    file.write_all(contents.as_bytes())
}

/// The combined copy of both streams, in the order the readers observed the
/// bytes. Two OS pipes have no global order of their own; this copy records
/// the order the runtime actually delivered, and stays complete even when the
/// bounded live channel dropped chunks.
struct CombinedTee {
    log: Option<std::io::BufWriter<std::fs::File>>,
    meta: PathBuf,
    bytes: u64,
    error: Option<String>,
    /// Readers still writing. The last one flushes and writes the sidecar, so
    /// neither reader can close the file under the other.
    writers: usize,
}

impl CombinedTee {
    fn open(directory: &std::path::Path, writers: usize) -> Self {
        let path = directory.join("combined.log");
        let meta = directory.join("combined.meta.json");
        let created = create_private_directory(directory).and_then(|()| create_private_file(&path));
        match created {
            Ok(file) => Self {
                log: Some(std::io::BufWriter::new(file)),
                meta,
                bytes: 0,
                error: None,
                writers,
            },
            Err(error) => Self {
                log: None,
                meta,
                bytes: 0,
                error: Some(format!("could not create {}: {error}", path.display())),
                writers,
            },
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.error.is_some() {
            return;
        }
        use std::io::Write;
        let Some(log) = self.log.as_mut() else {
            return;
        };
        match log.write_all(bytes) {
            Ok(()) => self.bytes = self.bytes.saturating_add(bytes.len() as u64),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn finish_one(&mut self) {
        self.writers = self.writers.saturating_sub(1);
        if self.writers > 0 {
            return;
        }
        use std::io::Write;
        if let Some(log) = self.log.as_mut()
            && let Err(error) = log.flush()
            && self.error.is_none()
        {
            self.error = Some(error.to_string());
        }
        let complete = self.error.is_none();
        let error = self
            .error
            .as_deref()
            .map(|e| {
                format!(
                    ", \"error\": {}",
                    serde_json::to_string(e).unwrap_or_default()
                )
            })
            .unwrap_or_default();
        let meta = format!(
            "{{\"stream\":\"combined\",\"bytes\":{},\"complete\":{}{}}}\n",
            self.bytes, complete, error
        );
        let _ = write_private_file(&self.meta, &meta);
    }
}

/// What one pipe reader is asked to capture.
struct StreamTee {
    directory: PathBuf,
    stream: &'static str,
    combined: std::sync::Arc<std::sync::Mutex<CombinedTee>>,
}

/// One stream reader's view of the tee: its own exact stream plus the shared
/// combined copy.
struct TeeCapture {
    log: Option<std::io::BufWriter<std::fs::File>>,
    meta: PathBuf,
    stream: &'static str,
    bytes: u64,
    error: Option<String>,
    combined: std::sync::Arc<std::sync::Mutex<CombinedTee>>,
}

impl TeeCapture {
    fn open(
        directory: &std::path::Path,
        stream: &'static str,
        combined: std::sync::Arc<std::sync::Mutex<CombinedTee>>,
    ) -> Self {
        let meta = directory.join(format!("{stream}.meta.json"));
        let path = directory.join(format!("{stream}.log"));
        let opened = create_private_directory(directory).and_then(|()| create_private_file(&path));
        match opened {
            Ok(file) => Self {
                log: Some(std::io::BufWriter::new(file)),
                meta,
                stream,
                bytes: 0,
                error: None,
                combined,
            },
            Err(error) => Self {
                log: None,
                meta,
                stream,
                bytes: 0,
                error: Some(format!("could not create {}: {error}", path.display())),
                combined,
            },
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        if let Ok(mut combined) = self.combined.lock() {
            combined.write(bytes);
        }
        if self.error.is_some() {
            return;
        }
        use std::io::Write;
        let Some(log) = self.log.as_mut() else {
            return;
        };
        match log.write_all(bytes) {
            Ok(()) => self.bytes = self.bytes.saturating_add(bytes.len() as u64),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn finish(mut self) {
        if let Ok(mut combined) = self.combined.lock() {
            combined.finish_one();
        }
        use std::io::Write;
        if let Some(log) = self.log.as_mut()
            && let Err(error) = log.flush()
            && self.error.is_none()
        {
            self.error = Some(error.to_string());
        }
        let complete = self.error.is_none();
        let error = self
            .error
            .as_deref()
            .map(|e| {
                format!(
                    ", \"error\": {}",
                    serde_json::to_string(e).unwrap_or_default()
                )
            })
            .unwrap_or_default();
        let meta = format!(
            "{{\"stream\":\"{}\",\"bytes\":{},\"complete\":{}{}}}\n",
            self.stream, self.bytes, complete, error
        );
        let _ = write_private_file(&self.meta, &meta);
    }
}

fn default_process_network_scope() -> crate::NetworkScope {
    crate::NetworkScope::Internet
}

impl ProcessRequest {
    pub fn new(program: impl Into<String>, args: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            pty: None,
            program: program.into(),
            args,
            cwd,
            timeout: Duration::from_secs(600),
            deny_network: false,
            network_scope: crate::NetworkScope::Internet,
            unrestricted_execution: false,
            write_scope: WriteScope::Unrestricted,
            read_scope: crate::ReadScope::Unrestricted,
            sandbox_protected_roots: Vec::new(),
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            deny_env: Vec::new(),
            allow_env: Vec::new(),
            authority_env: Vec::new(),
            sandbox_write_roots: Vec::new(),
            verify_check: false,
            agent_execution: false,
        }
    }
}

impl ProcessRequest {
    pub fn effective_network_scope(&self) -> crate::NetworkScope {
        if self.unrestricted_execution {
            crate::NetworkScope::Internet
        } else if self.deny_network {
            crate::NetworkScope::None
        } else {
            // The requested scope is recorded as-is; the boundary this backend
            // can enforce is what the process actually runs under.
            self.network_scope.enforced_on_this_backend()
        }
    }

    /// The Windows backend contract for this request, derived from the write
    /// scope. Never model-chosen: the scope comes from host policy.
    pub fn filesystem_intent(&self) -> crate::windows_sandbox::FilesystemIntent {
        crate::windows_sandbox::FilesystemIntent::from_write_scope(&self.write_scope, &self.cwd)
    }
}

/// The directory a confined request's private scratch and tool caches are
/// keyed on: the write root when there is one, else the cwd (a `None` scope
/// still needs caches to build against).
/// Canonicalize the deepest existing ancestor and re-append what does not
/// exist yet. A control file (`hooks.yaml`, `permissions.yaml`) is often
/// created by the attack this fence has to stop, and seatbelt matches the
/// kernel's resolved path: on macOS `/var` is `/private/var`, so a missing
/// file spelled through `/var` would otherwise dodge a deny rule written with
/// the unresolved spelling.
fn canonicalize_control_path(path: &Path) -> PathBuf {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canonical) = cursor.canonicalize() {
            let mut resolved = canonical;
            for name in missing.iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

pub(crate) fn sandbox_anchor(request: &ProcessRequest) -> &Path {
    request.write_scope.root().unwrap_or(&request.cwd)
}

/// The `CARGO_TARGET_DIR` a verification check would inherit, resolved against
/// the directory the check runs in.
///
/// Relative values are what Cargo itself resolves against the working
/// directory, so the answer is where the build would really land, not how the
/// setting happens to be spelled.
fn verification_target_override(
    environment: &leveler_core::EnvSnapshot,
    request: &ProcessRequest,
) -> Option<PathBuf> {
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
        let Some(value) = environment.var_os(name) else {
            continue;
        };
        let value = PathBuf::from(value);
        if value.as_os_str().is_empty() {
            continue;
        }
        return Some(if value.is_absolute() {
            value
        } else {
            request.cwd.join(value)
        });
    }
    None
}

/// Whether a confined command should expose the host's existing dependency
/// caches through a read-only overlay. Network-denied requests always do; the
/// token check also covers explicit `cargo --offline`/`npm --offline`, including
/// commands carried inside a shell `-c` argument.
///
/// Windows has no host-cache overlay (it would need a symlink), so the answer
/// is only consulted there to be discarded — see `prepare_cargo_home`.
pub(crate) fn should_read_host_caches(request: &ProcessRequest) -> bool {
    !matches!(
        request.effective_network_scope(),
        crate::NetworkScope::Internet | crate::NetworkScope::Any
    ) || request.args.iter().any(|arg| {
        arg == "--offline"
            || arg
                .split_ascii_whitespace()
                .any(|token| token == "--offline")
    })
}

/// Network policy when building a verify / acceptance [`ProcessRequest`].
///
/// Model acceptance hints always force deny; repo/builtin verify gates inherit
/// the session default (allow network unless the caller sets deny later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyNetworkPolicy {
    /// Leave `deny_network` false (session / host default).
    InheritSession,
    /// Force `deny_network: true` (model-supplied acceptance commands).
    ForceDeny,
}

/// Build a sandbox-confined ProcessRequest for verification or acceptance.
///
/// Never HostTrusted: always runs under `WriteScope::Workspace`
/// on `workspace_root`. Built-in credential env scrubbing still applies
/// (`deny_env` left empty for additional names). Models never choose the intent.
pub fn process_request_for_verify_check(
    program: impl Into<String>,
    args: Vec<String>,
    workspace_root: PathBuf,
    network: VerifyNetworkPolicy,
) -> ProcessRequest {
    let mut req = ProcessRequest::new(program, args, workspace_root.clone());
    req.write_scope = WriteScope::Workspace {
        root: workspace_root,
    };
    req.deny_network = matches!(network, VerifyNetworkPolicy::ForceDeny);
    req.verify_check = true;
    req.agent_execution = true;
    req
}

/// Wrap a command in an OS sandbox. Independent tightenings:
/// - `deny_network`: block network access.
/// - `scope`: confine filesystem *writes* to the workspace (+ temp/toolchain
///   caches), or mount the workspace read-only for a `None` scope. Reads are
///   never confined.
///
/// macOS uses `sandbox-exec` with a closed-by-default seatbelt profile; writable
/// roots are `-D` params. Linux uses bubblewrap with full ro-bind of `/` and
/// re-bind of writable roots.
///
/// Known debt: Apple has deprecated `sandbox-exec` (it still ships and works on
/// current macOS). If it disappears, switch to a `sandbox_init`-based wrapper.
/// Wrap a command for OS sandbox (seatbelt/bwrap). Used by [`CommandRunner`] and
/// background task spawn so both paths honor the same `ProcessRequest` fields.
/// Host trees the sandbox must keep unreadable, from `LEVELER_SANDBOX_READ_DENY`
/// (colon-separated absolute paths).
///
/// This exists for measurement integrity, not production security. An eval
/// harness stores the answers — case definitions, hidden acceptance, the
/// pristine fixture, its own event log — somewhere on the same machine the
/// agent runs on, and a tool-layer guard on `read` does nothing when the
/// model reaches for `cat`. Declaring the roots here pushes the boundary below
/// the command, where it does not care which tool asked.
///
/// Relative entries are dropped: they would be resolved against each child's
/// cwd, which is not a boundary anyone can reason about.
pub(crate) fn parse_read_denials(raw: Option<&str>) -> Vec<PathBuf> {
    raw.unwrap_or_default()
        .split(':')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        // Seatbelt matches the *resolved* path, and on macOS the temp tree is
        // reached through a symlink (`/var/folders` → `/private/var/folders`).
        // A denial written in the unresolved form silently matches nothing —
        // which is exactly the kind of quiet no-op a security rule must not be.
        .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
        .collect()
}

/// Process-wide denials, installed by a harness that knows where its answers
/// live. Set once, before any command runs.
static READ_DENIALS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

/// Declare host trees no command in this process may read.
///
/// Idempotent and first-write-wins: a boundary that could be widened later by
/// a second call would not be a boundary. Returns whether this call installed
/// the set.
pub fn seal_read_denials(roots: Vec<PathBuf>) -> bool {
    let sealed: Vec<PathBuf> = roots
        .into_iter()
        .filter(|path| path.is_absolute())
        .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
        .collect();
    READ_DENIALS.set(sealed).is_ok()
}

/// The denials configured for this process: whatever was sealed in-process,
/// else `LEVELER_SANDBOX_READ_DENY` from the environment.
pub(crate) fn configured_read_denials() -> Vec<PathBuf> {
    if let Some(sealed) = READ_DENIALS.get() {
        return sealed.clone();
    }
    parse_read_denials(std::env::var("LEVELER_SANDBOX_READ_DENY").ok().as_deref())
}

/// Whether this host can deny an Agent-initiated command read access to the
/// runtime control directory.
///
/// The local runtime access token lives there. Direct execution (`!command`,
/// the integrated terminal) is a user capability, and the command sandbox is
/// what keeps an Agent command from reading the credential that authorizes it.
/// A backend that cannot enforce that denial must not leave direct execution
/// reachable and forgeable: callers refuse the capability instead.
pub fn runtime_control_read_fence_available() -> bool {
    runtime_control_read_fence_available_in(leveler_core::environment())
}

/// [`runtime_control_read_fence_available`] against an explicit snapshot.
/// Tests and embedded hosts never read the live process environment here.
pub fn runtime_control_read_fence_available_in(environment: &leveler_core::EnvSnapshot) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = environment;
        Path::new("/usr/bin/sandbox-exec").is_file()
    }
    #[cfg(target_os = "linux")]
    {
        let Some(path) = environment.var_os_case_insensitive("PATH") else {
            return false;
        };
        std::env::split_paths(&path).any(|directory| {
            let candidate = if directory.as_os_str().is_empty() {
                PathBuf::from("bwrap")
            } else {
                directory.join("bwrap")
            };
            std::fs::metadata(candidate).is_ok_and(|metadata| metadata.is_file())
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        // Windows has no per-process read boundary for a same-user child. The
        // capability is refused rather than claimed unenforced.
        let _ = environment;
        false
    }
}

#[cfg(test)]
pub(crate) fn sandbox_command(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
) -> (String, Vec<String>) {
    sandbox_command_scoped(
        program,
        args,
        deny_network,
        scope,
        scratch_root,
        cache_write_roots,
        runtime_control_roots,
        &crate::ReadScope::Unrestricted,
        &[],
    )
}

/// [`sandbox_command`] with the read boundary made explicit. A confined read
/// scope turns the backend's broad-read profile into an allowlist.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sandbox_command_scoped(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
    read_scope: &crate::ReadScope,
    read_allow_roots: &[PathBuf],
) -> (String, Vec<String>) {
    let denials = configured_read_denials();
    sandbox_command_with_read_denials_scoped(
        program,
        args,
        deny_network,
        scope,
        scratch_root,
        cache_write_roots,
        &denials,
        runtime_control_roots,
        read_scope,
        read_allow_roots,
    )
}

/// [`sandbox_command_with_read_denials`] without a read allowlist (the
/// ordinary agent's broad-read contract).
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn sandbox_command_with_read_denials(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    read_denied_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
) -> (String, Vec<String>) {
    sandbox_command_with_read_denials_scoped(
        program,
        args,
        deny_network,
        scope,
        scratch_root,
        cache_write_roots,
        read_denied_roots,
        runtime_control_roots,
        &crate::ReadScope::Unrestricted,
        &[],
    )
}

/// The one implementation every public entry point converges on.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sandbox_command_with_read_denials_scoped(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    read_denied_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
    read_scope: &crate::ReadScope,
    read_allow_roots: &[PathBuf],
) -> (String, Vec<String>) {
    // Defense in depth. Without confinement to apply this would normally run
    // the command bare — but once a harness has sealed host roots, "no
    // confinement" must not mean "no denials". An approval bug upstream should
    // cost us the write boundary, not the answer key.
    if !deny_network
        && !scope.confines()
        && read_denied_roots.is_empty()
        && runtime_control_roots.is_empty()
        && !read_scope.is_confined()
    {
        return (program.to_string(), args.to_vec());
    }
    #[cfg(target_os = "macos")]
    {
        macos_sandbox_command(
            program,
            args,
            deny_network,
            scope,
            read_denied_roots,
            runtime_control_roots,
            scratch_root,
            cache_write_roots,
            read_scope,
            read_allow_roots,
        )
    }
    #[cfg(target_os = "linux")]
    {
        linux_sandbox_command(
            program,
            args,
            deny_network,
            scope,
            scratch_root,
            cache_write_roots,
            runtime_control_roots,
            read_scope,
            read_allow_roots,
        )
    }
    #[cfg(windows)]
    {
        // Windows confines writes with Mandatory Integrity Control: the roots
        // are labelled by the caller (see `windows_confine::lease_write_roots`)
        // and `leveler-confine.exe` drops the child to Low integrity. A
        // read-confined role instead uses the launcher's AppContainer mode,
        // whose package SID and DACL grants are the read/network boundary. The
        // probe refuses a confined read scope when that backend is unavailable
        // (`assert_read_scope_spawn_allowed`), so reaching here means it is.
        let _ = (read_denied_roots, runtime_control_roots);
        windows_sandbox_command(
            program,
            args,
            deny_network,
            scope,
            scratch_root,
            cache_write_roots,
            read_scope,
            read_allow_roots,
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (
            scope,
            scratch_root,
            cache_write_roots,
            runtime_control_roots,
            read_scope,
            read_allow_roots,
        );
        (program.to_string(), args.to_vec())
    }
}

/// Wrap a command in `leveler-confine.exe`, the Windows confinement launcher.
///
/// A read-confined role uses the AppContainer mode with the host's read and
/// write roots; an ordinary confined command keeps the Low-integrity mode. An
/// unconfined scope is left alone, and a missing launcher cannot reach here:
/// [`crate::windows_sandbox::probe_sandbox_capabilities`] reports no write
/// backend without one, so the spawn is refused before this point.
#[cfg(windows)]
fn windows_sandbox_command(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    read_scope: &crate::ReadScope,
    read_allow_roots: &[PathBuf],
) -> (String, Vec<String>) {
    let Some(launcher) = crate::windows_confine::launcher_path()
        .filter(|_| scope.confines() || read_scope.is_confined())
    else {
        return (program.to_string(), args.to_vec());
    };
    let mut wrapped: Vec<String> = Vec::new();
    if read_scope.is_confined() {
        wrapped.push("--appcontainer".to_string());
        if deny_network {
            wrapped.push("--deny-network".to_string());
        }
        for root in read_allow_roots {
            wrapped.push("--read-root".to_string());
            wrapped.push(root.display().to_string());
        }
        for root in writable_roots_for_scope(scope, scratch_root, cache_write_roots) {
            wrapped.push("--write-root".to_string());
            wrapped.push(root.display().to_string());
        }
    }
    wrapped.push("--".to_string());
    wrapped.push(program.to_string());
    wrapped.extend(args.iter().cloned());
    (launcher.display().to_string(), wrapped)
}

#[cfg(target_os = "macos")]
const SEATBELT_BASE: &str = include_str!("seatbelt_base.sbpl");
#[cfg(target_os = "macos")]
const SEATBELT_NETWORK: &str = include_str!("seatbelt_network.sbpl");
/// Granted only when a write boundary is in force (see the file for why the
/// setuid process inspectors cannot be sandboxed, and why only these two are).
#[cfg(target_os = "macos")]
const SEATBELT_PROCESS_INSPECTION: &str = include_str!("seatbelt_process_inspection.sbpl");

/// Build the `sandbox-exec` argv on macOS (see [`sandbox_command`]).
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn macos_sandbox_command(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    read_denied_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    read_scope: &crate::ReadScope,
    read_allow_roots: &[PathBuf],
) -> (String, Vec<String>) {
    if read_scope.is_confined() {
        return macos_read_confined_command(
            program,
            args,
            deny_network,
            scope,
            read_denied_roots,
            runtime_control_roots,
            scratch_root,
            cache_write_roots,
            read_allow_roots,
        );
    }
    if !scope.confines() {
        // No write confinement (EffectAuto, or Full dropping only the network).
        // `allow default` keeps ordinary development behavior, but the read
        // denials and the runtime control plane are still kernel-enforced: a
        // command the model wrote must not be able to read the credential that
        // authorizes the user's own execution path.
        let mut profile = if deny_network {
            String::from("(version 1)(allow default)(deny network*)")
        } else {
            String::from("(version 1)(allow default)")
        };
        for i in 0..read_denied_roots.len() {
            profile.push_str(&format!(
                "(deny file-read* (subpath (param \"READ_DENIED_{i}\")) (literal (param \"READ_DENIED_{i}\")))"
            ));
        }
        for i in 0..runtime_control_roots.len() {
            profile.push_str(&format!(
                "(deny file-read* (subpath (param \"CONTROL_ROOT_{i}\")) (literal (param \"CONTROL_ROOT_{i}\")))"
            ));
            profile.push_str(&format!(
                "(deny file-write* (subpath (param \"CONTROL_ROOT_{i}\")) (literal (param \"CONTROL_ROOT_{i}\")))"
            ));
        }
        let mut wrapped = vec!["-p".to_string(), profile];
        for (i, r) in read_denied_roots.iter().enumerate() {
            wrapped.push(format!("-DREAD_DENIED_{i}={}", r.display()));
        }
        for (i, r) in runtime_control_roots.iter().enumerate() {
            wrapped.push(format!("-DCONTROL_ROOT_{i}={}", r.display()));
        }
        wrapped.push("--".to_string());
        wrapped.push(program.to_string());
        wrapped.extend_from_slice(args);
        return ("/usr/bin/sandbox-exec".to_string(), wrapped);
    }

    // Workspace-write mode allows broad reads (git needs ~/.gitconfig; tools
    // need system libs), writes confined to workspace + temp + toolchain caches.
    // Pre-claim (`None`): the workspace is NOT writable; scratch and
    // toolchain caches still are, so a build/test can run while every
    // repository mutation fails in the kernel regardless of which program
    // attempts it.
    // Runtime control (socket, lock, access token) is unreadable to a confined
    // child. The token is the trusted-local credential; hiding the whole
    // directory also hides the socket path's exact spelling. These denials are
    // emitted AFTER the writable-root re-allow below: a Leveler home under a
    // writable temp/workspace root must not re-expose the control directory.
    // FullAccess has already returned above: it keeps its documented authority.
    let write_roots = writable_roots_for_scope(scope, scratch_root, cache_write_roots);
    let protected = protected_write_paths(scope);
    let mut policy = String::from(SEATBELT_BASE);
    policy.push_str(SEATBELT_PROCESS_INSPECTION);
    policy.push_str("\n; unrestricted file reads, writes limited to approved roots\n");
    policy.push_str("(allow file-read*)\n");
    // Ordered after the blanket allow on purpose: in SBPL the last matching
    // rule wins, so these denials override it. Kernel-enforced on the resolved
    // path, so a symlink, a nested shell, `git -C`, sqlite3 or a Python script
    // all hit the same wall.
    for i in 0..read_denied_roots.len() {
        // `subpath` covers a directory and everything under it; `literal`
        // catches a sealed root that is a single file. Emitting both means the
        // caller does not have to know which it declared.
        policy.push_str(&format!(
            "(deny file-read* (subpath (param \"READ_DENIED_{i}\")) (literal (param \"READ_DENIED_{i}\")))\n"
        ));
    }
    // A confined command must be able to READ every root it may WRITE. A
    // harness seal can overlap them — an eval launched with LEVELER_HOME
    // under its (sealed) cwd puts the Leveler tool cache Go/npm/pip are
    // redirected into inside a read-denied subtree, and the toolchain dies on
    // stat ("could not create module cache: … operation not permitted",
    // FA-2/ORC-B1 environment failure). Re-allow AFTER the denials so the
    // last-match rule restores exactly the writable roots: the workspace, the
    // per-command scratch, and the Leveler-owned caches. Answer keys never
    // live in a writable root (cases/fixtures sit beside them in the sealed
    // tree; projects_dir/config are sealed explicitly), so the seal holds.
    // Guarded so the profile stays byte-identical when nothing is sealed.
    if !read_denied_roots.is_empty() {
        for i in 0..write_roots.len() {
            policy.push_str(&format!(
                "(allow file-read* (subpath (param \"WRITABLE_ROOT_{i}\")))\n"
            ));
        }
    }
    // The trusted-local credential and socket stay invisible even when the
    // home sits under a writable root. Last-match wins, so this must follow the
    // re-allow above.
    for i in 0..runtime_control_roots.len() {
        policy.push_str(&format!(
            "(deny file-read* (subpath (param \"CONTROL_ROOT_{i}\")) (literal (param \"CONTROL_ROOT_{i}\")))\n"
        ));
    }
    policy.push_str("(allow file-write*");
    for i in 0..write_roots.len() {
        policy.push_str(&format!(" (subpath (param \"WRITABLE_ROOT_{i}\"))"));
    }
    policy.push_str(")\n");
    // Keep .git metadata read-only even under a writable project root.
    for i in 0..protected.len() {
        policy.push_str(&format!(
            "(deny file-write* (subpath (param \"PROTECTED_WRITE_{i}\")))\n"
        ));
    }
    // `AGENTS.md` is project instruction text the next turn loads as
    // authority. The root file is also in `protected`; this rule additionally
    // covers a nested `AGENTS.md` the workspace has not enumerated and denies
    // creating one. The filesystem is case-insensitive on macOS, so the match
    // is too — otherwise `agents.md` would name the same policy file.
    //
    // Spell the case folding with character classes, not `(?i)`: the Seatbelt
    // regex engine accepts the inline flag but then fails to match the path,
    // which silently disabled this rule (found by the nested-AGENTS.md test).
    policy.push_str("(deny file-write* (regex #\"(^|/)[Aa][Gg][Ee][Nn][Tt][Ss]\\.[Mm][Dd]$\"))\n");
    for i in 0..cache_write_roots.len() {
        policy.push_str(&format!(
            "(deny file-write* (literal (param \"CACHE_ROOT_{i}\")))\n"
        ));
    }
    // The confined child must not author or replace the socket, lock or token,
    // even if the runtime home is inside a writable root.
    for i in 0..runtime_control_roots.len() {
        policy.push_str(&format!(
            "(deny file-write* (subpath (param \"CONTROL_ROOT_{i}\")) (literal (param \"CONTROL_ROOT_{i}\")))\n"
        ));
    }
    if !deny_network {
        policy.push_str("(allow network-outbound)\n(allow network-inbound)\n");
        policy.push_str(SEATBELT_NETWORK);
    }

    let mut wrapped = vec!["-p".to_string(), policy];
    for (i, r) in write_roots.iter().enumerate() {
        wrapped.push(format!("-DWRITABLE_ROOT_{i}={}", r.display()));
    }
    for (i, r) in protected.iter().enumerate() {
        wrapped.push(format!("-DPROTECTED_WRITE_{i}={}", r.display()));
    }
    for (i, r) in cache_write_roots.iter().enumerate() {
        wrapped.push(format!("-DCACHE_ROOT_{i}={}", r.display()));
    }
    for (i, r) in read_denied_roots.iter().enumerate() {
        wrapped.push(format!("-DREAD_DENIED_{i}={}", r.display()));
    }
    for (i, r) in runtime_control_roots.iter().enumerate() {
        wrapped.push(format!("-DCONTROL_ROOT_{i}={}", r.display()));
    }
    wrapped.push("--".to_string());
    wrapped.push(program.to_string());
    wrapped.extend_from_slice(args);
    ("/usr/bin/sandbox-exec".to_string(), wrapped)
}

/// The seatbelt profile for a read-confined command (a read-only role).
///
/// This is an ALLOWLIST, not a deny list: the base policy is `(deny default)`
/// and the only readable paths are the roots the host computed for this spawn
/// (`read_allow_roots`), plus metadata on their ancestors so path resolution
/// works. A model command can `cat`, `grep`, `git log`, run a script or a
/// nested shell — all of them meet the same kernel rule, and none of them can
/// name a path outside the roots. Directory listings of an ancestor stay
/// denied: metadata permission reveals that a path exists, not what is in it.
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn macos_read_confined_command(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    read_denied_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    read_allow_roots: &[PathBuf],
) -> (String, Vec<String>) {
    let mut policy = String::from(SEATBELT_BASE);
    policy.push_str(SEATBELT_PROCESS_INSPECTION);
    policy.push_str("\n; read-confined: only the host-authorized roots are readable\n");
    // The broad base grants `user-preference-read` for normal commands. A
    // read-only seat must not read host preferences; last-match wins.
    policy.push_str("(deny user-preference-read)\n");
    // `/` and the standard symlink spellings are needed to resolve any
    // absolute path; reading the symlink itself is not a directory listing.
    // A data denial on `/` breaks ordinary path resolution (the executable
    // cannot start), so the root entry-name listing stays a documented
    // limitation rather than being closed here.
    policy.push_str(
        "(allow file-read* (literal \"/\") (literal \"/tmp\") (literal \"/var\") (literal \"/etc\"))\n",
    );
    let mut denied_ancestors: Vec<PathBuf> = Vec::new();
    for (i, root) in read_allow_roots.iter().enumerate() {
        policy.push_str(&format!(
            "(allow file-read* (subpath (param \"READ_ALLOW_{i}\")) (literal (param \"READ_ALLOW_{i}\")))\n"
        ));
        // Ancestor metadata: open("/a/b/c") has to resolve /a and /a/b. Emit
        // each ancestor once, as a parameter so no path is interpolated into
        // the policy text.
        let mut cursor = root.parent();
        while let Some(ancestor) = cursor {
            if !denied_ancestors.contains(&ancestor.to_path_buf()) {
                denied_ancestors.push(ancestor.to_path_buf());
            }
            cursor = ancestor.parent();
        }
    }
    for i in 0..denied_ancestors.len() {
        policy.push_str(&format!(
            "(allow file-read-metadata (literal (param \"READ_PARENT_{i}\")))\n"
        ));
    }
    // The metadata on `/` itself has no parent rule above.
    policy.push_str("(allow file-read-metadata (literal \"/\"))\n");

    let write_roots = writable_roots_for_scope(scope, scratch_root, cache_write_roots);
    let protected = protected_write_paths(scope);
    if scope.confines() {
        policy.push_str("(allow file-write*");
        for i in 0..write_roots.len() {
            policy.push_str(&format!(" (subpath (param \"WRITABLE_ROOT_{i}\"))"));
        }
        policy.push_str(")\n");
        for i in 0..protected.len() {
            policy.push_str(&format!(
                "(deny file-write* (subpath (param \"PROTECTED_WRITE_{i}\")))\n"
            ));
        }
        policy.push_str(
            "(deny file-write* (regex #\"(^|/)[Aa][Gg][Ee][Nn][Tt][Ss]\\.[Mm][Dd]$\"))\n",
        );
        for i in 0..cache_write_roots.len() {
            policy.push_str(&format!(
                "(deny file-write* (literal (param \"CACHE_ROOT_{i}\")))\n"
            ));
        }
    } else {
        // A read-confined seat is never Full, but if a malformed host context
        // ever paired the two, the read fence must still hold. Writes are not
        // this profile's subject in that case.
        policy.push_str("(allow file-write*)\n");
    }
    // The eval seal and the runtime control plane are last-match denials; they
    // survive every allow above.
    for i in 0..read_denied_roots.len() {
        policy.push_str(&format!(
            "(deny file-read* (subpath (param \"READ_DENIED_{i}\")) (literal (param \"READ_DENIED_{i}\")))\n"
        ));
    }
    for i in 0..runtime_control_roots.len() {
        policy.push_str(&format!(
            "(deny file-read* (subpath (param \"CONTROL_ROOT_{i}\")) (literal (param \"CONTROL_ROOT_{i}\")))\n"
        ));
        policy.push_str(&format!(
            "(deny file-write* (subpath (param \"CONTROL_ROOT_{i}\")) (literal (param \"CONTROL_ROOT_{i}\")))\n"
        ));
    }
    if !deny_network {
        policy.push_str("(allow network-outbound)\n(allow network-inbound)\n");
        policy.push_str(SEATBELT_NETWORK);
    }

    let mut wrapped = vec!["-p".to_string(), policy];
    for (i, r) in read_allow_roots.iter().enumerate() {
        wrapped.push(format!("-DREAD_ALLOW_{i}={}", r.display()));
    }
    for (i, r) in denied_ancestors.iter().enumerate() {
        wrapped.push(format!("-DREAD_PARENT_{i}={}", r.display()));
    }
    for (i, r) in write_roots.iter().enumerate() {
        wrapped.push(format!("-DWRITABLE_ROOT_{i}={}", r.display()));
    }
    for (i, r) in protected.iter().enumerate() {
        wrapped.push(format!("-DPROTECTED_WRITE_{i}={}", r.display()));
    }
    for (i, r) in cache_write_roots.iter().enumerate() {
        wrapped.push(format!("-DCACHE_ROOT_{i}={}", r.display()));
    }
    for (i, r) in read_denied_roots.iter().enumerate() {
        wrapped.push(format!("-DREAD_DENIED_{i}={}", r.display()));
    }
    for (i, r) in runtime_control_roots.iter().enumerate() {
        wrapped.push(format!("-DCONTROL_ROOT_{i}={}", r.display()));
    }
    wrapped.push("--".to_string());
    wrapped.push(program.to_string());
    wrapped.extend_from_slice(args);
    ("/usr/bin/sandbox-exec".to_string(), wrapped)
}

/// Paths under the workspace that remain write-denied while the project root is
/// writable (`.git` protection).
pub fn git_write_protected_paths(write_root: &Path) -> Vec<PathBuf> {
    let git = write_root.join(".git");
    // Prefer real path when present so seatbelt matches the vnode.
    let path = git.canonicalize().unwrap_or(git);
    vec![path]
}

/// Persistent execution configuration under the workspace that stays
/// write-denied while the project root is writable.
///
/// The workspace layer refuses tool-based edits to these directories; a shell
/// command would otherwise be a way to author a skill that a later session
/// loads without the human consent the `save_skill` path requires. The OS
/// boundary is the same one `.git` uses.
pub fn definition_write_protected_paths(write_root: &Path) -> Vec<PathBuf> {
    [write_root.join(".leveler/skills")].into_iter().collect()
}

/// Project instruction files under the workspace that stay write-denied while
/// the project root is writable.
///
/// `AGENTS.md` is policy text: the next turn loads it as authority. A shell
/// command that rewrites it would persist instructions the user never
/// approved, bypassing the file tool's path check. The same boundary that
/// protects `.git` and agent/skill definitions applies to it.
pub fn policy_write_protected_paths(write_root: &Path) -> Vec<PathBuf> {
    vec![write_root.join("AGENTS.md")]
}

/// Directories whose recursive walk never contributes rule documents. They are
/// build output or installed dependencies, not repository policy: walking them
/// would make every confined command pay for `node_modules`/`target` size.
const POLICY_WALK_PRUNED: &[&str] = &[
    ".git",
    ".leveler",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".next",
    ".nuxt",
    "dist",
    "build",
];

/// A unit of the walk is a directory; this bounds pathological trees. Hitting
/// it is reported (the result is never silently presented as complete).
const POLICY_WALK_LIMIT: usize = 50_000;

/// Every **existing** rule document under `write_root`, plus the `.leveler`
/// directory that owns the definition namespaces.
///
/// The loader reads `AGENTS.md` at any depth, `.leveler/instructions.md` and
/// `.leveler/rules/*.md`; the shell's write fence must cover the same set, not
/// only the root document. Existing files can carry the label; a path that
/// does not exist yet is a platform limitation reported separately (Windows
/// cannot name-fence a path that does not exist).
///
/// `.leveler` itself is included when it exists: that is what makes a missing
/// `.leveler/skills` directory unforgeable for the
/// confined shell — creating the child requires writing the parent, and the
/// parent is Medium. Without it, a shell command could author a definition
/// directory that a later session loads without consent.
///
/// The walk does not follow reparse points (a link out of the workspace is not
/// policy this repository owns) and prunes generated/dependency trees listed
/// in [`POLICY_WALK_PRUNED`].
pub(crate) fn existing_policy_write_protected_paths(write_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let leveler = write_root.join(".leveler");
    if leveler.is_dir() {
        out.push(leveler.clone());
    } else {
        let instructions = leveler.join("instructions.md");
        if instructions.is_file() {
            out.push(instructions);
        }
    }
    let rules = leveler.join("rules");
    if !out.contains(&leveler)
        && rules.is_dir()
        && let Ok(entries) = std::fs::read_dir(&rules)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            {
                out.push(path);
            }
        }
    }
    let mut budget = POLICY_WALK_LIMIT;
    collect_existing_rule_documents(write_root, &mut out, &mut budget);
    out.sort();
    out.dedup();
    out
}

fn is_rule_document_name(name: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        name.to_string_lossy().eq_ignore_ascii_case("AGENTS.md")
    }
    #[cfg(not(windows))]
    {
        name == "AGENTS.md"
    }
}

fn collect_existing_rule_documents(directory: &Path, out: &mut Vec<PathBuf>, budget: &mut usize) {
    if *budget == 0 {
        tracing::warn!(
            root = %directory.display(),
            "policy-document walk budget exhausted; some existing AGENTS.md files are not write-protected"
        );
        return;
    }
    *budget -= 1;
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        let name = entry.file_name();
        // Never follow a link: policy is the repository's own files, and a
        // link that leaves the tree is not this workspace's rule source.
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let text = name.to_string_lossy();
            if POLICY_WALK_PRUNED
                .iter()
                .any(|skip| text.eq_ignore_ascii_case(skip))
            {
                continue;
            }
            collect_existing_rule_documents(&entry.path(), out, budget);
        } else if file_type.is_file() && is_rule_document_name(&name) {
            out.push(entry.path());
        }
    }
}

/// Every path inside a writable scope that stays write-denied. One list feeds
/// both the Unix profile and the Windows integrity lease, so a path protected
/// on one backend cannot silently lose its protection on another.
///
/// The macOS Seatbelt profile, the Linux bwrap binds and the Windows
/// integrity lease all consume this one list, so a resource protected on one
/// backend cannot silently lose its protection on another.
pub(crate) fn protected_write_paths(scope: &WriteScope) -> Vec<PathBuf> {
    let mut protected = Vec::new();
    match scope {
        WriteScope::ScopedWorkspace { root, excluded, .. } => {
            protected.extend(git_write_protected_paths(root));
            protected.extend(definition_write_protected_paths(root));
            protected.extend(policy_write_protected_paths(root));
            protected.extend(existing_policy_write_protected_paths(root));
            protected.extend(excluded.iter().cloned());
        }
        WriteScope::Workspace { root } => {
            protected.extend(git_write_protected_paths(root));
            protected.extend(definition_write_protected_paths(root));
            protected.extend(policy_write_protected_paths(root));
            protected.extend(existing_policy_write_protected_paths(root));
        }
        WriteScope::WorkspaceWithGit { root } => {
            protected.extend(definition_write_protected_paths(root));
            protected.extend(policy_write_protected_paths(root));
            protected.extend(existing_policy_write_protected_paths(root));
        }
        _ => {}
    }
    dedupe_protected_paths(protected)
}

/// Drop a protected path whose ancestor is also protected: the ancestor's
/// boundary already covers it, and leasing both would label and restore the
/// same subtree twice.
fn dedupe_protected_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for path in paths {
        if out.iter().any(|kept| path.starts_with(kept)) {
            continue;
        }
        out.retain(|kept| !kept.starts_with(&path));
        out.push(path);
    }
    out
}

/// Directories a confined process may write to.
///
/// The set is: the workspace (when the scope has one), one private,
/// host-created scratch directory, a Leveler-owned per-workspace tool cache,
/// and, for an ordinary workspace scope, the platform's shared temporary
/// directory. Explicitly scoped/pre-claim processes receive only private temp.
/// Environment redirection for `$TMPDIR` and the toolchain caches is applied by
/// [`apply_sandbox_environment`].
///
/// Never add a whole user directory or a host tool/config directory here: those
/// hold authority another process owns, and a cache compatibility allowance
/// must not turn into persistence over it. The shared temp directory is a
/// different thing — the OS already lets any process write there, and ordinary
/// temporary files are a normal development capability the Auto contract
/// allows. Excluding it made the sandbox narrower than the policy that admitted
/// the call: `WriteScope::Workspace` documents "this root plus the standard
/// temp dirs", while a literal `/tmp` write died with EPERM.
#[cfg(unix)]
fn shared_temp_write_roots() -> Vec<PathBuf> {
    // The one temp location POSIX guarantees. On macOS `/tmp` canonicalizes to
    // `/private/tmp`, which is the vnode seatbelt matches.
    vec![PathBuf::from("/tmp")]
}

#[cfg(not(unix))]
fn shared_temp_write_roots() -> Vec<PathBuf> {
    // Windows confines by ACL label, not by an argv profile, and its temp
    // handling is not part of this contract.
    Vec::new()
}

/// Whether `path` names a location under the shared temporary root the confined
/// profile grants.
///
/// Both the lexical form a shell script writes (`/tmp/x`) and the resolved form
/// the kernel matches (macOS: `/private/tmp/x`) count, because they are the same
/// directory. This lives beside the profile's own root list on purpose: the
/// classifier that decides whether to ASK and the sandbox that decides whether
/// to allow must read the same fact, or Auto would ask for a write it then
/// permits (or worse, allow one it then denies).
///
/// A `..` segment is never accepted here — `Path::starts_with` is lexical, and
/// `/tmp/../etc/passwd` starts with `/tmp` while naming `/etc/passwd`.
pub(crate) fn is_shared_temp_path(path: &str) -> bool {
    let candidate = Path::new(path);
    if !candidate.is_absolute() || candidate.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    shared_temp_write_roots().iter().any(|root| {
        let resolved = root.canonicalize().unwrap_or_else(|_| root.clone());
        candidate.starts_with(root) || candidate.starts_with(&resolved)
    })
}

fn confined_writable_roots(
    workspace_root: Option<&Path>,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    include_shared_temp: bool,
) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if !p.is_dir() {
            return;
        }
        let real = p.canonicalize().unwrap_or(p);
        if !roots.contains(&real) {
            roots.push(real);
        }
    };
    if let Some(workspace_root) = workspace_root {
        add(workspace_root.to_path_buf());
    }
    if let Some(scratch_root) = scratch_root {
        add(scratch_root.to_path_buf());
    }
    for cache_root in cache_write_roots {
        add(cache_root.clone());
    }
    if include_shared_temp {
        for temp_root in shared_temp_write_roots() {
            add(temp_root);
        }
    }
    roots
}

/// Writable roots for a pre-claim (read-only-workspace) process: scratch,
/// toolchain caches only. A shared temp grant would also grant any unclaimed
/// workspace or foreign resource beneath /tmp.
fn writable_roots_without_workspace(
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
) -> Vec<PathBuf> {
    confined_writable_roots(None, scratch_root, cache_write_roots, false)
}

fn writable_roots(
    root: &Path,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
) -> Vec<PathBuf> {
    confined_writable_roots(Some(root), scratch_root, cache_write_roots, true)
}

/// The write roots one [`WriteScope`] authorizes. `Unrestricted` authorizes
/// nothing here because it is not confined at all; `None` is the pre-claim
/// scope, which may write to scratch and caches but not to the workspace.
fn writable_roots_for_scope(
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
) -> Vec<PathBuf> {
    match scope {
        WriteScope::ScopedWorkspace { allowed, .. } => {
            let mut roots = writable_roots_without_workspace(scratch_root, cache_write_roots);
            roots.extend(allowed.iter().cloned());
            roots
        }
        WriteScope::Unrestricted => Vec::new(),
        WriteScope::None => writable_roots_without_workspace(scratch_root, cache_write_roots),
        WriteScope::Workspace { root } | WriteScope::WorkspaceWithGit { root } => {
            writable_roots(root, scratch_root, cache_write_roots)
        }
    }
}

/// AppContainer write grants also authorize reading the granted tree.
/// The caller supplies canonical roots from both launcher arguments.
#[cfg(any(windows, test))]
fn protected_grant_overlap(protected: &[PathBuf], reads: &[PathBuf], writes: &[PathBuf]) -> bool {
    reads.iter().chain(writes).any(|root| {
        protected
            .iter()
            .any(|path| root.starts_with(path) || path.starts_with(root))
    })
}

mod host_cache;
mod verify_source;
pub(crate) use host_cache::{
    SandboxPaths, SandboxScratch, apply_sandbox_environment, prepare_sandbox_paths,
};

/// True when `arg` looks like an absolute filesystem path the model might use
/// to bypass `read`.
///
/// - Unix: `/Users/…/other/repo/AGENTS.md`
/// - Windows: `C:\Users\…\other\repo\AGENTS.md`, `\\?\C:\…`, UNC `\\server\share\…`
///
/// Flags (`-n`) and relative paths are ignored. On non-Windows hosts, drive
/// letters like `C:\foo` are **not** treated as absolute (so Unix tests stay
/// stable); Windows builds use `Path::is_absolute`.
pub fn looks_like_absolute_path_arg(arg: &str) -> bool {
    if arg.is_empty() || arg.starts_with('-') {
        return false;
    }
    let p = Path::new(arg);
    if p.is_absolute() {
        return true;
    }
    // Explicit Windows shapes even when this binary is built for Unix (docs /
    // cross-tests). Real Windows relies on `Path::is_absolute` above.
    #[cfg(not(windows))]
    {
        let b = arg.as_bytes();
        // `C:\` or `C:/`
        if b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/')
        {
            return true;
        }
        // UNC `\\server\share`
        if arg.starts_with("\\\\") || arg.starts_with("//") {
            return true;
        }
    }
    false
}

/// Build the Linux `bwrap` (bubblewrap) invocation:
/// bind-mount the whole filesystem read-only, then re-`--bind` each writable
/// root read-write, with `--dev`/`--proc` for a minimal working environment and
/// `--unshare-net` when the network is denied. Requires `bwrap` on PATH.
///
/// NOTE: the argv assembly ([`bwrap_args`]) is unit-tested on any platform, but
/// the actual isolation can only be verified on Linux.
#[cfg(target_os = "linux")]
fn linux_sandbox_command(
    program: &str,
    args: &[String],
    deny_network: bool,
    scope: &WriteScope,
    scratch_root: Option<&Path>,
    cache_write_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
    read_scope: &crate::ReadScope,
    read_allow_roots: &[PathBuf],
) -> (String, Vec<String>) {
    if read_scope.is_confined() {
        let write_roots = writable_roots_for_scope(scope, scratch_root, cache_write_roots);
        let protected = protected_write_paths(scope);
        return (
            "bwrap".to_string(),
            bwrap_read_confined_args(
                program,
                args,
                deny_network,
                read_allow_roots,
                &write_roots,
                &protected,
                runtime_control_roots,
            ),
        );
    }
    if !scope.confines() {
        // No write confinement (EffectAuto): the control plane still has to be
        // hidden from an Agent command. That needs a mount namespace, so the
        // request is wrapped in bwrap with `/` bound read-write and a tmpfs over
        // the control directory. Without bwrap `runtime_control_roots` is empty
        // by construction (see `runtime_control_read_fence_available_in`), and
        // the direct-execution capability is refused instead, so no unenforced
        // claim is made. Full never reaches this function.
        if !runtime_control_roots.is_empty() {
            let roots = [PathBuf::from("/")];
            return (
                "bwrap".to_string(),
                bwrap_args(
                    program,
                    args,
                    deny_network,
                    &roots,
                    &[],
                    runtime_control_roots,
                ),
            );
        }
        // No write confinement (full-access or an unenforceable control fence):
        // only optionally drop the network, via a fresh network namespace.
        if deny_network {
            let mut wrapped = vec![
                "--user".to_string(),
                "--map-root-user".to_string(),
                "--net".to_string(),
                program.to_string(),
            ];
            wrapped.extend_from_slice(args);
            return ("unshare".to_string(), wrapped);
        }
        return (program.to_string(), args.to_vec());
    }
    // Pre-claim (`None`): bwrap binds `/` read-only and then re-binds each
    // writable root rw — omitting the workspace leaves it read-only while
    // scratch and toolchain caches stay usable. One shared protected list
    // covers `.git`, definitions and AGENTS.md on every backend.
    let roots = writable_roots_for_scope(scope, scratch_root, cache_write_roots);
    let protected = protected_write_paths(scope);
    (
        "bwrap".to_string(),
        bwrap_args(
            program,
            args,
            deny_network,
            &roots,
            &protected,
            runtime_control_roots,
        ),
    )
}

/// Assemble the `bwrap` argument vector for the given writable roots. Pure so it
/// can be tested on any platform. `/` is bound read-only, each writable root is
/// re-bound read-write, then `/dev` and `/proc` are mounted inside the new
/// namespace, protected paths (e.g. `.git`) are re-bound read-only, and the real
/// command is appended last.
#[cfg(any(target_os = "linux", test))]
fn bwrap_args(
    program: &str,
    args: &[String],
    deny_network: bool,
    roots: &[PathBuf],
    protected: &[PathBuf],
    runtime_control_roots: &[PathBuf],
) -> Vec<String> {
    let mut a: Vec<String> = vec!["--ro-bind".to_string(), "/".to_string(), "/".to_string()];
    for r in roots {
        let p = r.display().to_string();
        a.push("--bind".to_string());
        a.push(p.clone());
        a.push(p);
    }
    // Mount these after the writable root binds: EffectAuto re-binds `/`
    // read-write, and mounting before that would replace the fresh PID-
    // namespace `/proc` (and `/dev`) with the outer host's mounts.
    a.extend([
        "--dev".to_string(),
        "/dev".to_string(),
        "--proc".to_string(),
        "/proc".to_string(),
    ]);
    // After writable binds, re-lock .git and every policy/definition path as
    // read-only. bwrap can mount only an existing destination; a missing path
    // is left absent rather than materialized. Creating it here would change
    // the workspace (an empty `.git` even breaks Go's VCS detection), and
    // bwrap cannot name-fence a path that does not exist. The residual is
    // documented in SECURITY.md: a confined command may create a protected
    // path that did not exist before it ran.
    for p in protected {
        if !p.exists() {
            continue;
        }
        let s = p.display().to_string();
        a.push("--ro-bind".to_string());
        a.push(s.clone());
        a.push(s);
    }
    // Runtime control lives in a directory the bounded command has no business
    // reading: it holds the trusted-local socket, its ownership lock and the
    // access token. An empty tmpfs at the same path hides the directory in the
    // child's mount namespace. This runs after writable binds so a workspace
    // that happens to contain the home cannot re-expose it.
    for p in runtime_control_roots {
        if !p.exists() {
            continue;
        }
        let s = p.display().to_string();
        if p.is_dir() {
            a.push("--tmpfs".to_string());
            a.push(s);
        } else {
            // A control file (hooks/permissions) is hidden behind /dev/null:
            // reads see nothing and the read-only bind refuses writes. A file
            // that does not exist yet cannot be fenced by bwrap; that residual
            // is the same one already documented for protected paths.
            a.push("--ro-bind".to_string());
            a.push("/dev/null".to_string());
            a.push(s);
        }
    }
    if deny_network {
        a.push("--unshare-net".to_string());
    }
    // Lifecycle: the command tree lives in a PID namespace whose init is this
    // bwrap process. A descendant that calls `setsid` (or double-forks) is
    // still inside that namespace, so when the runtime kills bwrap the kernel
    // kills the whole namespace. `--die-with-parent` extends the same rule to
    // a runtime crash.
    a.push("--unshare-pid".to_string());
    a.push("--die-with-parent".to_string());
    a.push(program.to_string());
    a.extend_from_slice(args);
    a
}

/// Assemble the `bwrap` argument vector for a read-confined command.
///
/// Unlike the write-confined argv, this one does NOT bind `/` read-only. The
/// mount namespace starts empty (bubblewrap's own tmpfs root) and receives
/// only the host-authorized read roots (read-only), the write roots this scope
/// authorizes (read-write), and a minimal `/proc` + `/dev`. A path the host did
/// not authorize is simply absent from the namespace — `cat /home/other/repo`,
/// a relative `../` escape and a symlink pointing outside all fail at the mount
/// table, not at a shell-string check.
///
/// `--unshare-pid` and `--die-with-parent` close the lifecycle escape: every
/// descendant, including one that calls `setsid`, lives in the namespace whose
/// init is this bwrap process. When the runtime kills bwrap, the kernel kills
/// the namespace's remaining processes; no detached grandchild survives.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bwrap_read_confined_args(
    program: &str,
    args: &[String],
    deny_network: bool,
    read_roots: &[PathBuf],
    write_roots: &[PathBuf],
    protected: &[PathBuf],
    runtime_control_roots: &[PathBuf],
) -> Vec<String> {
    let mut a: Vec<String> = vec!["--proc".to_string(), "/proc".to_string()];
    a.extend(["--dev".to_string(), "/dev".to_string()]);
    let pseudo = |path: &Path| matches!(path.to_str(), Some("/proc") | Some("/dev") | Some("/sys"));
    for root in read_roots {
        if !root.exists() || pseudo(root) {
            continue;
        }
        let path = root.display().to_string();
        a.push("--ro-bind".to_string());
        a.push(path.clone());
        a.push(path);
    }
    for root in write_roots {
        if !root.exists() {
            continue;
        }
        let path = root.display().to_string();
        a.push("--bind".to_string());
        a.push(path.clone());
        a.push(path);
    }
    for path in protected {
        if !path.exists() {
            continue;
        }
        let path = path.display().to_string();
        a.push("--ro-bind".to_string());
        a.push(path.clone());
        a.push(path);
    }
    // The control plane is normally absent from the namespace entirely; hide
    // it explicitly when an authorized root contains it (a workspace at $HOME).
    for path in runtime_control_roots {
        if !path.exists() {
            continue;
        }
        let spelling = path.display().to_string();
        if path.is_dir() {
            a.push("--tmpfs".to_string());
        } else {
            a.push("--ro-bind".to_string());
            a.push("/dev/null".to_string());
        }
        a.push(spelling);
    }
    if deny_network {
        a.push("--unshare-net".to_string());
    }
    a.push("--unshare-pid".to_string());
    a.push("--die-with-parent".to_string());
    a.push(program.to_string());
    a.extend_from_slice(args);
    a
}

/// Whether the RUNNER completed the execution, independent of what the executed
/// program reported.
///
/// Execution outcome and command outcome are two orthogonal axes. A command
/// that spawned, ran to completion and exited 101 is an execution SUCCESS whose
/// process reported a non-zero result — `cargo test` failing a test is not a
/// broken tool. Collapsing the two into one boolean is what made
/// `exit_code != 0` indistinguishable from "the tool could not run", and every
/// metric downstream of that (tool-error counts, recovery rounds) inherited the
/// error.
///
/// `Completed` therefore says nothing about the exit code: read
/// [`ProcessOutput::exit_code`] for the program's own result. Consumers that
/// need "did it succeed" ask for the exit code; consumers that need "did the
/// tool work" ask for this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionStatus {
    /// The process spawned, ran to completion inside its time budget, and was
    /// reaped. Its exit code may be anything, including non-zero.
    Completed,
    /// The process could not be spawned at all (missing binary, permission,
    /// exec failure). Nothing ran, so there is no command outcome.
    SpawnFailed,
    /// The runtime's own I/O failed while supervising the process.
    IoError,
    /// The process exceeded its time budget and the runtime killed it. The exit
    /// code is whatever the kill produced and is not the program's own result.
    TimedOut,
    /// The call was cancelled and the whole process tree is confirmed gone.
    Cancelled,
    /// Cancellation was requested and the tree was signalled, but its
    /// termination could not be confirmed.
    CancelUnconfirmed,
    /// The OS confinement layer refused or failed to set up the sandbox, so the
    /// process was never started under the policy it was admitted with.
    SandboxPolicy,
    /// Process-tree setup (Windows Job Object) failed before the process ran.
    ProcessTreeSetup,
}

impl ToolExecutionStatus {
    /// Whether the tool failed to execute the command, as opposed to executing
    /// it and reporting a result. `TimedOut` and cancellation are execution
    /// failures: the program did not run to its own completion.
    pub fn is_execution_failure(self) -> bool {
        !matches!(self, Self::Completed)
    }
}

/// The result of running a process.
#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// Whether retained output or bounded live delivery omitted bytes.
    pub truncated: bool,
    /// Lower bound on bytes omitted across retained output and live delivery.
    /// A byte lost in both is counted once; the channels may overlap.
    pub dropped_bytes: u64,
    /// Bytes the bounded live channel could not deliver.
    ///
    /// The retained capture is unaffected, but a caller that builds its own
    /// record from the live stream (the user shell keeps the interleaved tail
    /// it streamed) must know when that record can be missing bytes — the
    /// channel drops rather than block the child, so the dropped chunks can
    /// include the end of the output.
    pub live_dropped_bytes: u64,
}

impl ProcessOutput {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }

    /// The tool's own execution status. A non-zero `exit_code` stays
    /// [`ToolExecutionStatus::Completed`]: the program ran and reported its
    /// result, which is the information the caller asked for.
    pub fn execution_status(&self) -> ToolExecutionStatus {
        if self.timed_out {
            ToolExecutionStatus::TimedOut
        } else {
            ToolExecutionStatus::Completed
        }
    }
}

/// Errors from running a process.
#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error("failed to spawn `{program}`: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
    #[error("io error while running `{program}`: {source}")]
    Io {
        program: String,
        source: std::io::Error,
    },
    /// Cancelled, and the whole process tree is confirmed gone.
    #[error("command was cancelled")]
    Cancelled,
    /// Cancellation was requested and the tree was signalled, but the runtime
    /// could not confirm every process in it exited. Never report this as a
    /// completed stop.
    #[error("command was cancelled, but its process tree could not be confirmed terminated")]
    CancelUnconfirmed,
    #[error("{0}")]
    SandboxPolicy(String),
    /// Windows Job Object create/assign failed; process was not left running plain.
    #[error("process-tree (Job) setup failed: {0}")]
    ProcessTreeSetup(String),
}

impl ProcessError {
    /// Which execution failure this is, for callers that must report a
    /// machine-readable reason. Every variant here means the process did not run
    /// to its own completion, so there is no command outcome to read.
    pub fn execution_status(&self) -> ToolExecutionStatus {
        match self {
            Self::Spawn { .. } => ToolExecutionStatus::SpawnFailed,
            Self::Io { .. } => ToolExecutionStatus::IoError,
            Self::Cancelled => ToolExecutionStatus::Cancelled,
            Self::CancelUnconfirmed => ToolExecutionStatus::CancelUnconfirmed,
            Self::SandboxPolicy(_) => ToolExecutionStatus::SandboxPolicy,
            Self::ProcessTreeSetup(_) => ToolExecutionStatus::ProcessTreeSetup,
        }
    }
}

/// How a cancelled command ended, as the execution layer established it.
/// Carried to clients so "stopped" is only ever shown when it is proven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandStop {
    /// The whole process tree was confirmed gone.
    Confirmed,
    /// The tree was signalled, but its termination could not be confirmed.
    Unconfirmed,
}

/// Which pipe a live output chunk came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// One live output chunk from a streaming run. Chunks are emitted in the
/// order the runtime read them per pipe; cross-pipe interleaving is
/// best-effort (never claimed byte-perfect).
#[derive(Debug, Clone)]
pub struct OutputChunk {
    pub stream: OutputStream,
    pub text: String,
}

/// Input the person's foreground client sends to a PTY-backed user shell.
///
/// This is interactive terminal input, not a queued command: it is written to
/// the live PTY exactly once and never replayed or persisted.
#[derive(Debug, Clone)]
pub enum PtyInput {
    Write(Vec<u8>),
    Resize(PtySize),
}

/// A still-running process whose output has already started streaming and
/// whose lifecycle is being handed to a longer-lived owner.
///
/// The process, its pipes and its reader tasks are the SAME ones the
/// foreground run created. Nothing is respawned and no output is re-read:
/// the receiver that fed the foreground continues to receive both pipes until
/// the new owner finishes them with [`CommandRunner::finish_handoff`].
pub struct ProcessHandoff {
    pub process: ManagedProcess,
    pub stdout_task: tokio::task::JoinHandle<(String, u64, u64)>,
    pub stderr_task: tokio::task::JoinHandle<(String, u64, u64)>,
    /// Cancels a detached grandchild holding a pipe open after the child exits.
    pub drain: CancellationToken,
    /// The request that produced this process (caps, timeout, program name).
    pub request: ProcessRequest,
    /// Process start, retained so the adopter's duration covers the whole
    /// execution rather than only the backgrounded part.
    pub started: std::time::Instant,
}

/// Outcome of a run that may be handed to another lifecycle owner.
pub enum StreamOutcome {
    Completed(Result<ProcessOutput, ProcessError>),
    HandedOff(Box<ProcessHandoff>),
}

/// The platform shell wrapper for a raw command string: `sh -c` on Unix,
/// `cmd /C` on Windows. THE single copy — the agent `shell_command` tool,
/// approval classification, and user shell execution all consume this so the
/// executed shape and the classified shape can never drift.
pub fn shell_invocation(cmd: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        ("cmd".into(), vec!["/C".into(), cmd.to_string()])
    }
    #[cfg(not(windows))]
    {
        ("sh".into(), vec!["-c".into(), cmd.to_string()])
    }
}

/// The working directory a spawned command is given.
///
/// [`crate::Workspace::new`] canonicalizes, and a canonical Windows path
/// carries the verbatim prefix (`\\?\C:\…`). Keeping that internally is
/// correct — path-safety comparisons must be against exactly one spelling of
/// the tree — but it is not correct to hand to a child process. `cmd.exe`
/// reads any leading `\\` as UNC, refuses it as a working directory, and
/// silently starts in `C:\Windows` instead. The command then fails for a
/// reason that reads like a missing tool, and the transcript never mentions
/// the path.
///
/// Only the verbatim prefix is removed. A real UNC path (`\\server\share`) is
/// a different thing and passes through untouched, and so does any path that
/// is not verbatim.
pub(crate) fn child_working_directory(path: &Path) -> PathBuf {
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        // Rebuilt from components rather than trimmed by string offset: the
        // prefix is only 4 characters wide, and slicing an `OsStr` would mean
        // assuming it is UTF-8, which a Windows path is not required to be.
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return path.to_path_buf();
        };
        let mut plain = match prefix.kind() {
            Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", char::from(drive))),
            // `\\?\UNC\server\share` is the verbatim spelling of the real UNC
            // share `\\server\share`, and normalizing it must not lose the
            // share — that is what would turn a UNC path into a local one.
            Prefix::VerbatimUNC(server, share) => {
                let mut unc = PathBuf::from(r"\\");
                unc.push(server);
                unc.push(share);
                unc
            }
            _ => return path.to_path_buf(),
        };
        for component in components {
            match component {
                // The base already carries the root and the prefix does not
                // want a `.` segment; everything else is a real component.
                Component::RootDir | Component::CurDir => {}
                other => plain.push(other.as_os_str()),
            }
        }
        plain
    }
}

/// The user command's own exit, reported by the Linux background launcher
/// wrapper while it keeps the PID namespace (and the task's process group)
/// alive for descendants the launcher left behind.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BackgroundLauncherExit {
    pub(crate) exit_code: i32,
    /// Whether another process in the sandbox PID namespace existed when the
    /// command exited. A report with no descendants is a soon-terminal fact;
    /// the task must wait for the namespace to finish instead of publishing a
    /// transient running failure.
    pub(crate) left_descendants: bool,
}

#[cfg(any(target_os = "linux", test))]
const BACKGROUND_LAUNCHER_FD: i32 = 9;

/// Runs the requested command inside the sandbox PID namespace, reports its
/// exit and whether it left descendants, then stays alive until the namespace
/// contains no process besides PID 1 (the bubblewrap reaper) and the wrapper.
/// Bubblewrap kills the whole PID namespace when its main process exits, so a
/// background launcher that exits while leaving a service behind needs this
/// keeper to preserve the process-group lifetime contract.
#[cfg(any(target_os = "linux", test))]
const BACKGROUND_WRAPPER_SCRIPT: &str = r#"
"$@" 9>&-
code=$?
# The keeper outlives its host: a dead reader must not SIGPIPE the keeper
# and tear down the PID namespace with the workload still inside it.
trap '' 13
me=$$
others=0
for dir in /proc/[0-9]*; do
    pid=${dir#/proc/}
    case "$pid" in
        1|"$me") continue ;;
    esac
    if [ -d "$dir" ]; then
        others=1
        break
    fi
done
if [ "$others" -eq 0 ]; then
    printf '%s 0\n' "$code" >&9 2>/dev/null || true
    exec 9>&-
    exit "$code"
fi
printf '%s 1\n' "$code" >&9 2>/dev/null || true
exec 9>&-
while :; do
    sleep 0.05 2>/dev/null || true
    others=0
    for dir in /proc/[0-9]*; do
        pid=${dir#/proc/}
        case "$pid" in
            1|"$me") continue ;;
        esac
        if [ -d "$dir" ]; then
            others=1
            break
        fi
    done
    [ "$others" -eq 0 ] && break
done
exit "$code"
"#;

/// Replace the trailing requested program/args in a bubblewrap argv with the
/// background launcher wrapper. Returns `None` when the argv does not have the
/// expected shape so the caller can keep the unwrapped behavior rather than
/// guess. Pure so it is testable on every platform.
#[cfg(any(target_os = "linux", test))]
fn wrap_background_bwrap_args(
    argv: Vec<String>,
    original_program: &str,
    original_args: &[String],
) -> Option<Vec<String>> {
    let trailing = 1 + original_args.len();
    if argv.len() < trailing {
        return None;
    }
    let start = argv.len() - trailing;
    if argv[start] != original_program || &argv[start + 1..] != original_args {
        return None;
    }
    let mut wrapped = argv[..start].to_vec();
    wrapped.push("/bin/sh".to_string());
    wrapped.push("-c".to_string());
    wrapped.push(BACKGROUND_WRAPPER_SCRIPT.to_string());
    wrapped.push("leveler-background".to_string());
    wrapped.push(original_program.to_string());
    wrapped.extend_from_slice(original_args);
    Some(wrapped)
}

#[cfg(target_os = "linux")]
fn spawn_background_exit_reader(
    stream: std::os::unix::net::UnixStream,
) -> tokio::sync::oneshot::Receiver<BackgroundLauncherExit> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("leveler-bg-exit".to_string())
        .spawn(move || {
            use std::io::BufRead;
            let mut reader = std::io::BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() {
                let mut fields = line.split_whitespace();
                let parsed = fields
                    .next()
                    .and_then(|code| code.parse::<i32>().ok())
                    .zip(fields.next().and_then(|flag| flag.parse::<u8>().ok()));
                if let Some((exit_code, flag)) = parsed {
                    let _ = sender.send(BackgroundLauncherExit {
                        exit_code,
                        left_descendants: flag != 0,
                    });
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "background launcher exit reader could not start");
    }
    receiver
}

/// Runs external commands.
#[derive(Debug, Clone)]
pub struct CommandRunner {
    environment: std::sync::Arc<leveler_core::EnvSnapshot>,
    /// Linux: tie the child to this process with `PR_SET_PDEATHSIG`. The
    /// supervisor of background work turns it off: a supervised workload must
    /// outlive a crash of the process that requested it — and of the host that
    /// spawned it — so the next host can adopt and observe it. A foreground
    /// command keeps it: nobody adopts an orphaned shell.
    parent_death_signal: bool,
    /// Unix: install the crash-orphan cleanup guard for every foreground
    /// process group (the macOS/BSD boundary; Linux also has PDEATHSIG for the
    /// direct child). Disabled together with `parent_death_signal` for
    /// supervised background work, which is owned by its registry/host instead
    /// of by this process.
    #[cfg(unix)]
    orphan_guard: bool,
}

impl Default for CommandRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRunner {
    pub fn new() -> Self {
        Self {
            environment: std::sync::Arc::new(leveler_core::environment().clone()),
            parent_death_signal: true,
            #[cfg(unix)]
            orphan_guard: true,
        }
    }

    pub fn with_environment(environment: std::sync::Arc<leveler_core::EnvSnapshot>) -> Self {
        Self {
            environment,
            parent_death_signal: true,
            #[cfg(unix)]
            orphan_guard: true,
        }
    }

    /// Keep a supervised child alive when its spawning process dies. See the
    /// field note; background supervision is the only caller. On Linux this
    /// also enables the background launcher wrapper that preserves the
    /// launcher-exit/descendant contract inside the PID-namespace sandbox.
    pub fn without_parent_death_signal(mut self) -> Self {
        self.parent_death_signal = false;
        #[cfg(unix)]
        {
            self.orphan_guard = false;
        }
        self
    }

    /// The immutable environment snapshot every child is built from.
    pub fn environment(&self) -> &std::sync::Arc<leveler_core::EnvSnapshot> {
        &self.environment
    }

    /// Spawn the process and collect its output, honoring timeout and
    /// cancellation. stdout and stderr are drained concurrently so a chatty
    /// process cannot deadlock on a full pipe.
    pub async fn run(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
    ) -> Result<ProcessOutput, ProcessError> {
        self.run_observed(request, cancellation, None).await
    }

    /// Like [`Self::run`], but each output chunk is ALSO sent on `chunks` as
    /// it is read (user shell live view). Same request policy, same sandbox,
    /// same process-tree termination — one execution substrate, two read
    /// modes. The retained `ProcessOutput` stays capped exactly like `run`;
    /// the stream is not (consumers keep their own bounded buffers).
    pub async fn run_streaming(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<OutputChunk>,
    ) -> Result<ProcessOutput, ProcessError> {
        self.run_observed(request, cancellation, Some(chunks)).await
    }

    /// Run with streaming output, but let a longer-lived owner take over the
    /// exact running process without killing or respawning it.
    ///
    /// `handoff` is a request, not a command: if the child exits (or is
    /// cancelled) before the signal is observed, the ordinary terminal result
    /// wins and nothing is transferred.
    pub async fn run_streaming_handoff(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<OutputChunk>,
        handoff: CancellationToken,
    ) -> StreamOutcome {
        self.run_streaming_handoff_tee(request, cancellation, chunks, handoff, None)
            .await
    }

    /// [`Self::run_streaming_handoff`] with an exact on-disk copy of both raw
    /// streams. The copy continues across a handoff because it lives in the
    /// same reader tasks the new owner receives.
    pub async fn run_streaming_handoff_tee(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<OutputChunk>,
        handoff: CancellationToken,
        tee: Option<OutputTee>,
    ) -> StreamOutcome {
        self.run_streaming_handoff_tee_guarded(request, cancellation, chunks, handoff, tee, None)
            .await
    }

    /// Like [`Self::run_streaming_handoff_tee`], with one host-owned watchdog
    /// installed immediately after the child is spawned.
    ///
    /// The guard receives the process identity while the child is alive. A
    /// foreground execution uses it to establish cleanup that survives a
    /// SIGKILL of this runtime (macOS has no `PDEATHSIG`). If the guard cannot
    /// be established the child is killed before it can do work and the call
    /// returns a policy refusal; an execution without its cleanup boundary is
    /// not started.
    pub async fn run_streaming_handoff_tee_guarded(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<OutputChunk>,
        handoff: CancellationToken,
        tee: Option<OutputTee>,
        guard: Option<Box<dyn FnOnce(ProcessIdentity) -> Result<(), String> + Send>>,
    ) -> StreamOutcome {
        let process = match self.spawn(&request).await {
            Ok(process) => process,
            Err(error) => return StreamOutcome::Completed(Err(error)),
        };
        if let Some(guard) = guard
            && let Err(message) = guard(process.identity())
        {
            process.identity().kill_tree();
            return StreamOutcome::Completed(Err(ProcessError::SandboxPolicy(message)));
        }
        let started = std::time::Instant::now();
        drive_to_completion_inner(
            process,
            &request,
            cancellation,
            Some(chunks),
            Some(handoff),
            started,
            tee,
        )
        .await
    }

    /// Finish a handed-off process under its new owner. The process, pipes,
    /// reader tasks and drain token are the ones from the foreground run.
    pub async fn finish_handoff(
        &self,
        handoff: ProcessHandoff,
        cancellation: CancellationToken,
    ) -> Result<ProcessOutput, ProcessError> {
        finish_handed_off(handoff, cancellation).await
    }

    /// Run an interactive process on a real PTY.
    ///
    /// `request.pty` must carry the initial terminal size. Output bytes are
    /// forwarded exactly as the terminal produced them (they are terminal
    /// control data, not decoded text); input bytes are written to the PTY
    /// once and never retained. The returned [`ProcessOutput`] carries the
    /// exit status only — interactive terminal bytes are deliberately not
    /// part of the retained capture.
    #[cfg(unix)]
    pub async fn run_pty_streaming(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<Vec<u8>>,
        input: tokio::sync::mpsc::Receiver<PtyInput>,
    ) -> Result<ProcessOutput, ProcessError> {
        self.run_pty_streaming_guarded(request, cancellation, chunks, input, None)
            .await
    }

    /// [`Self::run_pty_streaming`] with the same post-spawn guard contract as
    /// [`Self::run_streaming_handoff_tee_guarded`]. The PTY's SIGHUP still
    /// handles the common crash; the guard is the backstop for a child that
    /// ignores it.
    #[cfg(unix)]
    pub async fn run_pty_streaming_guarded(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<Vec<u8>>,
        mut input: tokio::sync::mpsc::Receiver<PtyInput>,
        guard: Option<Box<dyn FnOnce(ProcessIdentity) -> Result<(), String> + Send>>,
    ) -> Result<ProcessOutput, ProcessError> {
        if request.pty.is_none() {
            return Err(ProcessError::SandboxPolicy(
                "interactive execution requires PTY dimensions".into(),
            ));
        }
        let started = std::time::Instant::now();
        let mut process = self.spawn(&request).await?;
        if let Some(guard) = guard
            && let Err(message) = guard(process.identity())
        {
            process.identity().kill_tree();
            return Err(ProcessError::SandboxPolicy(message));
        }
        let master = process.take_pty().ok_or_else(|| ProcessError::Io {
            program: request.program.clone(),
            source: std::io::Error::other("PTY master was not created"),
        })?;
        // The reader owns one handle for the life of the execution. A client
        // that stops observing does not stop the child: bytes are discarded
        // rather than closing the PTY, which would signal the foreground
        // process group.
        let mut reader = {
            let master = master.clone();
            tokio::spawn(async move {
                let mut forward = true;
                let mut bytes = [0u8; 8192];
                loop {
                    match master.read(&mut bytes).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if forward && chunks.send(bytes[..n].to_vec()).await.is_err() {
                                forward = false;
                            }
                        }
                        // A PTY master reports EIO after the final slave closes.
                        Err(error) if error.raw_os_error() == Some(nix::libc::EIO) => break,
                        Err(_) => break,
                    }
                }
            })
        };

        let deadline = tokio::time::Instant::from_std(started + request.timeout);
        let timeout = tokio::time::sleep_until(deadline);
        tokio::pin!(timeout);
        let mut input_open = true;
        let first = loop {
            tokio::select! {
                biased;
                status = process.wait() => break DrivePtyFirst::Exited(status),
                _ = cancellation.cancelled() => break DrivePtyFirst::Cancelled,
                _ = &mut timeout => break DrivePtyFirst::TimedOut,
                next = input.recv(), if input_open => match next {
                    Some(PtyInput::Write(bytes)) => {
                        // A failed write means the terminal is already gone;
                        // `wait` is the authority on how the child ended.
                        let _ = master.write(&bytes).await;
                    }
                    Some(PtyInput::Resize(size)) => {
                        let _ = master.resize(size);
                    }
                    None => input_open = false,
                },
            }
        };

        let mut timed_out = false;
        let status = match first {
            DrivePtyFirst::Exited(status) => status.map_err(|source| ProcessError::Io {
                program: request.program.clone(),
                source,
            })?,
            DrivePtyFirst::Cancelled => {
                process.terminate_tree().await;
                let reaped = process.wait_reaped().await;
                reader.abort();
                let confirmed = reaped && process.identity().group_gone().await;
                if confirmed {
                    process.disarm_orphan_guard();
                }
                return Err(if confirmed {
                    ProcessError::Cancelled
                } else {
                    ProcessError::CancelUnconfirmed
                });
            }
            DrivePtyFirst::TimedOut => {
                timed_out = true;
                process.terminate_tree().await;
                process
                    .wait_deadline()
                    .await
                    .map_err(|source| ProcessError::Io {
                        program: request.program.clone(),
                        source,
                    })?
            }
        };
        // The direct child has exited; drain output it wrote before exiting.
        // A detached grandchild holding the slave open is cut off after the
        // same bounded grace the pipe path uses.
        if tokio::time::timeout(PIPE_DRAIN_GRACE, &mut reader)
            .await
            .is_err()
        {
            reader.abort();
        }
        process.reap_group();
        process.reap_lifecycle_escapes();
        if !process.identity().group_gone().await {
            return Err(ProcessError::Io {
                program: request.program.clone(),
                source: std::io::Error::other(
                    "terminal session termination could not be confirmed",
                ),
            });
        }
        process.disarm_orphan_guard();

        Ok(ProcessOutput {
            exit_code: status.code(),
            stdout: String::new(),
            stderr: String::new(),
            timed_out,
            truncated: false,
            dropped_bytes: 0,
            live_dropped_bytes: 0,
        })
    }

    /// Run an interactive process on a real Windows pseudo-console (ConPTY).
    #[cfg(windows)]
    pub async fn run_pty_streaming(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<Vec<u8>>,
        input: tokio::sync::mpsc::Receiver<PtyInput>,
    ) -> Result<ProcessOutput, ProcessError> {
        self.run_pty_streaming_guarded(request, cancellation, chunks, input, None)
            .await
    }

    /// [`Self::run_pty_streaming`] with the post-spawn guard contract. On
    /// Windows the session's kill-on-close Job Object makes the guard a
    /// notification hook; the job itself is the crash backstop.
    #[cfg(windows)]
    pub async fn run_pty_streaming_guarded(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: tokio::sync::mpsc::Sender<Vec<u8>>,
        mut input: tokio::sync::mpsc::Receiver<PtyInput>,
        guard: Option<Box<dyn FnOnce(ProcessIdentity) -> Result<(), String> + Send>>,
    ) -> Result<ProcessOutput, ProcessError> {
        use leveler_win_confine::conpty::{ConPtySession, ConPtySpawn};
        let Some(size) = request.pty else {
            return Err(ProcessError::SandboxPolicy(
                "interactive execution requires PTY dimensions".into(),
            ));
        };
        let normalized;
        let request = if request.unrestricted_execution {
            normalized = {
                let mut request = request.clone();
                request.deny_network = false;
                request.network_scope = crate::NetworkScope::Internet;
                request.write_scope = WriteScope::Unrestricted;
                request
            };
            &normalized
        } else {
            &request
        };
        // The ConPTY path has no confinement seat: it is the person's own
        // terminal. Refuse anything that would need an OS boundary instead of
        // running it without one.
        if request.write_scope.confines()
            || request.read_scope.is_confined()
            || request.agent_execution
        {
            return Err(ProcessError::SandboxPolicy(
                "Unsupported: confined interactive PTY execution on Windows".into(),
            ));
        }
        let network_scope = request.effective_network_scope();
        if request.deny_network
            || !matches!(
                network_scope,
                crate::NetworkScope::Internet | crate::NetworkScope::Any
            )
        {
            return Err(ProcessError::SandboxPolicy(
                "UnsupportedNetworkScope: interactive PTY execution on Windows cannot enforce \
                 a network restriction"
                    .into(),
            ));
        }
        let started = std::time::Instant::now();
        let spec = ConPtySpawn {
            program: request.program.clone(),
            args: request.args.clone(),
            cwd: child_working_directory(&request.cwd),
            env: child_environment(request, &self.environment),
            cols: size.cols,
            rows: size.rows,
        };
        let session = tokio::task::spawn_blocking(move || ConPtySession::spawn(&spec))
            .await
            .map_err(|error| ProcessError::Io {
                program: request.program.clone(),
                source: std::io::Error::other(format!("PTY spawn task failed: {error}")),
            })?
            .map_err(|source| ProcessError::Spawn {
                program: request.program.clone(),
                source,
            })?;
        let mut cleanup = ConPtyCleanup(Some(session.clone()));
        if let Some(guard) = guard
            && let Err(message) = guard(ProcessIdentity { pid: session.pid() })
        {
            session.terminate_tree();
            return Err(ProcessError::SandboxPolicy(message));
        }

        // The reader owns a session reference; terminal bytes are forwarded
        // exactly as the console produced them. A client that stops observing
        // does not stop the child.
        let mut reader = {
            let session = session.clone();
            tokio::task::spawn_blocking(move || {
                let mut forward = true;
                let mut bytes = [0u8; 8192];
                loop {
                    match session.read(&mut bytes) {
                        Ok(0) => break,
                        Ok(n) => {
                            if forward && chunks.blocking_send(bytes[..n].to_vec()).is_err() {
                                forward = false;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        let (pty_tx, pty_rx) = std::sync::mpsc::channel::<PtyInput>();
        let mut writer = {
            let session = session.clone();
            tokio::task::spawn_blocking(move || {
                while let Ok(command) = pty_rx.recv() {
                    match command {
                        PtyInput::Write(bytes) => {
                            if session.write_input(&bytes).is_err() {
                                break;
                            }
                        }
                        PtyInput::Resize(size) => {
                            let _ = session.resize(size.cols, size.rows);
                        }
                    }
                }
            })
        };
        let (wait_tx, mut wait_rx) = tokio::sync::oneshot::channel();
        let wait_task = {
            let session = session.clone();
            tokio::task::spawn_blocking(move || {
                let result = session.wait();
                let _ = wait_tx.send(result);
            })
        };

        let deadline = tokio::time::Instant::from_std(started + request.timeout);
        let timeout = tokio::time::sleep_until(deadline);
        tokio::pin!(timeout);
        let mut input_open = true;
        let first = loop {
            tokio::select! {
                biased;
                status = &mut wait_rx => break WindowsPtyFirst::Exited(status.unwrap_or_else(|_| {
                    Err(std::io::Error::other("PTY waiter ended without an exit status"))
                })),
                _ = cancellation.cancelled() => break WindowsPtyFirst::Cancelled,
                _ = &mut timeout => break WindowsPtyFirst::TimedOut,
                next = input.recv(), if input_open => match next {
                    Some(PtyInput::Write(bytes)) => {
                        let _ = pty_tx.send(PtyInput::Write(bytes));
                    }
                    Some(PtyInput::Resize(size)) => {
                        let _ = pty_tx.send(PtyInput::Resize(size));
                    }
                    None => input_open = false,
                },
            }
        };
        drop(pty_tx);
        drop(input);

        let mut timed_out = false;
        let exit_code: Option<i32> = match first {
            WindowsPtyFirst::Exited(Ok(code)) => Some(code as i32),
            WindowsPtyFirst::Exited(Err(source)) => {
                session.terminate_tree();
                close_conpty(&session).await;
                let _ = tokio::time::timeout(PIPE_DRAIN_GRACE, &mut reader).await;
                let _ = tokio::time::timeout(Duration::from_secs(1), wait_task).await;
                return Err(ProcessError::Io {
                    program: request.program.clone(),
                    source,
                });
            }
            WindowsPtyFirst::Cancelled => {
                session.terminate_tree();
                let exited = tokio::time::timeout(POST_KILL_WAIT, &mut wait_rx).await;
                let direct_gone = matches!(exited, Ok(Ok(Ok(_))));
                close_conpty(&session).await;
                let _ = tokio::time::timeout(PIPE_DRAIN_GRACE, &mut reader).await;
                let tree_gone = wait_tree_gone(&session, POST_KILL_WAIT).await;
                return Err(if direct_gone && tree_gone {
                    ProcessError::Cancelled
                } else {
                    ProcessError::CancelUnconfirmed
                });
            }
            WindowsPtyFirst::TimedOut => {
                timed_out = true;
                session.terminate_tree();
                let exited = tokio::time::timeout(POST_KILL_WAIT, &mut wait_rx).await;
                match exited {
                    Ok(Ok(Ok(code))) => Some(code as i32),
                    _ => {
                        close_conpty(&session).await;
                        return Err(ProcessError::Io {
                            program: request.program.clone(),
                            source: std::io::Error::other("process did not exit after termination"),
                        });
                    }
                }
            }
        };
        // Flush the console's buffered output, let the reader drain it, then
        // terminate anything still attached to the job (detached descendants).
        close_conpty(&session).await;
        if tokio::time::timeout(PIPE_DRAIN_GRACE, &mut reader)
            .await
            .is_err()
        {
            reader.abort();
        }
        session.terminate_tree();
        if !wait_tree_gone(&session, POST_KILL_WAIT).await {
            return Err(ProcessError::Io {
                program: request.program.clone(),
                source: std::io::Error::other(
                    "terminal session termination could not be confirmed",
                ),
            });
        }
        if tokio::time::timeout(Duration::from_secs(1), &mut writer)
            .await
            .is_err()
        {
            writer.abort();
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), wait_task).await;
        cleanup.0 = None;
        Ok(ProcessOutput {
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            timed_out,
            truncated: false,
            dropped_bytes: 0,
            live_dropped_bytes: 0,
        })
    }

    /// Non-Unix, non-Windows hosts have no PTY substrate; interactive
    /// execution is refused instead of silently running without a terminal.
    #[cfg(all(not(unix), not(windows)))]
    pub async fn run_pty_streaming(
        &self,
        _request: ProcessRequest,
        _cancellation: CancellationToken,
        _chunks: tokio::sync::mpsc::Sender<Vec<u8>>,
        _input: tokio::sync::mpsc::Receiver<PtyInput>,
    ) -> Result<ProcessOutput, ProcessError> {
        Err(ProcessError::SandboxPolicy(
            "Unsupported: interactive PTY execution on this platform".into(),
        ))
    }

    #[cfg(all(not(unix), not(windows)))]
    pub async fn run_pty_streaming_guarded(
        &self,
        _request: ProcessRequest,
        _cancellation: CancellationToken,
        _chunks: tokio::sync::mpsc::Sender<Vec<u8>>,
        _input: tokio::sync::mpsc::Receiver<PtyInput>,
        _guard: Option<Box<dyn FnOnce(ProcessIdentity) -> Result<(), String> + Send>>,
    ) -> Result<ProcessOutput, ProcessError> {
        Err(ProcessError::SandboxPolicy(
            "Unsupported: interactive PTY execution on this platform".into(),
        ))
    }

    async fn run_observed(
        &self,
        request: ProcessRequest,
        cancellation: CancellationToken,
        chunks: Option<tokio::sync::mpsc::Sender<OutputChunk>>,
    ) -> Result<ProcessOutput, ProcessError> {
        // `spawn` is where a request that cannot be confined fails closed —
        // one gate, whichever read mode the caller wanted.
        let process = self.spawn(&request).await?;
        drive_to_completion(process, &request, cancellation, chunks).await
    }

    /// The one spawn path (PR 4). Every command — foreground, background,
    /// verification — is confined, environment-scrubbed and process-grouped
    /// here, and comes back as a [`ManagedProcess`] the caller waits on or
    /// terminates as a tree. All three hosts confine the same way: an argv
    /// wrapper (`sandbox-exec`, `bwrap`, `leveler-confine.exe`) over one
    /// ordinary spawn, so a background command is no less confined than a
    /// foreground one.
    pub async fn spawn(&self, request: &ProcessRequest) -> Result<ManagedProcess, ProcessError> {
        let normalized;
        let request = if request.unrestricted_execution {
            normalized = {
                let mut request = request.clone();
                request.deny_network = false;
                request.network_scope = crate::NetworkScope::Internet;
                request.write_scope = WriteScope::Unrestricted;
                request
            };
            &normalized
        } else {
            request
        };
        let network_scope = request.effective_network_scope();
        match &network_scope {
            crate::NetworkScope::None
            | crate::NetworkScope::Internet
            | crate::NetworkScope::Any => {}
            crate::NetworkScope::Loopback if cfg!(target_os = "macos") => {}
            unsupported => {
                let name = match unsupported {
                    crate::NetworkScope::Loopback => "loopback",
                    crate::NetworkScope::LocalLan => "local_lan",
                    crate::NetworkScope::ConfiguredRemote(_) => "configured_remote",
                    _ => unreachable!(),
                };
                return Err(ProcessError::SandboxPolicy(format!(
                    "UnsupportedNetworkScope: {name}; this process backend cannot enforce destinations"
                )));
            }
        }
        let deny_network = !matches!(
            network_scope,
            crate::NetworkScope::Internet | crate::NetworkScope::Any
        );
        if matches!(request.write_scope, WriteScope::ScopedWorkspace { .. }) {
            let scope = request.write_scope.clone();
            tokio::task::spawn_blocking(move || validate_scoped_write_boundary(&scope))
                .await
                .map_err(|error| {
                    ProcessError::SandboxPolicy(format!(
                        "write boundary validation failed: {error}"
                    ))
                })??;
        }
        let intent = request.filesystem_intent();
        if let Err(err) = crate::windows_sandbox::assert_intent_spawn_allowed(
            &intent,
            deny_network,
            request.read_scope.is_confined(),
        ) {
            return Err(ProcessError::SandboxPolicy(err.to_string()));
        }
        if let Err(err) = crate::windows_sandbox::assert_read_scope_spawn_allowed(
            request.read_scope.is_confined(),
        ) {
            return Err(ProcessError::SandboxPolicy(err.to_string()));
        }
        // No read-confinement backend exists for other targets. The generic
        // wrapper would run the command unsandboxed; fail closed instead.
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        if request.read_scope.is_confined() {
            return Err(ProcessError::SandboxPolicy(
                "read confinement is unsupported on this platform; refusing to run without \
                 an OS read boundary"
                    .to_string(),
            ));
        }
        // A task root that IS the user's home (or an ancestor of it) contains
        // the credential stores a read-only seat must not read. The role's
        // object is the workspace the host named; if that object is the whole
        // home, the OS allowlist cannot exclude credentials on every backend,
        // so refuse instead of running with a known leak.
        if request.read_scope.is_confined() {
            let home = read_allowlist::resolved_home(&self.environment);
            if let Some(home) = home {
                for root in request.read_scope.roots() {
                    let canonical = root.canonicalize().unwrap_or_else(|_| root.clone());
                    if home.starts_with(&canonical) {
                        return Err(ProcessError::SandboxPolicy(format!(
                            "read confinement cannot isolate `{}`: it is the user's home or an \
                             ancestor of it, and that tree contains credential stores; point the \
                             read-only role at a narrower workspace",
                            root.display()
                        )));
                    }
                }
            } else {
                return Err(ProcessError::SandboxPolicy(
                    "read confinement needs a usable HOME or USERPROFILE (absolute and \
                     resolvable) to identify the credential stores; refusing to run with an \
                     unknown home boundary"
                        .to_string(),
                ));
            }
        }

        // Linux non-Full Agent work and confined scopes require bwrap. The
        // EffectAuto path otherwise has no remaining sandbox commitment when
        // bwrap is absent and would silently exec the command directly. Refuse
        // before allocating scratch or spawning: missing isolation is a
        // policy failure, never an unconfined downgrade.
        #[cfg(target_os = "linux")]
        if !request.unrestricted_execution
            && (request.agent_execution
                || request.write_scope.confines()
                || request.read_scope.is_confined())
            && !runtime_control_read_fence_available_in(&self.environment)
        {
            return Err(ProcessError::SandboxPolicy(format!(
                "the Linux sandbox launcher `bwrap` is unavailable; refusing to run `{}` without its required sandbox",
                request.program
            )));
        }

        let sandbox_paths = request
            .write_scope
            .confines()
            .then(|| {
                prepare_sandbox_paths(
                    &self.environment,
                    sandbox_anchor(request),
                    should_read_host_caches(request),
                    request.verify_check,
                )
            })
            .transpose()
            .map_err(|source| {
                ProcessError::SandboxPolicy(format!(
                    "create private sandbox scratch directory: {source}"
                ))
            })?;
        let sandbox_scratch_root = sandbox_paths.as_ref().map(SandboxPaths::scratch_path);
        // The host may authorize one extra writable root for this command (a
        // frozen Git execution target); it is exactly as trusted as the
        // host-built cache roots and never comes from tool input.
        let mut sandbox_write_roots: Vec<PathBuf> = sandbox_paths
            .as_ref()
            .map(|paths| paths.cache_write_roots().to_vec())
            .unwrap_or_default();
        sandbox_write_roots.extend(request.sandbox_write_roots.iter().cloned());

        // Windows has no per-process filesystem view to confine writes with, so
        // the authorized write roots carry a Low integrity label for exactly as
        // long as this command runs. The lease rides the `ManagedProcess`.
        #[cfg(windows)]
        let write_roots = request
            .write_scope
            .confines()
            .then(|| {
                let roots = writable_roots_for_scope(
                    &request.write_scope,
                    sandbox_scratch_root,
                    &sandbox_write_roots,
                );
                let protected = protected_write_paths(&request.write_scope);
                crate::windows_confine::lease_write_roots(&self.environment, &roots, &protected)
            })
            .transpose()
            .map_err(|source| {
                ProcessError::SandboxPolicy(format!(
                    "label the authorized Windows write roots and protected paths: {source}"
                ))
            })?;
        // The trusted-local credential and socket are hidden from Agent work
        // even when the write scope is Unrestricted. EffectAuto's whole point is
        // "no write fence", but the access token is authority over the control
        // plane, not workspace data: a command that can read it can connect to
        // the runtime and submit direct execution, bypassing its own admission.
        // Full (`unrestricted_execution`) never reaches this wrapper at all and
        // keeps its documented authority.
        let mut runtime_control_roots: Vec<PathBuf> = if request.write_scope.confines()
            || (request.agent_execution
                && runtime_control_read_fence_available_in(&self.environment))
        {
            let home = leveler_core::LevelerHome::resolve(&self.environment);
            // Seatbelt matches the resolved vnode path (`/var` is
            // `/private/var` on macOS); bwrap mounts the spelling it is given.
            // Resolve once so both backends name the real directory.
            //
            // Two roots: the runtime control plane (socket, lock, access token)
            // and the host-generated credential store (`secrets/`). Neither is
            // workspace data; an Agent command that can read either can turn a
            // file read into privilege or a credential leak.
            [
                home.sockets_dir(),
                home.secrets_dir(),
                // Host-authored authority. Hooks run unconfined on the next
                // tool call; permission files add standing Allow rules that
                // short-circuit admission. An Agent command must not be able
                // to author either, even under EffectAuto's "no write fence".
                home.root().join("hooks.yaml"),
                home.root().join("permissions.yaml"),
                // The runtime state root: per-project rule files, the
                // session database and the schedule definitions/grants. The
                // runtime writes these itself; Agent work never needs them,
                // and an Agent shell that could write the schedule database
                // could mint its own unattended authority through a script.
                home.state_dir(),
            ]
            .into_iter()
            .map(|path| canonicalize_control_path(&path))
            .collect()
        } else {
            Vec::new()
        };
        for path in &request.sandbox_protected_roots {
            if !path.is_absolute() || !request.read_scope.is_confined() {
                return Err(ProcessError::SandboxPolicy(
                    "protected command paths require absolute roots and read confinement".into(),
                ));
            }
            runtime_control_roots.push(canonicalize_control_path(path));
        }
        // A read-only role's command runs with an allowlist: the task root(s)
        // it was given, the task's own Git metadata (when it lives outside the
        // worktree), the sandbox scratch/cache it may write, the host caches
        // its toolchain overlays read, and the platform/toolchain roots the
        // host supplies. A malformed/empty list would confine the command to
        // nothing, which fails closed.
        let read_allow_roots: Vec<PathBuf> = if request.read_scope.is_confined() {
            let task_roots = request.read_scope.roots().to_vec();
            let mut git_roots = Vec::new();
            for root in request.read_scope.roots() {
                git_roots.extend(read_allowlist::git_metadata_roots(root));
            }
            let mut extra: Vec<PathBuf> = sandbox_paths
                .as_ref()
                .map(|paths| {
                    let mut roots = vec![paths.scratch_path().to_path_buf()];
                    roots.extend(paths.cache_write_roots().iter().cloned());
                    roots.extend(paths.host_read_roots().iter().cloned());
                    roots
                })
                .unwrap_or_default();
            extra.extend(request.sandbox_write_roots.iter().cloned());
            #[cfg(windows)]
            {
                // The Windows AppContainer grants the reviewed object and the
                // scratch/cache roots (as --write-root), not host toolchains.
                let _ = &extra;
                read_allowlist::confined_object_read_roots(
                    &task_roots,
                    &git_roots,
                    &self.environment,
                )
            }
            #[cfg(not(windows))]
            {
                confined_read_roots_for(&task_roots, &git_roots, &extra, &self.environment)
            }
        } else {
            Vec::new()
        };
        // AppContainer can grant a directory but cannot subtract a nested
        // managed root from it. Never grant an overlapping directory.
        #[cfg(windows)]
        if !request.sandbox_protected_roots.is_empty() {
            let writes = writable_roots_for_scope(
                &request.write_scope,
                sandbox_scratch_root,
                &sandbox_write_roots,
            );
            let reads = read_allow_roots
                .iter()
                .map(|r| canonicalize_control_path(r))
                .collect::<Vec<_>>();
            let writes = writes
                .iter()
                .map(|r| canonicalize_control_path(r))
                .collect::<Vec<_>>();
            let protected = request
                .sandbox_protected_roots
                .iter()
                .map(|r| canonicalize_control_path(r))
                .collect::<Vec<_>>();
            if protected_grant_overlap(&protected, &reads, &writes) {
                return Err(ProcessError::SandboxPolicy(
                    "protected command paths overlap a Windows filesystem grant".into(),
                ));
            }
        }
        let (program, mut args) =
            if request.unrestricted_execution && !request.read_scope.is_confined() {
                (request.program.clone(), request.args.clone())
            } else {
                sandbox_command_scoped(
                    &request.program,
                    &request.args,
                    deny_network,
                    &request.write_scope,
                    sandbox_scratch_root,
                    &sandbox_write_roots,
                    &runtime_control_roots,
                    &request.read_scope,
                    &read_allow_roots,
                )
            };

        // Seatbelt's localhost inbound predicate ALSO admits wildcard listeners
        // reachable through LAN interfaces. Never emit it. This backend supports
        // canonical loopback outbound only; every listener remains denied.
        #[cfg(target_os = "macos")]
        if matches!(network_scope, crate::NetworkScope::Loopback) {
            args[1].push_str("\n(allow network-outbound (remote ip \"localhost:*\"))\n");
        }
        #[cfg(target_os = "linux")]
        let (mut background_write, mut background_read) = (None, None);
        #[cfg(target_os = "linux")]
        if !self.parent_death_signal && request.pty.is_none() && program == "bwrap" {
            if let Some(wrapped) =
                wrap_background_bwrap_args(args.clone(), &request.program, &request.args)
            {
                let (read, write) =
                    std::os::unix::net::UnixStream::pair().map_err(|source| ProcessError::Io {
                        program: request.program.clone(),
                        source,
                    })?;
                args = wrapped;
                background_read = Some(read);
                background_write = Some(write);
            } else {
                tracing::warn!(
                    program = %request.program,
                    "bubblewrap argv did not end with the requested command; background launcher wrapper was not installed"
                );
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = &mut args;

        let mut cmd = Command::new(&program);
        apply_common_command_env(&mut cmd, request, &program, &args, &self.environment);
        // A read-only role's command gets a lifecycle identity its descendants
        // inherit. The process group covers ordinary children; this token is
        // the second handle for a descendant that calls `setsid` or
        // double-forks out of the group. See `lifecycle`.
        let lifecycle_token = request
            .read_scope
            .is_confined()
            .then(crate::lifecycle::new_token);
        if let Some(token) = lifecycle_token.as_deref() {
            cmd.env(crate::lifecycle::LIFECYCLE_TOKEN_ENV, token);
        }
        if let Some(paths) = sandbox_paths.as_ref() {
            apply_sandbox_environment(&mut cmd, paths);
            if request.verify_check {
                // A verification verdict may only describe the source it was
                // asked about: see `verify_source`.
                let workspace = sandbox_anchor(request).to_path_buf();
                let inherited = verification_target_override(&self.environment, request);
                let (target, overrides_inherited) = verify_source::build_state_dir(
                    inherited.as_deref(),
                    &workspace,
                    paths.tool_cache_path().join(verify_source::VERIFY_TARGET),
                );
                if overrides_inherited {
                    verify_source::apply_build_state(&mut cmd, &target);
                }
                let state_dir = paths.tool_cache_path().join(verify_source::VERIFY_STATE);
                let bound = tokio::task::spawn_blocking(move || {
                    verify_source::bind_to_current_source(&workspace, &state_dir)
                })
                .await
                .map_err(|error| {
                    ProcessError::SandboxPolicy(format!(
                        "verification source binding was interrupted: {error}"
                    ))
                })?;
                match bound {
                    Ok(moved) => tracing::debug!(
                        target_dir = %target.display(),
                        inputs_marked_changed = moved,
                        "verification check bound to the current source"
                    ),
                    Err(error) => {
                        return Err(ProcessError::SandboxPolicy(format!(
                            "verification cannot be bound to the current source: {error}"
                        )));
                    }
                }
            }
        }

        #[cfg(not(unix))]
        if request.pty.is_some() {
            return Err(ProcessError::SandboxPolicy(
                "Unsupported: PTY terminals on this platform".into(),
            ));
        }
        #[cfg(unix)]
        {
            let pty = if let Some(size) = request.pty {
                if size.cols == 0 || size.rows == 0 || size.cols > 1000 || size.rows > 1000 {
                    return Err(ProcessError::SandboxPolicy("invalid PTY size".into()));
                }
                let winsize = nix::pty::Winsize {
                    ws_row: size.rows,
                    ws_col: size.cols,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                };
                let descriptors =
                    nix::pty::openpty(Some(&winsize), None).map_err(|e| ProcessError::Io {
                        program: request.program.clone(),
                        source: e.into(),
                    })?;
                // openpty has no CLOEXEC flag; seal both descriptors immediately,
                // before constructing stdio or touching the child environment.
                for fd in [&descriptors.master, &descriptors.slave] {
                    use std::os::fd::AsRawFd;
                    nix::fcntl::fcntl(
                        fd.as_raw_fd(),
                        nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
                    )
                    .map_err(|error| ProcessError::Io {
                        program: request.program.clone(),
                        source: error.into(),
                    })?;
                }
                crate::pty::attach(&mut cmd, descriptors.slave).map_err(|source| {
                    ProcessError::Io {
                        program: request.program.clone(),
                        source,
                    }
                })?;
                cmd.env("TERM", "xterm-256color")
                    .env_remove("NO_COLOR")
                    .env_remove("FORCE_COLOR")
                    .env_remove("CLICOLOR")
                    .env_remove("CLICOLOR_FORCE");
                Some(
                    crate::pty::PtyMaster::new(descriptors.master).map_err(|source| {
                        ProcessError::Io {
                            program: request.program.clone(),
                            source,
                        }
                    })?,
                )
            } else {
                None
            };
            // Own process group so the whole subtree (child and grandchildren)
            // can be terminated on timeout, cancel, or registry drop.
            if pty.is_none() {
                cmd.process_group(0);
            }
            #[cfg(target_os = "linux")]
            if let Some(write) = background_write.as_ref() {
                use std::os::fd::AsRawFd;
                let source = write.as_raw_fd();
                // SAFETY: the closure runs in the forked child before exec and
                // only dup2s an already-inherited descriptor to a fixed slot.
                // The source descriptor is CLOEXEC, so after exec only the
                // wrapper's status slot remains; the requested command closes
                // it explicitly before running.
                #[allow(unsafe_code)]
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::dup2(source, BACKGROUND_LAUNCHER_FD) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
            }
            if self.parent_death_signal {
                set_parent_death_signal(&mut cmd);
            }
            // A protected path that does not exist yet cannot be bound by
            // bwrap. Fence its creation in the kernel instead; if that fence
            // cannot be established, refuse the command rather than run it
            // unfenced (see `linux_fence`).
            #[cfg(target_os = "linux")]
            let fence_launcher = if !request.unrestricted_execution
                && request.write_scope.confines()
            {
                let roots = writable_roots_for_scope(
                    &request.write_scope,
                    sandbox_scratch_root,
                    &sandbox_write_roots,
                );
                match crate::linux_fence::prepare(
                    &request.write_scope,
                    &roots,
                    &runtime_control_roots,
                    self.environment.var_os("PATH"),
                ) {
                    Ok(Some(spec)) => Some(
                        crate::linux_fence::install(cmd.as_std_mut(), spec).map_err(|error| {
                            ProcessError::SandboxPolicy(format!(
                                "the protected-path fence could not be installed: {error}"
                            ))
                        })?,
                    ),
                    Ok(None) => None,
                    Err(reason) => {
                        return Err(ProcessError::SandboxPolicy(format!(
                            "the protected-path fence is unavailable: {reason}"
                        )));
                    }
                }
            } else {
                None
            };
            let mut child = cmd.spawn().map_err(|source| ProcessError::Spawn {
                program: request.program.clone(),
                source,
            })?;
            #[cfg(target_os = "linux")]
            drop(background_write.take());
            #[cfg(target_os = "linux")]
            let fence = match fence_launcher {
                Some(launcher) => match launcher.activate() {
                    Ok(fence) => Some(fence),
                    Err(error) => {
                        let _ = child.start_kill();
                        return Err(ProcessError::SandboxPolicy(format!(
                            "the protected-path fence could not be established: {error}"
                        )));
                    }
                },
                None => None,
            };
            let pid = child.id().ok_or_else(|| ProcessError::Io {
                program: request.program.clone(),
                source: std::io::Error::other("child has no pid"),
            })?;
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let lifecycle_guard = lifecycle_token
                .map(|token| crate::lifecycle::LifecycleGuard::start(token, pid as i32));
            let orphan_guard = if self.orphan_guard {
                match crate::orphan_guard::spawn_orphan_guard(pid as i32) {
                    Ok(guard) => Some(guard),
                    Err(message) => {
                        // Fail closed: a foreground execution without its
                        // cleanup boundary is never started.
                        ProcessIdentity {
                            pgid: pid as i32,
                            terminal: request.pty.is_some(),
                        }
                        .kill_tree();
                        let _ = child.wait().await;
                        return Err(ProcessError::SandboxPolicy(message));
                    }
                }
            } else {
                None
            };
            #[cfg(target_os = "linux")]
            let background_exit = background_read.take().map(spawn_background_exit_reader);
            Ok(ManagedProcess {
                pty,
                child,
                identity: ProcessIdentity {
                    pgid: pid as i32,
                    terminal: request.pty.is_some(),
                },
                stdout,
                stderr,
                sandbox_paths,
                lifecycle_guard,
                orphan_guard,
                #[cfg(target_os = "linux")]
                fence,
                #[cfg(target_os = "linux")]
                background_exit,
            })
        }
        #[cfg(windows)]
        {
            // Job Object via process-wrap (WS1): start_kill terminates the whole
            // job. Job setup failure is typed — never a plain spawn without one.
            use process_wrap::tokio::*;
            let mut wrap = TokioCommandWrap::from(cmd);
            wrap.wrap(JobObject);
            wrap.wrap(KillOnDrop);
            let mut child = wrap
                .spawn()
                .map_err(|source| map_windows_job_spawn_error(&request.program, source))?;
            let pid = child.id().ok_or_else(|| ProcessError::Io {
                program: request.program.clone(),
                source: std::io::Error::other("child has no pid"),
            })?;
            let stdout = child.stdout().take();
            let stderr = child.stderr().take();
            let lifecycle_guard = lifecycle_token
                .map(|token| crate::lifecycle::LifecycleGuard::start(token, pid as i32));
            Ok(ManagedProcess {
                child,
                identity: ProcessIdentity { pid },
                stdout,
                stderr,
                sandbox_paths,
                write_roots,
                lifecycle_guard,
            })
        }
    }
}

/// A path grant must retain its lexical identity: a symlink cannot turn an
/// owned name into authority over a different owner's file. Linux bind mounts
/// require existing roots; unsupported boundaries fail before process spawn.
fn validate_scoped_write_boundary(scope: &WriteScope) -> Result<(), ProcessError> {
    let WriteScope::ScopedWorkspace {
        root,
        allowed,
        excluded,
    } = scope
    else {
        return Ok(());
    };
    // Windows enforces the same scope with Low-integrity labels on `allowed`
    // (see `writable_roots_for_scope` + `windows_confine::lease_write_roots`),
    // so the lexical/traversal/symlink checks below are the shared gate on
    // every enforcing host; only the two `cfg`-gated extras differ.
    for path in allowed.iter().chain(excluded) {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| ProcessError::SandboxPolicy("write scope escapes workspace".into()))?;
        let mut ancestor = root.clone();
        for component in relative.components() {
            if !matches!(
                component,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            ) {
                return Err(ProcessError::SandboxPolicy(
                    "write scope contains a parent traversal".into(),
                ));
            }
            ancestor.push(component);
            if std::fs::symlink_metadata(&ancestor).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(ProcessError::SandboxPolicy(format!(
                    "write scope contains a symlink: {}",
                    ancestor.display()
                )));
            }
        }
        #[cfg(target_os = "linux")]
        if !path.exists() {
            return Err(ProcessError::SandboxPolicy(format!(
                "scoped Linux write root does not exist: {}",
                path.display()
            )));
        }
    }
    #[cfg(unix)]
    validate_scoped_hardlinks(root, allowed, excluded)?;
    Ok(())
}

/// Path policies cannot separate inode aliases. Count every writable name and
/// reject an inode when even one of its links lies outside the granted namespace.
/// Owned-only links (e.g. Cargo's target binaries) remain usable.
#[cfg(unix)]
pub(crate) fn validate_scoped_hardlinks(
    root: &Path,
    allowed: &[PathBuf],
    excluded: &[PathBuf],
) -> Result<(), ProcessError> {
    use std::collections::{HashMap, HashSet};
    use std::os::unix::fs::MetadataExt;
    let mut pending = allowed.to_vec();
    let mut visited = HashSet::new();
    let mut links: HashMap<(u64, u64), (u64, u64, PathBuf)> = HashMap::new();
    let git = root.join(".git");
    while let Some(path) = pending.pop() {
        if path.starts_with(&git) || excluded.iter().any(|excluded| path.starts_with(excluded)) {
            continue;
        }
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(ProcessError::SandboxPolicy(format!(
                    "cannot inspect scoped path {}: {error}",
                    path.display()
                )));
            }
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let real = path.canonicalize().map_err(|error| {
            ProcessError::SandboxPolicy(format!(
                "cannot resolve scoped path {}: {error}",
                path.display()
            ))
        })?;
        if !visited.insert(real.clone()) {
            continue;
        }
        if metadata.is_file() && metadata.nlink() > 1 {
            let entry = links.entry((metadata.dev(), metadata.ino())).or_insert((
                0,
                metadata.nlink(),
                real,
            ));
            entry.0 += 1;
            entry.1 = entry.1.max(metadata.nlink());
        }
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path).map_err(|error| {
                ProcessError::SandboxPolicy(format!(
                    "cannot inspect scoped directory {}: {error}",
                    path.display()
                ))
            })? {
                pending.push(
                    entry
                        .map_err(|error| {
                            ProcessError::SandboxPolicy(format!(
                                "cannot inspect scoped directory: {error}"
                            ))
                        })?
                        .path(),
                );
            }
        }
    }
    for (_, (owned, total, path)) in links {
        if owned != total {
            return Err(ProcessError::SandboxPolicy(format!(
                "scoped write inode has aliases outside its granted namespace: {} ({owned} of {total} links owned)",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Identity needed to signal a process tree after the handle is gone (the
/// background registry's reaper takes the [`ManagedProcess`]).
#[derive(Debug, Clone, Copy)]
pub struct ProcessIdentity {
    /// Unix process group id (every spawn uses `process_group(0)`).
    #[cfg(unix)]
    pgid: i32,
    #[cfg(unix)]
    terminal: bool,
    /// Windows process id for `taskkill /T` tree kill.
    #[cfg(not(unix))]
    pid: u32,
}

impl ProcessIdentity {
    #[cfg(unix)]
    pub fn pgid(&self) -> i32 {
        self.pgid
    }

    #[cfg(not(unix))]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Identity of a process whose handle is owned elsewhere (a ConPTY
    /// session's kill-on-close job). Only the pid is needed for tree kill.
    #[cfg(windows)]
    pub(crate) fn for_pid(pid: u32) -> Self {
        Self { pid }
    }

    /// Immediate tree kill (drop path / hard kill).
    ///
    /// Unix: `killpg(SIGKILL)` on the group. Windows: `taskkill /T /F` by pid
    /// — best-effort; the Job Object on the handle is the stronger kill.
    pub fn kill_tree(self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, killpg};
            use nix::unistd::Pid;
            if self.terminal {
                self.signal_terminal_session(Signal::SIGKILL);
            }
            let _ = killpg(Pid::from_raw(self.pgid), Signal::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &self.pid.to_string(), "/T", "/F"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }

    /// Graceful then hard: SIGTERM the group, then SIGKILL as a backstop.
    pub async fn terminate_tree(self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, killpg};
            use nix::unistd::Pid;
            let group = Pid::from_raw(self.pgid);
            if self.terminal {
                self.signal_terminal_session(Signal::SIGTERM);
            }
            let _ = killpg(group, Signal::SIGTERM);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if self.terminal {
                self.signal_terminal_session(Signal::SIGKILL);
            }
            let _ = killpg(group, Signal::SIGKILL);
        }
        #[cfg(windows)]
        {
            self.kill_tree();
        }
    }

    #[cfg(unix)]
    fn signal_terminal_session(self, signal: nix::sys::signal::Signal) {
        match crate::pty::session_members(self.pgid) {
            Ok(members) => {
                for pid in members {
                    // Revalidate after enumeration; a recycled PID is not our authority.
                    if nix::unistd::getsid(Some(pid)).is_ok_and(|sid| sid.as_raw() == self.pgid) {
                        let _ = nix::sys::signal::kill(pid, signal);
                    }
                }
            }
            Err(error) => {
                tracing::error!(session = self.pgid, %error, "cannot inspect terminal process session")
            }
        }
    }

    /// Whether the owned process group is gone, as a single non-blocking probe.
    ///
    /// Unix: a signal-0 probe answers `ESRCH` only when the group has no
    /// members left. Windows: the Job Object owns the tree, so once the direct
    /// child is reaped and its handle dropped nothing in the job survives.
    ///
    /// Used by the background reaper after the direct child exits: the task
    /// owns its group until this is true, and releases the identity at the
    /// terminal so a recycled group id is never signalled later.
    pub async fn group_gone(self) -> bool {
        #[cfg(unix)]
        {
            if self.terminal {
                return crate::pty::session_members(self.pgid)
                    .is_ok_and(|members| members.is_empty());
            }
            process_group_gone(self.pgid, std::time::Duration::ZERO).await
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

/// One spawned, policy-confined process from [`CommandRunner::spawn`].
///
/// Owns the handle, the output pipes (until taken), and — on macOS/Linux —
/// the private scratch/cache lease the confined command runs against, so the
/// lease lives exactly as long as the process unless the caller takes it.
pub struct ManagedProcess {
    #[cfg(unix)]
    pty: Option<std::sync::Arc<crate::pty::PtyMaster>>,
    #[cfg(unix)]
    child: tokio::process::Child,
    #[cfg(windows)]
    child: Box<dyn process_wrap::tokio::TokioChildWrapper>,
    identity: ProcessIdentity,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    sandbox_paths: Option<SandboxPaths>,
    /// Linux only: the syscall supervisor fencing protected paths that did not
    /// exist when the sandbox was built.
    #[cfg(target_os = "linux")]
    fence: Option<crate::linux_fence::LinuxFence>,
    /// Windows only: the Low integrity labels on this command's write roots,
    /// released when the process is dropped.
    #[cfg(windows)]
    write_roots: Option<crate::windows_confine::WriteRootLease>,
    /// Read-only role only: the token and descendant ledger used to kill a
    /// process that left the process group.
    lifecycle_guard: Option<crate::lifecycle::LifecycleGuard>,
    /// Unix: owner-death cleanup for this foreground process group. Present
    /// until the process reaches a confirmed terminal (or is handed to a
    /// background owner); dropping it without disarming kills the group.
    #[cfg(unix)]
    orphan_guard: Option<crate::orphan_guard::OrphanGuard>,
    /// Linux only: the background launcher wrapper's early report of the
    /// requested command's exit while the sandbox still hosts descendants.
    #[cfg(target_os = "linux")]
    background_exit: Option<tokio::sync::oneshot::Receiver<BackgroundLauncherExit>>,
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(fence) = self.fence.take() {
            fence.shutdown();
        }
        self.reap_lifecycle_escapes();
    }
}

impl ManagedProcess {
    #[cfg(unix)]
    pub(crate) fn take_pty(&mut self) -> Option<std::sync::Arc<crate::pty::PtyMaster>> {
        self.pty.take()
    }
    pub fn identity(&self) -> ProcessIdentity {
        self.identity
    }

    /// The foreground process reached a confirmed terminal (or was handed to
    /// a background owner): the owner-death guard must no longer signal it.
    pub(crate) fn disarm_orphan_guard(&mut self) {
        #[cfg(unix)]
        if let Some(guard) = self.orphan_guard.take() {
            guard.disarm();
        }
    }

    /// Linux background tasks: take the wrapper's early launcher-exit report,
    /// if this process was spawned under background supervision.
    pub(crate) fn take_background_exit(
        &mut self,
    ) -> Option<tokio::sync::oneshot::Receiver<BackgroundLauncherExit>> {
        #[cfg(target_os = "linux")]
        {
            self.background_exit.take()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    pub fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<tokio::process::ChildStderr> {
        self.stderr.take()
    }

    /// Wait for the direct child to exit.
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        #[cfg(unix)]
        {
            self.child.wait().await
        }
        #[cfg(windows)]
        {
            Box::into_pin(self.child.wait()).await
        }
    }

    /// Kill the direct child (Windows: the whole job) without waiting.
    pub fn start_kill(&mut self) {
        let _ = self.child.start_kill();
    }

    /// Terminate the child and everything it spawned. Returns once the
    /// signals are sent; pair with [`Self::wait`] to reap.
    pub async fn terminate_tree(&mut self) {
        self.identity.terminate_tree().await;
        self.start_kill();
    }

    /// Wait after a kill, but never forever: a child that will not reap must
    /// not hold the tool future, the turn, and the TUI. On deadline, kill
    /// once more and fabricate a signalled exit so callers can unwind.
    pub(crate) async fn wait_deadline(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match self.wait_bounded().await {
            Some(status) => status,
            None => Ok(synthetic_killed_status()),
        }
    }

    /// Like [`Self::wait_deadline`], but reports whether the direct child was
    /// actually reaped instead of fabricating an exit.
    pub(crate) async fn wait_reaped(&mut self) -> bool {
        matches!(self.wait_bounded().await, Some(Ok(_)))
    }

    async fn wait_bounded(&mut self) -> Option<std::io::Result<std::process::ExitStatus>> {
        match tokio::time::timeout(POST_KILL_WAIT, self.wait()).await {
            Ok(status) => Some(status),
            Err(_elapsed) => {
                self.start_kill();
                tokio::time::timeout(Duration::from_millis(500), self.wait())
                    .await
                    .ok()
            }
        }
    }

    /// After a tree kill: whether the runtime can confirm nothing in the tree
    /// is left. Unix probes the process group; a Windows Job Object is killed
    /// as a unit by `terminate_tree`.
    pub(crate) async fn tree_gone(&self) -> bool {
        #[cfg(unix)]
        {
            process_group_gone(self.identity.pgid, POST_KILL_WAIT).await
        }
        #[cfg(windows)]
        {
            true
        }
    }

    /// SIGKILL anything still in the group after the child exited — detached
    /// grandchildren (`cmd &`) — so a run leaves nothing behind.
    pub(crate) fn reap_group(&self) {
        #[cfg(unix)]
        reap_process_group(Some(self.identity.pgid as u32));
    }

    /// Kill descendants that left the process group (`setsid`, double fork).
    ///
    /// The token is inherited through the environment, so a daemonized child
    /// still carries this command's identity even though its pgid/session no
    /// longer match. A descendant that deliberately clears its environment is
    /// covered on Linux by the PID namespace; on macOS it remains a documented
    /// residual (it still cannot read or write outside the sandbox).
    pub(crate) fn reap_lifecycle_escapes(&mut self) {
        let Some(mut guard) = self.lifecycle_guard.take() else {
            return;
        };
        let killed = guard.reap();
        if killed > 0 {
            tracing::info!(
                killed,
                "terminated read-only command descendants that left the process group"
            );
        }
    }

    /// Hand the scratch/cache lease — and, on Windows, the write-root labels —
    /// to a longer-lived owner (the background registry keeps them until the
    /// log pumps drain).
    pub(crate) fn take_sandbox_scratch(&mut self) -> Option<SandboxScratch> {
        #[allow(unused_mut)]
        let mut scratch = self.sandbox_paths.take().map(SandboxPaths::into_scratch)?;
        #[cfg(windows)]
        scratch.hold_write_roots(self.write_roots.take());
        Some(scratch)
    }
}

/// `ExitStatus::from_raw(9)` is SIGKILL on Unix; used only when wait truly
/// will not return so the rest of the stack can still complete.
#[cfg(unix)]
fn synthetic_killed_status() -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(9)
}
#[cfg(windows)]
fn synthetic_killed_status() -> std::process::ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(1)
}

/// Run a spawned process to completion: drain both pipes concurrently (capped),
/// honor timeout and cancellation by terminating the whole tree, and never
/// block forever on a post-kill wait.
async fn drive_to_completion(
    process: ManagedProcess,
    request: &ProcessRequest,
    cancellation: CancellationToken,
    chunks: Option<tokio::sync::mpsc::Sender<OutputChunk>>,
) -> Result<ProcessOutput, ProcessError> {
    match drive_to_completion_inner(
        process,
        request,
        cancellation,
        chunks,
        None,
        std::time::Instant::now(),
        None,
    )
    .await
    {
        StreamOutcome::Completed(result) => result,
        // No handoff token was supplied, so this is unreachable by
        // construction. Keep the invariant explicit instead of fabricating a
        // success.
        StreamOutcome::HandedOff(_) => Err(ProcessError::Io {
            program: request.program.clone(),
            source: std::io::Error::other("process handoff without a handoff request"),
        }),
    }
}

enum DriveFirst {
    Exited(std::io::Result<std::process::ExitStatus>),
    Cancelled,
    TimedOut,
    Handoff,
}

/// Why an interactive terminal run stopped selecting.
#[cfg(unix)]
enum DrivePtyFirst {
    Exited(std::io::Result<std::process::ExitStatus>),
    Cancelled,
    TimedOut,
}

async fn drive_to_completion_inner(
    mut process: ManagedProcess,
    request: &ProcessRequest,
    cancellation: CancellationToken,
    chunks: Option<tokio::sync::mpsc::Sender<OutputChunk>>,
    handoff: Option<CancellationToken>,
    started: std::time::Instant,
    tee: Option<OutputTee>,
) -> StreamOutcome {
    let mut stdout_pipe = process.take_stdout();
    let mut stderr_pipe = process.take_stderr();
    let cap = request.max_output_bytes;
    // Both readers share one combined copy, finalized by whichever finishes
    // last. The per-stream captures stay independent and exact.
    let combined = tee.as_ref().map(|tee| {
        std::sync::Arc::new(std::sync::Mutex::new(CombinedTee::open(&tee.directory, 2)))
    });
    let stdout_tee = tee.as_ref().map(|tee| StreamTee {
        directory: tee.directory.clone(),
        stream: "stdout",
        combined: combined.clone().expect("combined tee"),
    });
    let stderr_tee = tee.as_ref().map(|tee| StreamTee {
        directory: tee.directory.clone(),
        stream: "stderr",
        combined: combined.expect("combined tee"),
    });
    // A shared deadline that unblocks the pipe readers once the child has
    // exited (see below), so a detached grandchild holding the write end can't
    // wedge us on an EOF that never comes.
    let drain = CancellationToken::new();
    let stdout_task = {
        let drain = drain.clone();
        let tx = chunks.clone().map(|tx| (OutputStream::Stdout, tx));
        tokio::spawn(async move { read_capped(&mut stdout_pipe, cap, drain, tx, stdout_tee).await })
    };
    let stderr_task = {
        let drain = drain.clone();
        let tx = chunks.map(|tx| (OutputStream::Stderr, tx));
        tokio::spawn(async move { read_capped(&mut stderr_pipe, cap, drain, tx, stderr_tee).await })
    };

    let handoff_wait = handoff.clone().unwrap_or_default();
    let first = tokio::select! {
        biased;
        status = process.wait() => DriveFirst::Exited(status),
        _ = cancellation.cancelled() => DriveFirst::Cancelled,
        _ = tokio::time::sleep(request.timeout) => DriveFirst::TimedOut,
        _ = handoff_wait.cancelled() => DriveFirst::Handoff,
    };

    if matches!(first, DriveFirst::Handoff) {
        // The background registry owns the process from here on; its death is
        // not this runtime's death.
        process.disarm_orphan_guard();
        return StreamOutcome::HandedOff(Box::new(ProcessHandoff {
            process,
            stdout_task,
            stderr_task,
            drain,
            request: request.clone(),
            started,
        }));
    }

    let mut timed_out = false;
    let status = match first {
        DriveFirst::Exited(status) => status,
        DriveFirst::Cancelled => {
            drain.cancel();
            process.terminate_tree().await;
            let reaped = process.wait_reaped().await;
            process.reap_lifecycle_escapes();
            let confirmed = reaped && process.tree_gone().await;
            if confirmed {
                process.disarm_orphan_guard();
            }
            return StreamOutcome::Completed(if confirmed {
                Err(ProcessError::Cancelled)
            } else {
                Err(ProcessError::CancelUnconfirmed)
            });
        }
        DriveFirst::TimedOut => {
            timed_out = true;
            process.terminate_tree().await;
            let status = process.wait_deadline().await;
            process.reap_lifecycle_escapes();
            status
        }
        DriveFirst::Handoff => unreachable!("handled above"),
    };

    let status = match status {
        Ok(status) => status,
        Err(source) => {
            return StreamOutcome::Completed(Err(ProcessError::Io {
                program: request.program.clone(),
                source,
            }));
        }
    };

    // The child has exited. Its own output is already in the pipe buffers; only
    // a detached grandchild can still hold the write end open. Give the readers
    // a brief grace to drain, then cut them loose.
    {
        let drain = drain.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PIPE_DRAIN_GRACE).await;
            drain.cancel();
        });
    }
    let (stdout, stdout_dropped, stdout_live_dropped) = stdout_task.await.unwrap_or_default();
    let (stderr, stderr_dropped, stderr_live_dropped) = stderr_task.await.unwrap_or_default();
    let dropped_bytes = stdout_dropped + stderr_dropped;
    let live_dropped_bytes = stdout_live_dropped + stderr_live_dropped;
    process.reap_group();
    process.reap_lifecycle_escapes();
    if !process.tree_gone().await {
        return StreamOutcome::Completed(Err(ProcessError::Io {
            program: request.program.clone(),
            source: std::io::Error::other("process group termination could not be confirmed"),
        }));
    }
    process.disarm_orphan_guard();

    StreamOutcome::Completed(Ok(ProcessOutput {
        exit_code: status.code(),
        stdout,
        stderr,
        timed_out,
        truncated: dropped_bytes > 0,
        dropped_bytes,
        live_dropped_bytes,
    }))
}

/// The second half of a handed-off run: wait for the same child, let the same
/// readers finish, and produce the same terminal facts.
async fn finish_handed_off(
    handoff: ProcessHandoff,
    cancellation: CancellationToken,
) -> Result<ProcessOutput, ProcessError> {
    let ProcessHandoff {
        mut process,
        stdout_task,
        stderr_task,
        drain,
        request,
        started,
    } = handoff;
    // The timeout is anchored to the execution start, so resuming the
    // foreground after a refused adoption does not grant a fresh budget.
    let timeout_left = request
        .timeout
        .checked_sub(started.elapsed())
        .unwrap_or_default();
    let first = tokio::select! {
        biased;
        status = process.wait() => DriveFirst::Exited(status),
        _ = cancellation.cancelled() => DriveFirst::Cancelled,
        _ = tokio::time::sleep(timeout_left) => DriveFirst::TimedOut,
    };

    let mut timed_out = false;
    let status = match first {
        DriveFirst::Exited(status) => status,
        DriveFirst::Cancelled => {
            drain.cancel();
            process.terminate_tree().await;
            let reaped = process.wait_reaped().await;
            let confirmed = reaped && process.tree_gone().await;
            if confirmed {
                process.disarm_orphan_guard();
            }
            return if confirmed {
                Err(ProcessError::Cancelled)
            } else {
                Err(ProcessError::CancelUnconfirmed)
            };
        }
        DriveFirst::TimedOut => {
            timed_out = true;
            process.terminate_tree().await;
            process.wait_deadline().await
        }
        DriveFirst::Handoff => unreachable!("no handoff token in a handed-off finish"),
    };

    let status = status.map_err(|source| ProcessError::Io {
        program: request.program.clone(),
        source,
    })?;

    {
        let drain = drain.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PIPE_DRAIN_GRACE).await;
            drain.cancel();
        });
    }
    let (stdout, stdout_dropped, stdout_live_dropped) = stdout_task.await.unwrap_or_default();
    let (stderr, stderr_dropped, stderr_live_dropped) = stderr_task.await.unwrap_or_default();
    let dropped_bytes = stdout_dropped + stderr_dropped;
    let live_dropped_bytes = stdout_live_dropped + stderr_live_dropped;
    process.reap_group();
    process.reap_lifecycle_escapes();
    if !process.tree_gone().await {
        return Err(ProcessError::Io {
            program: request.program.clone(),
            source: std::io::Error::other("process group termination could not be confirmed"),
        });
    }
    process.disarm_orphan_guard();

    Ok(ProcessOutput {
        exit_code: status.code(),
        stdout,
        stderr,
        timed_out,
        truncated: dropped_bytes > 0,
        dropped_bytes,
        live_dropped_bytes,
    })
}

/// Linux: deliver SIGTERM to the child when this (parent) process dies — the
/// timeout/cancel paths already `killpg`, but a force-quit (`process::exit`,
/// SIGKILL, third Ctrl-C) runs no destructors and would orphan grandchildren
/// like `npm run dev`. macOS has no PDEATHSIG equivalent; process groups and
/// registry Drop reaping remain the cleanup there.
#[cfg(target_os = "linux")]
pub(crate) fn set_parent_death_signal(cmd: &mut Command) {
    // SAFETY: the pre-exec closure runs in the forked child before exec and
    // only calls `prctl`, which is async-signal-safe; it allocates nothing and
    // touches no locks.
    #[allow(unsafe_code)]
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn set_parent_death_signal(_cmd: &mut Command) {}

/// Unix path: process group + killpg for whole tree.
/// How long the pipe readers keep draining after the child exits before giving
/// up on a write end still held open by a detached grandchild. The child's own
/// output is already buffered, so this only needs to cover reading it out.
const PIPE_DRAIN_GRACE: Duration = Duration::from_millis(250);

#[cfg(windows)]
enum WindowsPtyFirst {
    Exited(std::io::Result<u32>),
    Cancelled,
    TimedOut,
}

/// Close the pseudo-console off the async worker: `ClosePseudoConsole` blocks
/// until the reader has drained buffered output.
/// Cleanup for a Windows pseudo-console run when its future is dropped before
/// the normal termination path (a cancelled/aborted task). Killing the job and
/// closing the console unblocks the reader and writer blocking tasks so the
/// child tree cannot outlive the future.
#[cfg(windows)]
struct ConPtyCleanup(Option<std::sync::Arc<leveler_win_confine::conpty::ConPtySession>>);

#[cfg(windows)]
impl Drop for ConPtyCleanup {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            session.terminate_tree();
            let _ = std::thread::Builder::new()
                .name("leveler-pty-close".into())
                .spawn(move || session.close_console());
        }
    }
}

#[cfg(windows)]
async fn close_conpty(session: &std::sync::Arc<leveler_win_confine::conpty::ConPtySession>) {
    let session = session.clone();
    let close = tokio::task::spawn_blocking(move || session.close_console());
    let _ = tokio::time::timeout(Duration::from_secs(2), close).await;
}

/// Whether every process in the session's Job Object has exited, polled until
/// `deadline`.
#[cfg(windows)]
async fn wait_tree_gone(
    session: &std::sync::Arc<leveler_win_confine::conpty::ConPtySession>,
    deadline: Duration,
) -> bool {
    let started = std::time::Instant::now();
    loop {
        match session.active_processes() {
            Ok(0) => return true,
            Ok(_) if started.elapsed() >= deadline => return false,
            Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            Err(_) => return false,
        }
    }
}

/// SIGKILL anything left in the child's process group. The child has already
/// exited; this only reaps detached grandchildren (`cmd &`) so a foreground run
/// leaves nothing behind. A no-op (`ESRCH`) when the group is already empty.
#[cfg(unix)]
fn reap_process_group(child_pid: Option<u32>) {
    if let Some(pid) = child_pid {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
    }
}

/// Whether every process in group `pgid` has exited and been reaped, polled
/// until `deadline`. `ESRCH` from a signal-0 probe is the kernel saying the
/// group has no members left; anything else (still present, a zombie not yet
/// reaped by its new parent, `EPERM`) is not proof of that.
#[cfg(unix)]
async fn process_group_gone(pgid: i32, deadline: Duration) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::killpg;
    use nix::unistd::Pid;
    let started = std::time::Instant::now();
    loop {
        if killpg(Pid::from_raw(pgid), None) == Err(Errno::ESRCH) {
            return true;
        }
        if started.elapsed() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Map process-wrap / Job Object spawn failures to typed errors.
///
/// - `NotFound` → ordinary [`ProcessError::Spawn`] (bad program path)
/// - anything else during Job wrap/assign → [`ProcessError::ProcessTreeSetup`]
///   so callers never treat a failed job attach as a successful plain spawn.
///
/// Compiled for Windows (production path) and for tests on all hosts so the
/// mapping unit tests drive the same function `CommandRunner` uses.
#[cfg(any(windows, test))]
pub(crate) fn map_windows_job_spawn_error(program: &str, source: std::io::Error) -> ProcessError {
    if source.kind() == std::io::ErrorKind::NotFound {
        return ProcessError::Spawn {
            program: program.to_string(),
            source,
        };
    }
    ProcessError::ProcessTreeSetup(format!(
        "Job Object spawn/wrap failed for `{program}`: {source}"
    ))
}

/// Attach `args` to the child.
///
/// `cmd.exe` is the one program that parses part of its own command line, and
/// it does not treat a backslash as a quote escape. Quoting its tail the way
/// Win32 argv is quoted delivers the quotes to the program as characters —
/// `powershell -Command "Start-Sleep -Seconds 5"` becomes a string PowerShell
/// prints rather than a command it runs. The tail goes through verbatim; every
/// other argument is quoted normally. The confined path does the same thing one
/// hop later, in `leveler-confine.exe`.
fn apply_arguments(cmd: &mut Command, program: &str, args: &[String]) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        if let Some(tail) = leveler_win_confine::cmd_tail_start(program, args) {
            for argument in &args[..tail] {
                cmd.arg(argument);
            }
            cmd.as_std_mut()
                .raw_arg(leveler_win_confine::cmd_tail_script(&args[tail..]));
            return;
        }
    }
    #[cfg(not(windows))]
    let _ = program;
    cmd.args(args);
}

/// Set one variable in a child environment, replacing an existing entry by name
/// (case-insensitively on Windows, exactly on Unix, matching `Command::env`).
fn set_child_env(
    vars: &mut Vec<(std::ffi::OsString, std::ffi::OsString)>,
    name: std::ffi::OsString,
    value: std::ffi::OsString,
) {
    let matches = |key: &std::ffi::OsString| {
        #[cfg(windows)]
        {
            key.to_string_lossy()
                .eq_ignore_ascii_case(&name.to_string_lossy())
        }
        #[cfg(not(windows))]
        {
            key == &name
        }
    };
    if let Some(existing) = vars.iter_mut().find(|(key, _)| matches(key)) {
        existing.1 = value;
    } else {
        vars.push((name, value));
    }
}

/// The complete child environment from the immutable snapshot and the
/// request's deny/allow and host-authority policy. Single source shared by the
/// pipe spawn path and the Windows pseudo-console launch.
fn child_environment(
    request: &ProcessRequest,
    environment: &leveler_core::EnvSnapshot,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = Vec::new();
    // Never inherit the live parent environment. Besides making execution
    // deterministic, this prevents a credential created after the application
    // snapshot from bypassing the scrub policy. Rebuild the child environment
    // solely from the immutable snapshot and apply deny/allow policy there.
    for (name, value) in environment.vars_os() {
        let name_text = name.to_string_lossy();
        let explicitly_denied = request.deny_env.iter().any(|denied| denied == &name_text);
        let credential = is_credential_env_name(&name_text) || explicitly_denied;
        let explicitly_allowed = request
            .allow_env
            .iter()
            .any(|allowed| allowed == &name_text);
        if request.unrestricted_execution || !credential || explicitly_allowed {
            vars.push((name.clone(), value.clone()));
        }
    }
    // Prefer plain tool output for the transcript and the model; color is
    // useless in captured buffers and leaks as `[32m` if half-stripped.
    for (name, value) in [
        ("NO_COLOR", "1"),
        ("FORCE_COLOR", "0"),
        ("CLICOLOR", "0"),
        ("CLICOLOR_FORCE", "0"),
        // Pin the terminal type to `dumb` as well: tools that probe `tput colors`
        // (shunit2 and friends) key color off TERM, not NO_COLOR, and then emit
        // ANSI even into a redirected file the agent later greps. A `dumb` term
        // makes `tput colors` report no color at the source.
        ("TERM", "dumb"),
    ] {
        set_child_env(
            &mut vars,
            std::ffi::OsString::from(name),
            std::ffi::OsString::from(value),
        );
    }
    // Host-authority overrides win over the snapshot: they pin configuration
    // the host resolved and approved (for example a frozen Git config root).
    for (name, value) in &request.authority_env {
        set_child_env(
            &mut vars,
            std::ffi::OsString::from(name),
            std::ffi::OsString::from(value),
        );
    }
    vars
}

fn apply_common_command_env(
    cmd: &mut Command,
    request: &ProcessRequest,
    program: &str,
    args: &[String],
    environment: &leveler_core::EnvSnapshot,
) {
    apply_arguments(cmd, program, args);
    cmd.current_dir(child_working_directory(&request.cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.env_clear();
    for (name, value) in child_environment(request, environment) {
        cmd.env(name, value);
    }
}

/// Upper bound for waiting after kill/timeout. Without this, a child that
/// never reaps (rare sandbox / zombie edge cases) holds the tool future, which
/// holds the whole turn, which holds the TUI in Busy with no escape.
const POST_KILL_WAIT: Duration = Duration::from_secs(2);

/// Drain a pipe to EOF while keeping at most `cap` bytes in memory: the first
/// half is kept verbatim, the last half is a ring over the tail, and the
/// dropped middle is counted. The pipe is always drained so the child never
/// blocks on a full pipe. Returns the (lossy) text and the dropped byte count.
async fn read_capped(
    pipe: &mut Option<impl AsyncReadExt + Unpin>,
    cap: usize,
    drain: CancellationToken,
    chunks: Option<(OutputStream, tokio::sync::mpsc::Sender<OutputChunk>)>,
    tee: Option<StreamTee>,
) -> (String, u64, u64) {
    let Some(p) = pipe else {
        // A stream that was never piped still counts as one finished writer,
        // or the combined sidecar would wait for a reader that does not exist.
        if let Some(tee) = tee
            && let Ok(mut combined) = tee.combined.lock()
        {
            combined.finish_one();
        }
        return (String::new(), 0, 0);
    };
    let mut tee = tee.map(|tee| TeeCapture::open(&tee.directory, tee.stream, tee.combined));
    let head_cap = cap / 2;
    let tail_cap = cap - head_cap;
    let mut head: Vec<u8> = Vec::new();
    let mut tail: std::collections::VecDeque<u8> = std::collections::VecDeque::new();
    let mut dropped: u64 = 0;
    let mut live_dropped: u64 = 0;
    // Read boundaries land inside multi-byte characters; the live channel must
    // see the same characters the final capture decodes.
    let mut live_decoder = OutputDecoder::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        // Stop reading once the drain deadline fires: after the child itself
        // exited, a detached grandchild (`cmd &`) can hold the write end open
        // indefinitely, and there is no more of the child's own output to get.
        let read = tokio::select! {
            biased;
            _ = drain.cancelled() => break,
            read = p.read(&mut buf) => read,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                // The complete-output copy is written BEFORE the bounded
                // buffer and the lossy live channel: this is the byte stream
                // the user may need to recover in full.
                if let Some(tee) = tee.as_mut() {
                    tee.write(&buf[..n]);
                }
                if let Some((stream, tx)) = &chunks {
                    // Live observer: forward the raw chunk before the
                    // retained-buffer capping below. A closed receiver just
                    // means nobody is watching anymore.
                    if tx
                        .try_send(OutputChunk {
                            stream: *stream,
                            text: live_decoder.push(&buf[..n]),
                        })
                        .is_err()
                    {
                        live_dropped = live_dropped.saturating_add(n as u64);
                    }
                }
                for &byte in &buf[..n] {
                    if head.len() < head_cap {
                        head.push(byte);
                    } else {
                        if tail.len() == tail_cap {
                            tail.pop_front();
                            dropped += 1;
                        }
                        tail.push_back(byte);
                    }
                }
            }
        }
    }
    if let Some((stream, tx)) = &chunks {
        let pending = live_decoder.pending_len() as u64;
        let rest = live_decoder.finish();
        if !rest.is_empty()
            && tx
                .try_send(OutputChunk {
                    stream: *stream,
                    text: rest,
                })
                .is_err()
        {
            live_dropped = live_dropped.saturating_add(pending);
        }
    }
    if let Some(tee) = tee {
        tee.finish();
    }
    if dropped == 0 {
        head.extend(tail);
        let mut text = decode_output(&head);
        if live_dropped > 0 {
            text.push_str(&format!("\n[live output omitted: {live_dropped} bytes]\n"));
        }
        return (text, live_dropped, live_dropped);
    }
    // The head is a complete prefix of the capture, so it carries the same
    // legacy encoding as the rest of the stream. Decoding it as UTF-8 lossily
    // would garble a GBK result exactly where the user lost the middle.
    let mut text = decode_output(&head);
    text.push_str(&format!("\n…[{dropped} bytes dropped]…\n"));
    text.push_str(&decode_output(tail.make_contiguous()));
    if live_dropped > 0 {
        text.push_str(&format!("\n[live output omitted: {live_dropped} bytes]\n"));
    }
    // Both views can omit the same bytes; report a lower bound, never charge
    // the retained-buffer and live-channel losses twice.
    (text, dropped.max(live_dropped), live_dropped)
}

/// The read allowlist for one read-confined spawn. Git metadata roots are
/// derived from workspace pointers, so they are not host-named task objects:
/// they go through the same broad/credential filter as the other derived
/// sources instead of widening the task grant.
#[cfg_attr(windows, allow(dead_code))]
fn confined_read_roots_for(
    task_roots: &[PathBuf],
    git_roots: &[PathBuf],
    extra_roots: &[PathBuf],
    environment: &leveler_core::EnvSnapshot,
) -> Vec<PathBuf> {
    let mut extra = extra_roots.to_vec();
    extra.extend(git_roots.iter().cloned());
    read_allowlist::confined_read_roots(task_roots, &extra, environment)
}

#[cfg(test)]
mod tests {
    #[test]
    fn protected_grants_include_writable_overlaps() {
        use super::protected_grant_overlap;
        let root = std::path::PathBuf::from("project");
        let protected = [root.join("managed")];
        let workspace = [root.clone()];
        let descendant = [protected[0].join("subdir")];
        let sibling = [root.join("managed-other")];
        assert!(protected_grant_overlap(&protected, &workspace, &[]));
        assert!(protected_grant_overlap(&protected, &[], &workspace));
        assert!(protected_grant_overlap(&protected, &sibling, &protected));
        assert!(protected_grant_overlap(&protected, &[], &descendant));
        assert!(!protected_grant_overlap(&protected, &sibling, &sibling));
        assert!(!protected_grant_overlap(&[], &workspace, &workspace));
    }

    /// Run one real program and collect its live chunks next to the final
    /// capture, so the two presentations can be compared.
    #[cfg(windows)]
    async fn run_streaming_text(
        program: &str,
        args: Vec<String>,
        cwd: &std::path::Path,
    ) -> (super::ProcessOutput, String) {
        let mut request = super::ProcessRequest::new(program, args, cwd.to_path_buf());
        // Small enough that the large-output fixture really truncates.
        request.max_output_bytes = 64 * 1024;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<super::OutputChunk>(64);
        let collector = tokio::spawn(async move {
            let mut live = String::new();
            while let Some(chunk) = rx.recv().await {
                live.push_str(&chunk.text);
            }
            live
        });
        let environment = leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        );
        let output = super::CommandRunner::with_environment(std::sync::Arc::new(environment))
            .run_streaming(request, tokio_util::sync::CancellationToken::new(), tx)
            .await
            .expect("the fixture program runs");
        (output, collector.await.unwrap())
    }

    /// A truncated GBK capture must not garble the retained head: the head is
    /// decoded as the stream's encoding, not as lossy UTF-8.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_truncated_gbk_capture_decodes_its_head_and_tail() {
        use tokio::io::AsyncWriteExt;
        // The fixture is only meaningful where the host's legacy code page is
        // the one the bytes were written in.
        if crate::encoding::decode_output(&[0xD6, 0xD0]) != "中" {
            eprintln!("skipping: the host code page is not GBK");
            return;
        }
        // "中文中文中文" in code page 936.
        let bytes = [
            0xD6u8, 0xD0, 0xCE, 0xC4, 0xD6, 0xD0, 0xCE, 0xC4, 0xD6, 0xD0, 0xCE, 0xC4,
        ];
        let (mut writer, reader) = tokio::io::duplex(64);
        writer.write_all(&bytes).await.unwrap();
        drop(writer);
        let mut pipe = Some(reader);
        let (text, dropped, _) = super::read_capped(
            &mut pipe,
            8,
            tokio_util::sync::CancellationToken::new(),
            None,
            None,
        )
        .await;
        assert_eq!(dropped, 4);
        assert_eq!(text, "中文\n…[4 bytes dropped]…\n中文");
    }

    /// `cmd`'s `type` copies a file byte-for-byte, so the fixture controls the
    /// child's encoding independently of the host console code page.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_real_cmd_stream_decodes_utf8_and_gbk_in_streaming_and_final_text() {
        let dir = tempfile::tempdir().unwrap();
        let utf8 = dir.path().join("utf8.txt");
        std::fs::write(&utf8, "中文".as_bytes()).unwrap();
        let (output, live) = run_streaming_text(
            "cmd",
            vec!["/C".into(), format!("type \"{}\"", utf8.display())],
            dir.path(),
        )
        .await;
        assert_eq!(output.exit_code, Some(0));
        assert_eq!(output.stdout, "中文");
        assert_eq!(live, output.stdout, "streaming and final agree");

        // The GBK fixture is only meaningful where the host decodes GBK.
        if super::decode_output(&[0xD6, 0xD0]) != "中" {
            eprintln!("not applicable: the host code page is not GBK");
            return;
        }
        let gbk = dir.path().join("gbk.txt");
        std::fs::write(&gbk, [0xD6u8, 0xD0, 0xCE, 0xC4]).unwrap();
        let (output, live) = run_streaming_text(
            "cmd",
            vec!["/C".into(), format!("type \"{}\"", gbk.display())],
            dir.path(),
        )
        .await;
        assert_eq!(output.exit_code, Some(0));
        assert_eq!(output.stdout, "中文");
        assert_eq!(
            live, output.stdout,
            "the live view sees the same characters as the final capture"
        );
    }

    /// PowerShell writes one byte at a time with a flush between bytes, which
    /// forces the read boundary through the middle of a GBK character.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_multibyte_character_split_across_pipe_reads_stays_one_character() {
        if super::decode_output(&[0xD6, 0xD0]) != "中" {
            eprintln!("not applicable: the host code page is not GBK");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let script = "$o=[Console]::OpenStandardOutput(); \
                      $b=[Text.Encoding]::GetEncoding(936).GetBytes([string]([char]0x4E2D)+[char]0x6587); \
                      foreach($x in $b){$o.WriteByte($x);$o.Flush();Start-Sleep -Milliseconds 120}";
        let (output, live) = run_streaming_text(
            "powershell",
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script.into(),
            ],
            dir.path(),
        )
        .await;
        assert_eq!(output.exit_code, Some(0), "stderr: {}", output.stderr);
        assert_eq!(output.stdout, "中文");
        assert_eq!(
            live, "中文",
            "no replacement glyph appears at a read boundary"
        );
    }

    /// Malformed bytes do not consume the text that follows them.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_malformed_byte_does_not_swallow_following_output() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.bin");
        std::fs::write(&bad, [b'A', 0xFF, b'B']).unwrap();
        let (output, live) = run_streaming_text(
            "cmd",
            vec!["/C".into(), format!("type \"{}\"", bad.display())],
            dir.path(),
        )
        .await;
        assert_eq!(output.exit_code, Some(0));
        assert!(output.stdout.starts_with('A') && output.stdout.ends_with('B'));
        assert_eq!(live, output.stdout);
    }

    /// A large legacy-encoded capture keeps its head and tail readable rather
    /// than turning the retained prefix into replacement glyphs.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_large_gbk_capture_keeps_head_and_tail_readable() {
        if super::decode_output(&[0xD6, 0xD0]) != "中" {
            eprintln!("not applicable: the host code page is not GBK");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large-gbk.txt");
        let mut bytes = Vec::with_capacity(2 * 1024 * 1024);
        for _ in 0..(512 * 1024) {
            bytes.extend_from_slice(&[0xD6, 0xD0]);
        }
        std::fs::write(&path, &bytes).unwrap();
        let (output, live) = run_streaming_text(
            "cmd",
            vec!["/C".into(), format!("type \"{}\"", path.display())],
            dir.path(),
        )
        .await;
        assert_eq!(output.exit_code, Some(0));
        assert!(output.truncated, "the retained result is capped");
        assert!(
            output.stdout.starts_with('中') && output.stdout.ends_with('中'),
            "the head and tail decode as GBK, not lossy UTF-8"
        );
        assert!(
            !output.stdout.contains('\u{FFFD}'),
            "the retained prefix is not replacement glyphs"
        );
        assert!(
            live.contains('中'),
            "the live stream is readable across the whole run"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unrestricted_execution_preserves_credentials_and_ignores_scoped_restrictions() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let marker = outside.path().join("full-marker");
        let environment = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("TEST_FULL_API_KEY"),
                std::ffi::OsString::from("fake-only"),
            )],
            workspace.path().to_path_buf(),
            std::env::temp_dir(),
        );
        let runner = super::CommandRunner::with_environment(std::sync::Arc::new(environment));
        let script = format!(
            "import os,socket; s=socket.socket(); s.bind(('0.0.0.0',0)); s.listen(); c=socket.create_connection(('127.0.0.1',s.getsockname()[1])); open({:?},'w').write('done'); assert os.environ['TEST_FULL_API_KEY']=='fake-only'; print('full-ok')",
            marker.to_string_lossy()
        );
        let mut request = super::ProcessRequest::new(
            "/usr/bin/python3",
            vec!["-c".into(), script],
            workspace.path().to_path_buf(),
        );
        request.deny_network = true;
        request.network_scope = crate::NetworkScope::None;
        request.write_scope = crate::WriteScope::None;
        request.deny_env = vec!["TEST_FULL_API_KEY".into()];
        let mut wire = serde_json::to_value(request).unwrap();
        wire["unrestricted_execution"] = serde_json::json!(true);
        let result = runner
            .run(
                serde_json::from_value(wire).unwrap(),
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0), "{}", result.stderr);
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "done");
        assert!(result.stdout.contains("full-ok"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn loopback_scope_real_sockets_allow_canonical_hosts_and_reject_destinations() {
        use std::net::TcpListener;
        for host in ["127.0.0.1", "::1"] {
            let listener = match TcpListener::bind((host, 0)) {
                Ok(listener) => listener,
                Err(error) if host == "::1" => {
                    eprintln!("SKIP IPv6 unavailable: {error}");
                    continue;
                }
                Err(error) => panic!("IPv4 fixture failed: {error}"),
            };
            let port = listener.local_addr().unwrap().port();
            let script = format!(
                "import socket; s=socket.create_connection(('{host}',{port}),timeout=1); print('connected')"
            );
            let mut request = super::ProcessRequest::new(
                "/usr/bin/python3",
                vec!["-c".into(), script],
                std::env::temp_dir(),
            );
            request.network_scope = crate::NetworkScope::Loopback;
            let result = super::CommandRunner::new()
                .run(request, tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(result.exit_code, Some(0), "{host}: {}", result.stderr);
            assert!(result.stdout.contains("connected"));
        }
        for host in ["1.1.1.1", "192.168.1.10", "10.0.0.1", "127.0.0.2"] {
            for script in [
                format!("import socket; socket.create_connection(('{host}',443),timeout=0.2)"),
                format!(
                    "import socket; s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.sendto(b'x',('{host}',443))"
                ),
            ] {
                let mut request = super::ProcessRequest::new(
                    "/usr/bin/python3",
                    vec!["-c".into(), script],
                    std::env::temp_dir(),
                );
                request.network_scope = crate::NetworkScope::Loopback;
                let result = super::CommandRunner::new()
                    .run(request, tokio_util::sync::CancellationToken::new())
                    .await
                    .unwrap();
                assert_ne!(result.exit_code, Some(0), "{host}");
                assert!(
                    result.stderr.contains("Operation not permitted"),
                    "must prove sandbox denial, {host}: {}",
                    result.stderr
                );
            }
        }
        for host in ["0.0.0.0", "::1", "::"] {
            let script = format!(
                "import socket; s=socket.socket({}); s.bind(('{host}',0)); s.listen()",
                if host.contains(':') {
                    "socket.AF_INET6"
                } else {
                    "socket.AF_INET"
                }
            );
            let mut request = super::ProcessRequest::new(
                "/usr/bin/python3",
                vec!["-c".into(), script],
                std::env::temp_dir(),
            );
            request.network_scope = crate::NetworkScope::Loopback;
            let result = super::CommandRunner::new()
                .run(request, tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert_ne!(result.exit_code, Some(0), "{host}");
            assert!(
                result.stderr.contains("Operation not permitted"),
                "{}",
                result.stderr
            );
        }
    }

    #[test]
    fn process_network_legacy_denial_cannot_be_widened() {
        let mut request = super::ProcessRequest::new("true", vec![], std::env::temp_dir());
        request.network_scope = crate::NetworkScope::Loopback;
        request.deny_network = true;
        assert_eq!(request.effective_network_scope(), crate::NetworkScope::None);
        let mut wire = serde_json::to_value(request).unwrap();
        wire.as_object_mut().unwrap().remove("network_scope");
        let restored: super::ProcessRequest = serde_json::from_value(wire).unwrap();
        assert_eq!(
            restored.effective_network_scope(),
            crate::NetworkScope::None
        );
    }

    /// A loopback-only request is enforced as loopback where the backend can
    /// express it, and as deny-all where it cannot. It is never widened to
    /// Internet, and it no longer refuses every command with an unsupported
    /// scope.
    #[test]
    fn loopback_is_denied_where_the_backend_cannot_express_it() {
        let mut request = super::ProcessRequest::new("true", vec![], std::env::temp_dir());
        request.network_scope = crate::NetworkScope::Loopback;
        let effective = request.effective_network_scope();
        if cfg!(target_os = "macos") {
            assert_eq!(effective, crate::NetworkScope::Loopback);
        } else {
            assert_eq!(effective, crate::NetworkScope::None);
        }
    }

    #[tokio::test]
    async fn process_scoped_destinations_fail_closed_when_backend_unsupported() {
        for scope in [
            crate::NetworkScope::LocalLan,
            crate::NetworkScope::ConfiguredRemote(vec![]),
        ] {
            let mut request = super::ProcessRequest::new("true", vec![], std::env::temp_dir());
            request.network_scope = scope;
            let error = super::CommandRunner::new()
                .spawn(&request)
                .await
                .err()
                .expect("must reject before spawn");
            assert!(error.to_string().contains("UnsupportedNetworkScope"));
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn loopback_scope_refuses_even_local_listen_until_safe_backend_exists() {
        let request = super::ProcessRequest::new(
            "/usr/bin/python3",
            vec![
                "-c".into(),
                "import socket; s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()".into(),
            ],
            std::env::temp_dir(),
        );
        let mut wire = serde_json::to_value(request).unwrap();
        wire["network_scope"] = serde_json::json!("Loopback");
        let request = serde_json::from_value(wire).unwrap();
        let result = super::CommandRunner::new()
            .run(request, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        assert_ne!(
            result.exit_code,
            Some(0),
            "unsafe scoped listen must fail closed"
        );
        assert!(
            result.stderr.contains("Operation not permitted"),
            "{}",
            result.stderr
        );
    }

    use super::*;

    /// C2: execution status and command outcome are separate axes. A non-zero
    /// exit is a *completed* execution; only the runtime failing to run the
    /// process is an execution failure.
    #[test]
    fn execution_status_separates_process_failure_from_exit_code() {
        let completed = ProcessOutput {
            exit_code: Some(101),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            truncated: false,
            dropped_bytes: 0,
            live_dropped_bytes: 0,
        };
        assert!(!completed.success(), "the command reported failure");
        assert_eq!(completed.execution_status(), ToolExecutionStatus::Completed);
        assert!(!completed.execution_status().is_execution_failure());

        let timed_out = ProcessOutput {
            exit_code: None,
            timed_out: true,
            ..completed.clone()
        };
        assert_eq!(timed_out.execution_status(), ToolExecutionStatus::TimedOut);
        assert!(timed_out.execution_status().is_execution_failure());
    }

    #[test]
    fn every_process_error_maps_to_an_execution_failure() {
        let cases = [
            (
                ProcessError::Spawn {
                    program: "x".into(),
                    source: std::io::Error::other("gone"),
                },
                ToolExecutionStatus::SpawnFailed,
            ),
            (
                ProcessError::Io {
                    program: "x".into(),
                    source: std::io::Error::other("pipe"),
                },
                ToolExecutionStatus::IoError,
            ),
            (ProcessError::Cancelled, ToolExecutionStatus::Cancelled),
            (
                ProcessError::CancelUnconfirmed,
                ToolExecutionStatus::CancelUnconfirmed,
            ),
            (
                ProcessError::SandboxPolicy("denied".into()),
                ToolExecutionStatus::SandboxPolicy,
            ),
            (
                ProcessError::ProcessTreeSetup("job".into()),
                ToolExecutionStatus::ProcessTreeSetup,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(error.execution_status(), expected, "{error:?}");
            assert!(error.execution_status().is_execution_failure());
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn unix_host_runner() -> CommandRunner {
        CommandRunner::with_environment(std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )))
    }

    #[test]
    fn process_request_for_verify_check_matrix() {
        let root = PathBuf::from("/tmp/ws");
        let accept = process_request_for_verify_check(
            "sh",
            vec!["-c".into(), "test -d .".into()],
            root.clone(),
            VerifyNetworkPolicy::ForceDeny,
        );
        assert_eq!(accept.write_scope.root(), Some(root.as_path()));
        assert!(accept.deny_network, "model acceptance forces deny_network");

        let repo = process_request_for_verify_check(
            "cargo",
            vec!["test".into()],
            root.clone(),
            VerifyNetworkPolicy::InheritSession,
        );
        assert_eq!(repo.write_scope.root(), Some(root.as_path()));
        assert!(
            !repo.deny_network,
            "repo verify inherits session network (not force deny)"
        );
    }

    #[tokio::test]
    async fn runs_and_captures_stdout() {
        let out = CommandRunner::new()
            .run(
                ProcessRequest::new("echo", vec!["hello".into()], std::env::temp_dir()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout.trim(), "hello");
    }

    /// A foreground command whose shell backgrounds a long-lived grandchild
    /// (`cmd &`) exits immediately, but the grandchild inherits the stdout pipe
    /// and holds its write end open. The runner must NOT block on the read task
    /// waiting for an EOF that won't come for 30s — it must drain the buffered
    /// output and return promptly. (This is the hang that `shell_guard` used to
    /// paper over with fragile command-string parsing.)
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn fast_exit_does_not_hang_on_pipe_held_by_detached_grandchild() {
        let mut req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo hi; sleep 30 &".into()],
            std::env::temp_dir(),
        );
        req.timeout = Duration::from_secs(20);
        // The outer bound turns a hang into a failed assertion instead of a
        // 30s stall: the shell exits in milliseconds, so a correct runner
        // returns well under a second.
        let out = tokio::time::timeout(
            Duration::from_secs(5),
            unix_host_runner().run(req, CancellationToken::new()),
        )
        .await
        .expect("runner must return promptly, not hang on the detached grandchild's pipe")
        .expect("process ran");
        assert!(
            out.stdout.contains("hi"),
            "buffered output must survive: {out:?}"
        );
        assert!(
            !out.timed_out,
            "the shell exited normally; not a timeout: {out:?}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn drain_deadline_is_not_starved_by_a_continuously_writable_pipe() {
        // The fallback killer makes this test self-cleaning even against the
        // broken implementation: the writer stops after two seconds. A correct
        // runner honors PIPE_DRAIN_GRACE and returns well before that.
        let mut req = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "(while :; do echo x; done) & writer=$!; \
                 (sleep 2; kill \"$writer\") >/dev/null 2>&1 &"
                    .into(),
            ],
            std::env::temp_dir(),
        );
        req.timeout = Duration::from_secs(10);
        let started = std::time::Instant::now();
        let out = unix_host_runner()
            .run(req, CancellationToken::new())
            .await
            .expect("process ran");

        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a ready read branch must not starve the drain deadline"
        );
        assert!(out.stdout.contains('x'));
    }

    #[tokio::test]
    async fn an_already_fired_drain_deadline_wins_over_an_always_ready_reader() {
        use std::pin::Pin;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Poll};
        use tokio::io::{AsyncRead, ReadBuf};

        struct AlwaysReady {
            remaining_reads: usize,
            reads: Arc<AtomicUsize>,
        }

        impl AsyncRead for AlwaysReady {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                if self.remaining_reads == 0 {
                    return Poll::Ready(Ok(()));
                }
                self.remaining_reads -= 1;
                self.reads.fetch_add(1, Ordering::Relaxed);
                buf.put_slice(b"x");
                Poll::Ready(Ok(()))
            }
        }

        let reads = Arc::new(AtomicUsize::new(0));
        let mut pipe = Some(AlwaysReady {
            remaining_reads: 10_000,
            reads: reads.clone(),
        });
        let drain = CancellationToken::new();
        drain.cancel();
        let _ = read_capped(&mut pipe, 1024, drain, None, None).await;

        assert_eq!(
            reads.load(Ordering::Relaxed),
            0,
            "the fired deadline must be checked before a perpetually ready pipe"
        );
    }

    #[tokio::test]
    async fn large_output_is_bounded_in_memory() {
        let mut req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "yes x | head -c 1000000".into()],
            std::env::temp_dir(),
        );
        req.max_output_bytes = 64 * 1024;
        let out = CommandRunner::new()
            .run(req, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.success(), "the process itself must finish normally");
        assert!(
            out.stdout.len() <= 64 * 1024 + 128,
            "captured stdout must stay near the cap, got {} bytes",
            out.stdout.len()
        );
        assert!(out.truncated);
        assert!(
            out.dropped_bytes > 900_000,
            "the dropped middle must be accounted for, got {}",
            out.dropped_bytes
        );
    }

    #[tokio::test]
    async fn bounded_output_keeps_head_and_tail() {
        let mut req = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "echo START; yes filler | head -c 100000; echo; echo END".into(),
            ],
            std::env::temp_dir(),
        );
        req.max_output_bytes = 8 * 1024;
        let out = CommandRunner::new()
            .run(req, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.stdout.starts_with("START"), "head must be preserved");
        assert!(
            out.stdout.trim_end().ends_with("END"),
            "tail must be preserved: …{:?}",
            &out.stdout[out.stdout.len().saturating_sub(40)..]
        );
        assert!(out.truncated);
    }

    #[tokio::test]
    async fn small_output_is_not_truncated() {
        let out = CommandRunner::new()
            .run(
                ProcessRequest::new("echo", vec!["hi".into()], std::env::temp_dir()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.truncated);
        assert_eq!(out.dropped_bytes, 0);
        assert_eq!(out.stdout, "hi\n");
    }

    #[tokio::test]
    async fn nonzero_exit_is_reported() {
        let out = CommandRunner::new()
            .run(
                ProcessRequest::new(
                    "sh",
                    vec!["-c".into(), "exit 3".into()],
                    std::env::temp_dir(),
                ),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.exit_code, Some(3));
        assert!(!out.success());
    }

    #[tokio::test]
    async fn times_out() {
        let mut req = ProcessRequest::new("sleep", vec!["5".into()], std::env::temp_dir());
        req.timeout = Duration::from_millis(100);
        let out = CommandRunner::new()
            .run(req, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.timed_out);
    }

    #[tokio::test]
    async fn cancellation_stops_it() {
        let token = CancellationToken::new();
        token.cancel();
        let err = CommandRunner::new()
            .run(
                ProcessRequest::new("sleep", vec!["5".into()], std::env::temp_dir()),
                token,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ProcessError::Cancelled));
    }

    /// Cancel must free the runner within a hard wall-clock bound (the product
    /// hang: cancel/force-cancel stayed Busy for minutes). Allow SIGTERM grace
    /// + POST_KILL_WAIT (2s) + margin.
    #[tokio::test]
    async fn cancellation_of_long_sleep_returns_within_bound() {
        let token = CancellationToken::new();
        let run_token = token.clone();
        let handle = tokio::spawn(async move {
            CommandRunner::new()
                .run(
                    ProcessRequest::new("sleep", vec!["120".into()], std::env::temp_dir()),
                    run_token,
                )
                .await
        });
        // Let the child actually start.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let start = std::time::Instant::now();
        token.cancel();
        let result = handle.await.unwrap();
        let elapsed = start.elapsed();
        assert!(
            matches!(result, Err(ProcessError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(4),
            "cancel must complete within 4s (term + post-kill wait), took {elapsed:?}"
        );
    }

    /// The PID namespace must own `/proc`: a writable `/` bind (EffectAuto)
    /// otherwise shadows the fresh `--proc /proc` mount with the outer
    /// process table, exposing host PIDs and their command lines to the
    /// bounded command. `/dev` has the same requirement for the device mount.
    #[test]
    fn bwrap_pseudo_mounts_survive_writable_root_binds() {
        let roots = vec![PathBuf::from("/")];
        let a = bwrap_args("sh", &[], false, &roots, &[], &[]);
        let bind_at = a
            .windows(3)
            .position(|w| w[0] == "--bind" && w[1] == "/" && w[2] == "/")
            .expect("writable root bind present");
        let proc_at = a
            .windows(2)
            .position(|w| w[0] == "--proc" && w[1] == "/proc")
            .expect("proc mount present");
        let dev_at = a
            .windows(2)
            .position(|w| w[0] == "--dev" && w[1] == "/dev")
            .expect("dev mount present");
        assert!(
            proc_at > bind_at,
            "proc must be mounted after writable root binds: {a:?}"
        );
        assert!(
            dev_at > bind_at,
            "dev must be mounted after writable root binds: {a:?}"
        );
    }

    /// The Linux background keeper wraps the requested command in a shell that
    /// reports its exit while the PID namespace stays alive for descendants.
    /// The bubblewrap options (including --unshare-pid) must remain intact and
    /// the requested program/args must move into the wrapper's positional args.
    #[test]
    fn background_wrapper_preserves_bwrap_options_and_requested_program() {
        let original_args = vec!["-c".to_string(), "sleep 30 & exit 0".to_string()];
        let bwrap = bwrap_args("sh", &original_args, false, &[PathBuf::from("/")], &[], &[]);
        let wrapped = wrap_background_bwrap_args(bwrap.clone(), "sh", &original_args)
            .expect("bwrap argv ends with the requested command");
        let expected_tail = [
            "/bin/sh",
            "-c",
            BACKGROUND_WRAPPER_SCRIPT,
            "leveler-background",
            "sh",
            "-c",
            "sleep 30 & exit 0",
        ];
        assert_eq!(
            &wrapped[wrapped.len() - expected_tail.len()..],
            &expected_tail
        );
        let prefix_len = bwrap.len() - 1 - original_args.len();
        assert_eq!(
            &wrapped[..prefix_len],
            &bwrap[..prefix_len],
            "bubblewrap namespace/mount options must be preserved"
        );
        assert!(
            BACKGROUND_WRAPPER_SCRIPT.contains(&format!(">&{BACKGROUND_LAUNCHER_FD}")),
            "wrapper status fd must match the descriptor installed before exec"
        );
        assert!(
            wrapped[..prefix_len]
                .iter()
                .any(|arg| arg == "--unshare-pid")
        );
        assert!(
            wrap_background_bwrap_args(vec!["bwrap".to_string()], "sh", &original_args).is_none(),
            "an argv without the requested command must not be wrapped"
        );
    }

    #[test]
    fn bwrap_confines_writes_to_roots() {
        let roots = vec![PathBuf::from("/ws"), PathBuf::from("/tmp")];
        let a = bwrap_args("go", &["build".into()], true, &roots, &[], &[]);
        assert!(
            a.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/" && w[2] == "/"),
            "binds / read-only: {a:?}"
        );
        assert!(
            a.windows(3)
                .any(|w| w[0] == "--bind" && w[1] == "/ws" && w[2] == "/ws"),
            "workspace re-bound writable: {a:?}"
        );
        assert!(
            a.windows(3)
                .any(|w| w[0] == "--bind" && w[1] == "/tmp" && w[2] == "/tmp"),
            "tmp re-bound writable: {a:?}"
        );
        assert!(
            a.iter().any(|s| s == "--unshare-net"),
            "network denied: {a:?}"
        );
        let go = a.iter().position(|s| s == "go").expect("command present");
        assert_eq!(a[go + 1], "build", "command args follow the program");
    }

    /// bwrap can mount only an existing destination. A missing protected path
    /// is left absent rather than materialized: a placeholder changes the
    /// workspace for the duration of every command, and an empty `.git`
    /// makes build tools try (and fail) to read VCS metadata. The residual is
    /// documented in SECURITY.md.
    #[test]
    fn bwrap_skips_missing_protected_paths_and_binds_existing_ones() {
        let scratch = tempfile::tempdir().expect("scratch");
        let missing_definition = scratch.path().join(".leveler/skills");
        let missing_agents = scratch.path().join("AGENTS.md");
        let existing = scratch.path().join("present.txt");
        std::fs::write(&existing, "ORIGINAL").unwrap();
        let protected = vec![
            missing_definition.clone(),
            missing_agents.clone(),
            existing.clone(),
        ];
        let a = bwrap_args("sh", &[], false, &[], &protected, &[]);
        for missing in [&missing_definition, &missing_agents] {
            let text = missing.display().to_string();
            assert!(
                !a.windows(3).any(|w| w[0] == "--ro-bind" && w[2] == text),
                "a missing protected path must stay absent: {missing:?} in {a:?}"
            );
        }
        assert!(
            !a.iter().any(|s| s == "/dev/null"),
            "no missing destination is materialized: {a:?}"
        );
        let existing_text = existing.display().to_string();
        assert!(
            a.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == existing_text && w[2] == existing_text),
            "an existing policy file is re-bound read-only: {a:?}"
        );
    }

    #[test]
    fn policy_write_protected_paths_point_at_agents_md() {
        let root = PathBuf::from("/tmp/proj");
        let paths = policy_write_protected_paths(&root);
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert!(paths[0].ends_with("AGENTS.md"), "{paths:?}");
    }

    /// One protected list feeds the Unix profile and the Windows label lease.
    /// The `.git` difference between Workspace and WorkspaceWithGit is the one
    /// scope that intentionally widens the write set.
    #[test]
    fn protected_write_paths_are_shared_by_both_backends() {
        let root = PathBuf::from("/tmp/proj");
        let has = |paths: &[PathBuf], suffix: &str| paths.iter().any(|path| path.ends_with(suffix));

        let workspace = protected_write_paths(&WriteScope::Workspace { root: root.clone() });
        assert!(has(&workspace, ".git"), "{workspace:?}");
        assert!(has(&workspace, ".leveler/skills"), "{workspace:?}");
        assert!(!has(&workspace, ".leveler/agents"), "{workspace:?}");
        assert!(has(&workspace, "AGENTS.md"), "{workspace:?}");

        let with_git = protected_write_paths(&WriteScope::WorkspaceWithGit { root: root.clone() });
        assert!(!has(&with_git, ".git"), "{with_git:?}");
        assert!(has(&with_git, ".leveler/skills"), "{with_git:?}");
        assert!(!has(&with_git, ".leveler/agents"), "{with_git:?}");
        assert!(has(&with_git, "AGENTS.md"), "{with_git:?}");

        assert!(protected_write_paths(&WriteScope::Unrestricted).is_empty());
        assert!(protected_write_paths(&WriteScope::None).is_empty());
    }

    /// A rule document that already exists is policy at any depth, not only at
    /// the repository root. The whole `.leveler` directory is the definition
    /// namespace: protecting it is what keeps a *missing* `agents`/`skills`
    /// child unforgeable (creating the child requires writing the parent).
    #[test]
    fn existing_rule_documents_and_the_leveler_directory_stay_protected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join(".leveler/rules")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::write(root.join("src/deep/AGENTS.md"), "nested").unwrap();
        std::fs::write(root.join("node_modules/pkg/AGENTS.md"), "dependency").unwrap();
        std::fs::write(root.join(".leveler/instructions.md"), "instructions").unwrap();
        std::fs::write(root.join(".leveler/rules/a.md"), "rule").unwrap();
        std::fs::write(root.join("src/notes.txt"), "not policy").unwrap();

        let protected = protected_write_paths(&WriteScope::Workspace {
            root: root.to_path_buf(),
        });
        assert!(
            protected.iter().any(|path| path == &root.join(".leveler")),
            "{protected:?}"
        );
        assert!(
            protected
                .iter()
                .any(|path| path == &root.join("src/deep/AGENTS.md")),
            "{protected:?}"
        );
        assert!(
            !protected
                .iter()
                .any(|path| path.ends_with("node_modules/pkg/AGENTS.md")),
            "generated/dependency trees are pruned: {protected:?}"
        );
        assert!(
            !protected.iter().any(|path| path.ends_with("notes.txt")),
            "ordinary source files are not policy: {protected:?}"
        );
        assert!(
            !protected.iter().any(|path| {
                path != &root.join(".leveler") && path.starts_with(root.join(".leveler"))
            }),
            "the `.leveler` boundary subsumes its children: {protected:?}"
        );
    }

    /// Which confinement backend a platform actually gets. The policy-text
    /// tests below each speak one backend's dialect; this one asserts that the
    /// dialect matches the host, so neither of them can quietly become the
    /// authority on a platform it does not describe.
    #[test]
    fn confinement_selects_the_platform_backend() {
        let root = std::path::Path::new("/tmp");
        let scratch = tempfile::tempdir().expect("scratch");
        let (program, args) = sandbox_command(
            "touch",
            &["x".into()],
            true,
            &WriteScope::Workspace {
                root: (root).to_path_buf(),
            },
            Some(scratch.path()),
            &[],
            &[],
        );

        #[cfg(target_os = "macos")]
        {
            assert_eq!(program, "/usr/bin/sandbox-exec");
            let sep = args.iter().position(|a| a == "--").expect("-- separator");
            assert_eq!(args[sep + 1], "touch", "command follows the separator");
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(program, "bwrap");
            assert!(
                args.windows(3)
                    .any(|w| w[0] == "--ro-bind" && w[1] == "/" && w[2] == "/"),
                "/ bound read-only: {args:?}"
            );
            assert!(
                args.windows(3)
                    .any(|w| w[0] == "--bind" && w[1] == "/tmp" && w[2] == "/tmp"),
                "declared write root re-bound writable: {args:?}"
            );
            assert!(
                args.iter().any(|a| a == "--unshare-net"),
                "network denied: {args:?}"
            );
            let cmd = args
                .iter()
                .position(|a| a == "touch")
                .expect("command present");
            assert_eq!(args[cmd + 1], "x", "command args follow the program");
        }
        #[cfg(windows)]
        {
            // Windows wraps the same way, in `leveler-confine.exe`. The write
            // roots are not on the command line — they are labelled before the
            // spawn — so the wrapper carries only the command it confines.
            match crate::windows_confine::launcher_path() {
                Some(launcher) => {
                    assert_eq!(program, launcher.display().to_string());
                    assert_eq!(
                        args,
                        vec!["--".to_string(), "touch".to_string(), "x".to_string()]
                    );
                }
                None => {
                    assert_eq!(program, "touch", "no launcher installed on this host");
                    assert_eq!(args, vec!["x".to_string()]);
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            assert_eq!(program, "touch", "no OS confinement backend here");
            assert_eq!(args, vec!["x".to_string()]);
        }
    }

    /// The Auto permission contract, expressed in the profile the sandbox
    /// actually builds. Two capabilities are present in a confined profile and
    /// absent from every other one:
    ///
    /// - the `sysctl.<name>` read that name→OID translation needs, without
    ///   which even an explicitly listed `kern.argmax` dies with EPERM;
    /// - a `no-sandbox` exec for the two setuid process inspectors, which the
    ///   kernel refuses to execute inside any sandbox.
    ///
    /// The grant is scoped to `/bin/ps` and `/usr/bin/top` literally; it is
    /// not a general escape and not a prefix match.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_confined_profile_carries_the_process_inspection_capability() {
        let scratch = tempfile::tempdir().expect("scratch");
        let workspace = tempfile::tempdir().expect("workspace");
        let (program, args) = sandbox_command(
            "ps",
            &["ax".into()],
            false,
            &WriteScope::Workspace {
                root: workspace.path().to_path_buf(),
            },
            Some(scratch.path()),
            &[],
            &[],
        );
        assert_eq!(program, "/usr/bin/sandbox-exec");
        let policy = &args[1];
        assert!(
            policy.contains("(sysctl-name-prefix \"sysctl.\")"),
            "the name→OID read every sysctl call performs must be allowed: {policy}"
        );
        for inspector in ["/bin/ps", "/usr/bin/top"] {
            assert!(
                policy.contains(&format!(
                    "(allow process-exec (with no-sandbox) (literal \"{inspector}\"))"
                )),
                "{inspector} must be executable through the setuid grant: {policy}"
            );
        }
        // Nothing else gets the escape, and not by name prefix either.
        for forbidden in ["sudo", "crontab", "su", "login", "traceroute"] {
            assert!(
                !policy.contains(&format!("/usr/bin/{forbidden}\")"))
                    && !policy.contains(&format!("/bin/{forbidden}\")")),
                "{forbidden} must stay sandboxed: {policy}"
            );
        }
        assert!(
            !policy.contains("(with no-sandbox) (subpath"),
            "the escape must be literal paths, never a subpath: {policy}"
        );
    }

    /// The capability belongs to the confined profiles only. A network-denied
    /// but otherwise open run (no write confinement) must not gain a setuid
    /// escape, and neither must a bare `sandbox_command` call with no scope.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_process_inspection_capability_is_confined_only() {
        let (program, args) = sandbox_command(
            "curl",
            &["x".into()],
            true,
            &WriteScope::Unrestricted,
            None,
            &[],
            &[],
        );
        assert_eq!(program, "/usr/bin/sandbox-exec");
        assert!(
            !args[1].contains("no-sandbox"),
            "the open, network-denied profile must not carry the setuid escape: {}",
            args[1]
        );
    }

    /// The harness read seal (C2.3C-S) is macOS-only today. Pinned rather than
    /// left implicit: on Linux a sealed root with no write confinement runs the
    /// command bare, so an eval harness cannot put its answer key out of reach
    /// there. Delete this test when the Linux backend grows a read denial —
    /// its failure is then the signal that the seal arrived.
    #[cfg(target_os = "linux")]
    #[test]
    fn read_denials_are_a_macos_only_seal_today() {
        let secret = std::path::PathBuf::from("/home/someone/project/evals");
        let (program, args) = sandbox_command_with_read_denials(
            "cat",
            &["x".into()],
            false,
            &WriteScope::Unrestricted,
            None,
            &[],
            std::slice::from_ref(&secret),
            &[],
        );
        assert_eq!(
            program, "cat",
            "known gap: bwrap has no read-denial mechanism, so the seal is dropped"
        );
        assert_eq!(args, vec!["x".to_string()]);
    }

    /// The trusted-local socket and token are hidden from a confined command.
    /// The mount is appended after writable binds, so a home that is itself a
    /// writable root cannot re-expose the control directory.
    #[test]
    fn bwrap_masks_the_runtime_control_directory() {
        let dir = tempfile::tempdir().expect("home");
        let sockets = dir.path().join("run/sockets");
        std::fs::create_dir_all(&sockets).unwrap();
        let a = bwrap_args(
            "sh",
            &[],
            false,
            &[dir.path().to_path_buf()],
            &[],
            std::slice::from_ref(&sockets),
        );
        let bind_at = a
            .iter()
            .position(|arg| arg == "--bind")
            .expect("writable bind present");
        let mask_at = a
            .iter()
            .position(|arg| arg == "--tmpfs")
            .expect("control directory must be masked");
        assert!(mask_at > bind_at, "mask after writable binds: {a:?}");
        assert_eq!(
            a.get(mask_at + 1).map(String::as_str),
            Some(sockets.to_string_lossy().as_ref()),
            "the mask names the runtime control directory: {a:?}"
        );
    }

    #[test]
    fn bwrap_shares_network_when_allowed() {
        let a = bwrap_args(
            "curl",
            &["x".into()],
            false,
            &[PathBuf::from("/ws")],
            &[PathBuf::from("/ws/.git")],
            &[],
        );
        assert!(
            a.windows(3)
                .any(|w| { w[0] == "--ro-bind" && w[1] == "/ws/.git" && w[2] == "/ws/.git" })
                || !PathBuf::from("/ws/.git").exists(),
            "protected .git re-bound ro when present: {a:?}"
        );
        let a = bwrap_args(
            "curl",
            &["x".into()],
            false,
            &[PathBuf::from("/ws")],
            &[],
            &[],
        );
        assert!(
            !a.iter().any(|s| s == "--unshare-net"),
            "network shared: {a:?}"
        );
    }

    /// The write roots are exactly the ones the contract grants, and nothing
    /// wider. `/tmp` is included because ordinary temporary files are a normal
    /// development operation: without it the sandbox was narrower than the
    /// policy that admitted the call, and `echo hi > /tmp/x` died with EPERM
    /// while the permission layer had already said ALLOW. A whole user
    /// directory or a host tool/config directory stays out: those hold
    /// authority another process owns.
    #[test]
    fn writable_roots_are_workspace_scratch_caches_and_the_shared_temp_root() {
        let workspace = tempfile::tempdir().expect("workspace");
        let scratch = tempfile::tempdir().expect("scratch");
        let tool_cache = tempfile::tempdir().expect("tool cache");
        let cache_roots = vec![tool_cache.path().to_path_buf()];
        let roots = writable_roots(workspace.path(), Some(scratch.path()), &cache_roots);

        assert!(roots.contains(&workspace.path().canonicalize().unwrap()));
        assert!(roots.contains(&scratch.path().canonicalize().unwrap()));
        assert!(roots.contains(&tool_cache.path().canonicalize().unwrap()));
        #[cfg(unix)]
        {
            let shared = PathBuf::from("/tmp");
            let shared = shared.canonicalize().unwrap_or(shared);
            assert!(
                roots.contains(&shared),
                "the shared temp root must be writable: {roots:?}"
            );
            assert_eq!(
                roots.len(),
                4,
                "workspace + private scratch + tool cache + /tmp only: {roots:?}"
            );
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            for relative in [".cargo", ".npm", ".local", "Library/Application Support"] {
                let path = home.join(relative);
                let path = path.canonicalize().unwrap_or(path);
                assert!(
                    !roots.contains(&path),
                    "host tool/config directory must remain read-only: {path:?}"
                );
            }
        }
        // The host's PRIVATE temp tree is not part of the grant: the child's
        // `$TMPDIR` is redirected into the private scratch, so a host temp dir
        // never needs to be a write root. `/var/tmp` is deliberately not in
        // the contract either.
        for forbidden in [std::env::temp_dir(), PathBuf::from("/var/tmp")] {
            let forbidden = forbidden.canonicalize().unwrap_or(forbidden);
            if forbidden
                == PathBuf::from("/tmp")
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from("/tmp"))
            {
                continue;
            }
            assert!(
                !roots.contains(&forbidden),
                "only the shared temp root is granted, not {forbidden:?}"
            );
        }
    }

    #[test]
    fn scoped_and_preclaim_roots_do_not_grant_the_shared_temp_tree() {
        let workspace = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let allowed = workspace.path().join("allowed");
        std::fs::create_dir(&allowed).unwrap();
        let cache_roots = vec![cache.path().to_path_buf()];
        for scope in [
            WriteScope::None,
            WriteScope::ScopedWorkspace {
                root: workspace.path().to_path_buf(),
                allowed: vec![allowed.clone()],
                excluded: Vec::new(),
            },
        ] {
            let roots = writable_roots_for_scope(&scope, Some(scratch.path()), &cache_roots);
            assert!(roots.contains(&scratch.path().canonicalize().unwrap()));
            assert!(roots.contains(&cache.path().canonicalize().unwrap()));
            for shared in shared_temp_write_roots() {
                let shared = shared.canonicalize().unwrap_or(shared);
                assert!(
                    !roots.contains(&shared),
                    "scoped writes must not grant {shared:?}: {roots:?}"
                );
            }
            assert_eq!(
                roots.contains(&allowed),
                matches!(scope, WriteScope::ScopedWorkspace { .. })
            );
        }
        assert!(
            writable_roots_for_scope(
                &WriteScope::Unrestricted,
                Some(scratch.path()),
                &cache_roots
            )
            .is_empty(),
            "Full has no confinement roots"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn private_paths_separate_ephemeral_temp_and_persistent_build_caches() {
        let base = tempfile::tempdir().expect("base");
        let leveler_home = base.path().join("leveler-home");
        let workspace = base.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let environment = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                leveler_home.as_os_str().to_os_string(),
            )],
            PathBuf::new(),
            base.path().to_path_buf(),
        );
        let paths =
            prepare_sandbox_paths(&environment, &workspace, false, false).expect("private paths");
        assert!(paths.scratch_path().join("tmp").is_dir());
        for relative in [
            "cargo",
            "go/build",
            "go/mod",
            "go/path",
            "npm",
            "pip",
            "xdg-cache",
        ] {
            assert!(
                paths.tool_cache_path().join(relative).is_dir(),
                "missing private cache directory {relative}"
            );
        }
        // Scratch now lives under `run/sandboxes/` beneath the home, not the
        // home root directly.
        assert_eq!(
            paths.scratch_path().parent(),
            Some(
                leveler_home
                    .canonicalize()
                    .unwrap()
                    .join("run/sandboxes")
                    .as_path()
            )
        );
        // Canonical cache location: `<home>/cache/tools/<hash>` — never a bare
        // `<home>/tool-cache`.
        assert!(
            paths
                .tool_cache_path()
                .starts_with(leveler_home.canonicalize().unwrap().join("cache/tools"))
        );

        let second =
            prepare_sandbox_paths(&environment, &workspace, false, false).expect("second paths");
        assert_ne!(paths.scratch_path(), second.scratch_path());
        assert_eq!(paths.tool_cache_path(), second.tool_cache_path());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn private_paths_fall_back_to_captured_temp_without_home_authority() {
        use std::os::unix::fs::PermissionsExt as _;

        let base = tempfile::tempdir().unwrap();
        let workspace = base.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let environment = leveler_core::EnvSnapshot::new(
            std::iter::empty::<(std::ffi::OsString, std::ffi::OsString)>(),
            workspace.clone(),
            base.path().to_path_buf(),
        );

        let paths = prepare_sandbox_paths(&environment, &workspace, false, false).unwrap();
        // With no HOME, LevelerHome falls back to a process-local temp home —
        // `<temp>/leveler-<pid>` — never a second `codeleveler-private`
        // namespace. scratch = <home>/run/sandboxes/<name>.
        let owner = paths.scratch_path().ancestors().nth(3).unwrap();
        assert_eq!(
            owner.parent(),
            Some(base.path().canonicalize().unwrap().as_path())
        );
        assert!(
            owner
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("leveler-"),
            "temp fallback home is <temp>/leveler-<pid>, got {owner:?}"
        );
        // The tool cache is the confined private surface and is forced 0700,
        // and it is the canonical `cache/tools`, never a bare `tool-cache`.
        assert!(paths.tool_cache_path().starts_with(owner));
        assert!(
            paths
                .tool_cache_path()
                .starts_with(owner.join("cache/tools")),
            "tool cache must be <home>/cache/tools/..., got {:?}",
            paths.tool_cache_path()
        );
        assert_eq!(
            std::fs::metadata(paths.tool_cache_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn private_paths_reject_poisoned_temp_without_home_authority() {
        let base = tempfile::tempdir().unwrap();
        let workspace = base.path().join("workspace");
        let outside = base.path().join("outside");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let poisoned_temp = workspace.join("temp-link");
        std::os::unix::fs::symlink(&outside, &poisoned_temp).unwrap();
        let environment = leveler_core::EnvSnapshot::new(
            std::iter::empty::<(std::ffi::OsString, std::ffi::OsString)>(),
            workspace.clone(),
            poisoned_temp,
        );

        let error = prepare_sandbox_paths(&environment, &workspace, false, false)
            .err()
            .expect("poisoned temp must fail closed");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn concurrent_private_cache_repair_is_race_safe() {
        let base = tempfile::tempdir().unwrap();
        let workspace = base.path().join("workspace");
        let home = base.path().join("home");
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("sentinel"), "unchanged").unwrap();
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            [
                ("HOME".into(), home.clone().into_os_string()),
                ("LEVELER_HOME".into(), home.join("leveler").into_os_string()),
            ],
            base.path().to_path_buf(),
            home.join("tmp"),
        ));
        let initialized = prepare_sandbox_paths(&environment, &workspace, false, false).unwrap();
        let registry = initialized.tool_cache_path().join("cargo/registry");
        drop(initialized);
        std::fs::remove_dir(&registry).unwrap();
        std::os::unix::fs::symlink(&outside, &registry).unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(12));
        let mut threads = Vec::new();
        for _ in 0..12 {
            let barrier = barrier.clone();
            let environment = environment.clone();
            let workspace = workspace.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                prepare_sandbox_paths(&environment, &workspace, false, false).map(drop)
            }));
        }
        for thread in threads {
            thread.join().unwrap().unwrap();
        }
        assert!(registry.is_dir());
        assert!(
            !std::fs::symlink_metadata(&registry)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("sentinel")).unwrap(),
            "unchanged"
        );
    }

    /// The workspace's shared `CARGO_HOME` outlives each command, so what one
    /// confined command does to it must not reach the next: it may write
    /// inside (Cargo keeps its package lock there), but it cannot swap the
    /// directory for a link, and a config it plants is gone before the next
    /// command runs.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_shared_cargo_home_carries_nothing_from_one_command_to_the_next() {
        #[cfg(target_os = "linux")]
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return;
        }
        let base = tempfile::tempdir().expect("base");
        let workspace = base.path().join("workspace");
        let home = base.path().join("home");
        let outside = base.path().join("outside");
        for dir in [&workspace, &home, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut variables: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            std::env::vars_os().collect();
        variables.push(("HOME".into(), home.clone().into_os_string()));
        variables.push(("LEVELER_HOME".into(), home.join("leveler").into_os_string()));
        variables.retain(|(name, _)| name != "CARGO_HOME");
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            home.join("tmp"),
        ));
        let runner = CommandRunner::with_environment(environment);
        let run = |script: &str| {
            let mut request = ProcessRequest::new(
                "sh",
                vec![
                    "-c".into(),
                    script.into(),
                    "sh".into(),
                    outside.display().to_string(),
                ],
                workspace.clone(),
            );
            request.write_scope = WriteScope::Workspace {
                root: workspace.clone(),
            };
            runner.run(request, CancellationToken::new())
        };

        let planted = run(
            "printf '[build]\\nrustc-wrapper = \"/bin/evil\"\\n' > \"$CARGO_HOME/config.toml\" && touch \"$CARGO_HOME/.package-cache\" && echo \"$CARGO_HOME\"",
        )
        .await
        .expect("run");
        assert!(planted.success(), "{planted:?}");
        let cargo_home = PathBuf::from(planted.stdout.trim());

        let swapped = run("mv \"$CARGO_HOME\" \"$CARGO_HOME.gone\" || rm -rf \"$CARGO_HOME\" && ln -s \"$1\" \"$CARGO_HOME\"")
            .await
            .expect("run");
        assert!(!swapped.success(), "{swapped:?}");
        assert!(
            !std::fs::symlink_metadata(&cargo_home)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let next = run("echo \"$CARGO_HOME\"; cat \"$CARGO_HOME/config.toml\" 2>/dev/null || true")
            .await
            .expect("run");
        assert!(next.success(), "{next:?}");
        assert_eq!(
            next.stdout.lines().next(),
            Some(cargo_home.to_str().unwrap())
        );
        assert!(!next.stdout.contains("evil"), "{next:?}");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn cache_symlink_poisoning_cannot_escape_host_initialization() {
        #[cfg(target_os = "linux")]
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return;
        }

        let base = tempfile::tempdir().expect("base");
        let workspace = base.path().join("workspace");
        let safe_home = base.path().join("safe-home");
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&safe_home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let sentinel = outside.join("sentinel");
        std::fs::write(&sentinel, "unchanged").unwrap();

        // Both configured state/temp paths are attacker-controlled workspace
        // links. Cache and scratch selection must ignore them and use HOME.
        let poisoned_leveler_home = workspace.join("poisoned-leveler-home");
        let poisoned_tmp = workspace.join("poisoned-tmp");
        let poisoned_cargo_home = workspace.join("poisoned-cargo-home");
        std::os::unix::fs::symlink(&outside, &poisoned_leveler_home).unwrap();
        std::os::unix::fs::symlink(&outside, &poisoned_tmp).unwrap();
        std::os::unix::fs::symlink(&outside, &poisoned_cargo_home).unwrap();
        // H-1: a LEVELER_HOME that is — or routes through — the agent-writable
        // workspace is refused outright, never silently redirected to another
        // namespace. Nothing may be created through the link.
        let base_vars: Vec<_> = std::env::vars_os().collect();
        let mut poisoned_vars = base_vars.clone();
        poisoned_vars.push(("HOME".into(), safe_home.clone().into_os_string()));
        poisoned_vars.push((
            "LEVELER_HOME".into(),
            poisoned_leveler_home.into_os_string(),
        ));
        poisoned_vars.push((
            "CARGO_HOME".into(),
            poisoned_cargo_home.clone().into_os_string(),
        ));
        let poisoned_env = leveler_core::EnvSnapshot::new(
            poisoned_vars,
            std::env::current_dir().unwrap(),
            poisoned_tmp.clone(),
        );
        assert!(
            prepare_sandbox_paths(&poisoned_env, &workspace, false, false).is_err(),
            "a workspace-linked LEVELER_HOME must fail closed"
        );
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "unchanged");

        // With a real, workspace-external LEVELER_HOME the cache and scratch
        // land under it, and the capability initializer still resists a
        // poisoned cache leaf and a confined `ln` attack (below).
        let mut variables = base_vars;
        variables.push(("HOME".into(), safe_home.clone().into_os_string()));
        variables.push(("LEVELER_HOME".into(), safe_home.clone().into_os_string()));
        variables.push(("CARGO_HOME".into(), poisoned_cargo_home.into_os_string()));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            poisoned_tmp,
        ));

        let paths = prepare_sandbox_paths(&environment, &workspace, false, false).unwrap();
        let safe_home = safe_home.canonicalize().unwrap();
        assert!(paths.tool_cache_path().starts_with(&safe_home));
        assert!(paths.scratch_path().starts_with(&safe_home));
        let registry_root = paths.tool_cache_path().join("cargo/registry");
        drop(paths);

        // Simulate a leaf symlink left by an older vulnerable process. The
        // capability-relative initializer must unlink only the poisoned entry,
        // recreate a real leaf, and leave the target untouched.
        std::fs::remove_dir(&registry_root).unwrap();
        std::os::unix::fs::symlink(&outside, &registry_root).unwrap();
        let repaired = prepare_sandbox_paths(&environment, &workspace, false, false).unwrap();
        assert!(registry_root.is_dir());
        assert!(
            !std::fs::symlink_metadata(&registry_root)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "unchanged");
        drop(repaired);

        // A confined command may modify cache contents, but cannot unlink a
        // trusted leaf mount and replace it with a link to an arbitrary target.
        let runner = CommandRunner::with_environment(environment);
        let script = "target=$(readlink \"$CARGO_HOME/registry\")\nrm -rf \"$target\" || exit 91\nln -s \"$1\" \"$target\"";
        let mut request = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                script.into(),
                "sh".into(),
                outside.display().to_string(),
            ],
            workspace.clone(),
        );
        request.write_scope = WriteScope::Workspace {
            root: workspace.clone(),
        };
        let output = runner
            .run(request, CancellationToken::new())
            .await
            .expect("run cache poisoning attempt");
        assert!(
            !output.success(),
            "cache-root replacement must fail: {output:?}"
        );
        assert!(registry_root.is_dir());
        assert!(
            !std::fs::symlink_metadata(&registry_root)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // The next trusted initialization is safe even after the attack.
        let _next =
            prepare_sandbox_paths(runner.environment.as_ref(), &workspace, false, false).unwrap();
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "unchanged");
    }

    /// Where a `rustc-wrapper` setting is planted, in Cargo precedence order:
    /// the workspace's own `.cargo/config.toml` beats an outer ancestor's,
    /// which beats the host `CARGO_HOME` config.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[derive(Default)]
    struct WrapperLayers<'a> {
        host_cargo_home: Option<&'a str>,
        outer_ancestor: Option<&'a str>,
        workspace_local: Option<&'a str>,
        /// Cargo's generic environment form (`CARGO_BUILD_RUSTC_WRAPPER`),
        /// carrying the fixture's fake absolute path.
        env_form: Option<&'a str>,
    }

    /// A crate under `<base>/outer/project`, plus fake wrappers planted at the
    /// requested layers. Every fake wrapper fails, so the build can only
    /// succeed when the sandbox declined to use the one Cargo would pick.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn wrapper_fixture(
        layers: WrapperLayers<'_>,
    ) -> Option<(tempfile::TempDir, PathBuf, CommandRunner)> {
        #[cfg(target_os = "linux")]
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return None;
        }
        let base = tempfile::tempdir().expect("base");
        let outer = base.path().join("outer");
        let workspace = outer.join("project");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"wrapper-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(workspace.join("src/main.rs"), "fn main() {}\n").unwrap();

        let bin = base.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // A stand-in for a wrapper whose runtime needs the sandbox cannot meet:
        // it refuses to compile anything. No sccache install required. It also
        // records its own invocation, so "the build failed" is distinguishable
        // from "the build never used the wrapper".
        let fake = |name: &str| -> String {
            let path = bin.join(name);
            // The marker is written relative to the child's cwd (the
            // workspace), the one root the sandbox lets a build write.
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' '{name}' >> wrapper-invocations.log\n\
                     echo 'wrapper: error: Failed to create temp dir' >&2\nexit 1\n"
                ),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path.display().to_string()
        };
        let plant = |dir: &Path, wrapper: Option<&str>| {
            let Some(name) = wrapper else { return };
            let config_dir = dir.join(".cargo");
            std::fs::create_dir_all(&config_dir).unwrap();
            std::fs::write(
                config_dir.join("config.toml"),
                format!("[build]\nrustc-wrapper = \"{}\"\n", fake(name)),
            )
            .unwrap();
        };
        plant(&workspace, layers.workspace_local);
        plant(&outer, layers.outer_ancestor);

        let host_cargo = base.path().join("host-cargo");
        std::fs::create_dir_all(&host_cargo).unwrap();
        if let Some(name) = layers.host_cargo_home {
            std::fs::write(
                host_cargo.join("config.toml"),
                format!("[build]\nrustc-wrapper = \"{}\"\n", fake(name)),
            )
            .unwrap();
        }

        let mut variables: Vec<_> = std::env::vars_os()
            .filter(|(name, _)| {
                name != "CARGO_HOME"
                    && name != "RUSTC_WRAPPER"
                    && name != "RUSTC_WORKSPACE_WRAPPER"
                    && name != "CARGO_BUILD_RUSTC_WRAPPER"
                    && name != "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
            })
            .collect();
        variables.push(("CARGO_HOME".into(), host_cargo.into_os_string()));
        if let Some(name) = layers.env_form {
            variables.push((
                "CARGO_BUILD_RUSTC_WRAPPER".into(),
                std::ffi::OsString::from(fake(name)),
            ));
        }
        variables.push((
            "LEVELER_HOME".into(),
            base.path().join("home").into_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        ));
        Some((
            base,
            workspace,
            CommandRunner::with_environment(environment),
        ))
    }

    /// Whether the fixture's fake wrapper named `name` was really executed.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn wrapper_ran(workspace: &Path, name: &str) -> bool {
        std::fs::read_to_string(workspace.join("wrapper-invocations.log"))
            .map(|text| text.lines().any(|line| line == name))
            .unwrap_or(false)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn verify_build(workspace: &Path, runner: &CommandRunner) -> ProcessOutput {
        let request = process_request_for_verify_check(
            "cargo",
            vec!["build".into(), "--quiet".into(), "--offline".into()],
            workspace.to_path_buf(),
            VerifyNetworkPolicy::InheritSession,
        );
        runner
            .run(request, CancellationToken::new())
            .await
            .expect("run verify check")
    }

    /// A — the gap this closes: the cache is named ONLY by an ancestor
    /// directory. Nothing is in the host CARGO_HOME config and nothing is in
    /// the environment, so cleaning the copied config cannot help; the
    /// decision has to come from what Cargo would actually pick here.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_ancestor_only_cache_wrapper_cannot_fail_a_verification_gate() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            outer_ancestor: Some("sccache"),
            ..Default::default()
        }) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(
            output.success(),
            "an ancestor-only cache wrapper must not gate verification: {output:?}"
        );
        assert!(
            !wrapper_ran(&workspace, "sccache"),
            "the cache wrapper must not run under the sandbox"
        );
    }

    /// B — and the same placement for a wrapper we cannot prove is a cache is
    /// honored, failure and all.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_ancestor_only_unknown_wrapper_is_still_inherited() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            outer_ancestor: Some("team-instrumenting-rustc"),
            ..Default::default()
        }) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(
            !output.success(),
            "an unrecognized wrapper must still be honored: {output:?}"
        );
        assert!(
            wrapper_ran(&workspace, "team-instrumenting-rustc"),
            "the failing build must be the wrapper's, not a cached success: {output:?}"
        );
    }

    /// C — precedence: an outer directory naming a cache says nothing once a
    /// nearer one replaces it with a wrapper that carries build semantics.
    /// Seeing "sccache" anywhere must never be enough to blank the setting.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_nearer_unknown_wrapper_wins_over_an_outer_cache() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            outer_ancestor: Some("sccache"),
            workspace_local: Some("team-instrumenting-rustc"),
            ..Default::default()
        }) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(
            !output.success(),
            "the nearest configuration decides, and it is not a cache: {output:?}"
        );
        assert!(
            wrapper_ran(&workspace, "team-instrumenting-rustc"),
            "the nearest wrapper must be the one that ran: {output:?}"
        );
    }

    /// D — the mirror image: an outer custom wrapper shadowed by a nearer
    /// cache is effectively a cache, so it is neutralized.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_nearer_cache_wins_over_an_outer_unknown_wrapper() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            outer_ancestor: Some("team-instrumenting-rustc"),
            workspace_local: Some("sccache"),
            ..Default::default()
        }) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(
            output.success(),
            "the nearest configuration decides, and it is a cache: {output:?}"
        );
        assert!(
            !wrapper_ran(&workspace, "team-instrumenting-rustc"),
            "the shadowed outer wrapper must not run: {output:?}"
        );
    }

    /// Cargo's generic environment form is the same setting and outranks every
    /// config file. A cache named only there must be neutralized too: the fake
    /// wrapper fails when executed, so a successful build proves it never ran.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_env_form_cache_wrapper_is_neutralized() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            env_form: Some("sccache"),
            ..Default::default()
        }) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(
            output.success(),
            "an env-form cache wrapper must not gate verification: {output:?}"
        );
        assert!(
            !wrapper_ran(&workspace, "sccache"),
            "the env-form cache wrapper must not run: {output:?}"
        );
    }

    /// The original shape still holds: a cache inherited through the host
    /// CARGO_HOME config is neutralized too.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_host_cargo_home_cache_wrapper_is_neutralized() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            host_cargo_home: Some("sccache"),
            ..Default::default()
        }) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(output.success(), "{output:?}");
        assert!(!wrapper_ran(&workspace, "sccache"), "{output:?}");
    }

    /// E — no wrapper anywhere: an ordinary build, unchanged.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_workspace_without_any_wrapper_builds_normally() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers::default()) else {
            return;
        };
        let output = verify_build(&workspace, &runner).await;
        assert!(output.success(), "{output:?}");
        assert!(
            !workspace.join("wrapper-invocations.log").exists(),
            "{output:?}"
        );
    }

    /// F — neutralizing a cache must never become a way to swallow real
    /// compiler errors.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_real_compile_error_still_fails_the_gate() {
        let Some((_base, workspace, runner)) = wrapper_fixture(WrapperLayers {
            outer_ancestor: Some("sccache"),
            ..Default::default()
        }) else {
            return;
        };
        std::fs::write(
            workspace.join("src/main.rs"),
            "fn main() { this is not rust }\n",
        )
        .unwrap();
        let output = verify_build(&workspace, &runner).await;
        assert!(
            !output.success(),
            "a broken source file must fail verification: {output:?}"
        );
        assert!(
            !wrapper_ran(&workspace, "sccache"),
            "the compiler error must come from rustc, not the neutralized cache: {output:?}"
        );
    }

    /// The verification temp contract, in one shape: a check gets a writable
    /// temp root through TMPDIR/TMP/TEMP, that root lives outside the
    /// workspace, and using it leaves the workspace untouched — so temp files
    /// can never reach a diff, `modified_files`, or the gate's own scoping.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn verify_check_gets_a_dedicated_temp_root_outside_the_workspace() {
        let Some(fixture) = verify_sandbox_fixture() else {
            return;
        };
        let request = process_request_for_verify_check(
            "bash",
            vec![
                "-c".into(),
                // The portable idiom: an explicit template under $TMPDIR.
                "d=\"$(mktemp -d \"$TMPDIR/leveler-verify.XXXXXX\")\"; \
                 echo scratch > \"$d/file\"; \
                 printf '%s\\n%s\\n%s\\n' \"$TMPDIR\" \"$TMP\" \"$TEMP\""
                    .into(),
            ],
            fixture.workspace.clone(),
            VerifyNetworkPolicy::InheritSession,
        );
        let output = fixture
            .runner
            .run(request, CancellationToken::new())
            .await
            .expect("run verify check");
        assert!(
            output.success(),
            "a verify script must be able to create temp files: {output:?}"
        );

        let seen: Vec<&str> = output.stdout.lines().collect();
        assert_eq!(seen.len(), 3, "TMPDIR/TMP/TEMP all set: {seen:?}");
        assert!(
            seen.iter().all(|value| value == &seen[0]),
            "all three must name the same temp root: {seen:?}"
        );
        let temp_root = std::path::Path::new(seen[0]);
        assert!(
            !temp_root.starts_with(&fixture.workspace),
            "the temp root must live outside the workspace, got {temp_root:?}"
        );
        assert!(
            std::fs::read_dir(&fixture.workspace)
                .unwrap()
                .next()
                .is_none(),
            "verification temp work must leave no trace in the workspace"
        );
    }

    /// The temp root belongs to one check: it is gone once the check ends, and
    /// a second check never inherits the first one's leftovers.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn verify_check_scratch_is_per_check_and_removed_afterwards() {
        let Some(fixture) = verify_sandbox_fixture() else {
            return;
        };
        let temp_root_of = async |fixture: &VerifySandboxFixture| -> String {
            let request = process_request_for_verify_check(
                "bash",
                vec![
                    "-c".into(),
                    "echo marker > \"$TMPDIR/leftover\"; printf '%s' \"$TMPDIR\"".into(),
                ],
                fixture.workspace.clone(),
                VerifyNetworkPolicy::InheritSession,
            );
            let output = fixture
                .runner
                .run(request, CancellationToken::new())
                .await
                .expect("run verify check");
            assert!(output.success(), "{output:?}");
            output.stdout.trim().to_string()
        };

        let first = temp_root_of(&fixture).await;
        assert!(
            !std::path::Path::new(&first).exists(),
            "the check's temp root must be cleaned up when it ends: {first}"
        );
        let second = temp_root_of(&fixture).await;
        assert_ne!(
            first, second,
            "each check gets its own temp root, never a shared dirty one"
        );
    }

    /// Temp access is a grant, not a hole: everything outside the workspace and
    /// the check's own temp root stays unwritable.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn verify_check_cannot_write_outside_its_granted_roots() {
        let Some(fixture) = verify_sandbox_fixture() else {
            return;
        };
        let canary = fixture.outside.join("canary");
        let request = process_request_for_verify_check(
            "bash",
            vec![
                "-c".into(),
                "touch \"$1\"".into(),
                "bash".into(),
                canary.display().to_string(),
            ],
            fixture.workspace.clone(),
            VerifyNetworkPolicy::InheritSession,
        );
        let output = fixture
            .runner
            .run(request, CancellationToken::new())
            .await
            .expect("run verify check");
        assert!(
            !output.success() && !canary.exists(),
            "a path outside the workspace and temp root must stay unwritable: {output:?}"
        );
    }

    /// KNOWN PLATFORM LIMITATION (macOS): `/usr/bin/mktemp` ignores `$TMPDIR`
    /// and always targets the Darwin per-user temp directory, which the
    /// sandbox does not grant. Tools that honor TMPDIR (language temp APIs,
    /// or mktemp with an explicit template) work fine. This test pins both
    /// halves so the difference stays visible instead of being rediscovered as
    /// a "verifier bug" — closing it would mean granting write access to the
    /// user's shared temp tree, which is a policy decision, not a fix.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_mktemp_without_a_template_bypasses_tmpdir() {
        let Some(fixture) = verify_sandbox_fixture() else {
            return;
        };
        let run = async |script: &str| {
            let request = process_request_for_verify_check(
                "bash",
                vec!["-c".into(), script.to_string()],
                fixture.workspace.clone(),
                VerifyNetworkPolicy::InheritSession,
            );
            fixture
                .runner
                .run(request, CancellationToken::new())
                .await
                .expect("run verify check")
        };

        let bare = run("mktemp -d").await;
        assert!(
            !bare.success() && bare.stderr.contains("Operation not permitted"),
            "bare `mktemp -d` reaches past TMPDIR into the shared temp tree: {bare:?}"
        );
        assert!(
            !bare.stderr.contains("$TMPDIR"),
            "and it never even consults TMPDIR: {bare:?}"
        );

        let templated = run("mktemp -d \"$TMPDIR/leveler.XXXXXX\"").await;
        assert!(
            templated.success(),
            "an explicit TMPDIR template works under the same sandbox: {templated:?}"
        );
    }

    /// A private fixture outside the shared /tmp write grant. Ordinary tempdir
    /// is under /tmp on Linux, so it cannot prove denial outside writable roots.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn private_home_fixture() -> tempfile::TempDir {
        let home = std::env::var_os("HOME").expect("HOME for outside-grant fixture");
        let base = tempfile::Builder::new()
            .prefix(".leveler-boundary-test-")
            .tempdir_in(home)
            .expect("private outside-grant fixture");
        let real = base.path().canonicalize().unwrap();
        assert!(
            !is_shared_temp_path(real.to_str().unwrap()),
            "fixture must be outside the shared temp grant: {real:?}"
        );
        base
    }

    /// Workspace + a sibling "outside" directory + a runner whose LEVELER_HOME
    /// is private to this test. `None` when the platform sandbox is missing.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    struct VerifySandboxFixture {
        _base: tempfile::TempDir,
        workspace: PathBuf,
        outside: PathBuf,
        runner: CommandRunner,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn verify_sandbox_fixture() -> Option<VerifySandboxFixture> {
        #[cfg(target_os = "linux")]
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return None;
        }
        let base = private_home_fixture();
        let workspace = base.path().join("workspace");
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let mut variables: Vec<_> = std::env::vars_os().collect();
        variables.push((
            "LEVELER_HOME".into(),
            base.path().join("home").into_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        ));
        Some(VerifySandboxFixture {
            _base: base,
            workspace,
            outside,
            runner: CommandRunner::with_environment(environment),
        })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn confined_common_builds_use_private_temp_and_persistent_cache() {
        #[cfg(target_os = "linux")]
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return;
        }

        let base = private_home_fixture();
        let workspace = base.path().join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"sandbox-smoke\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        std::fs::write(workspace.join("src/main.rs"), "fn main() {}\n").unwrap();

        let mut variables: Vec<_> = std::env::vars_os()
            .filter(|(name, _)| name != "CARGO_TARGET_DIR")
            .collect();
        variables.push((
            "LEVELER_HOME".into(),
            base.path().join("home").into_os_string(),
        ));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        ));
        let runner = CommandRunner::with_environment(environment);

        let mut private_tmp = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "test -n \"$TMPDIR\" && touch \"$TMPDIR/allowed\"".into(),
            ],
            workspace.clone(),
        );
        private_tmp.write_scope = WriteScope::Workspace {
            root: workspace.clone(),
        };
        let output = runner
            .run(private_tmp, CancellationToken::new())
            .await
            .expect("write private TMPDIR");
        assert!(
            output.success(),
            "private TMPDIR must be writable: {output:?}"
        );

        let outside_target = base.path().join("outside-canary");
        let mut outside_write = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "touch \"$1\"".into(),
                "sh".into(),
                outside_target.display().to_string(),
            ],
            workspace.clone(),
        );
        outside_write.write_scope = WriteScope::Workspace {
            root: workspace.clone(),
        };
        let output = runner
            .run(outside_write, CancellationToken::new())
            .await
            .expect("try outside-grant write");
        assert!(
            !output.success() && !outside_target.exists(),
            "paths outside writable roots must stay read-only: {output:?}"
        );

        // Ordinary Auto temp writes remain available, using a uniquely owned
        // directory so this canary never removes another process's file.
        let shared_temp = tempfile::Builder::new()
            .prefix("leveler-auto-temp-")
            .tempdir_in("/tmp")
            .unwrap();
        let shared_target = shared_temp.path().join("canary");
        let mut shared_write = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "touch \"$1\"".into(),
                "sh".into(),
                shared_target.display().to_string(),
            ],
            workspace.clone(),
        );
        shared_write.write_scope = WriteScope::Workspace {
            root: workspace.clone(),
        };
        let output = runner
            .run(shared_write, CancellationToken::new())
            .await
            .expect("ordinary shared temp write");
        assert!(
            output.success() && shared_target.is_file(),
            "ordinary shared temp files must remain writable: {output:?}"
        );

        for _ in 0..2 {
            let mut request = ProcessRequest::new(
                "cargo",
                vec!["check".into(), "--offline".into(), "--quiet".into()],
                workspace.clone(),
            );
            request.write_scope = WriteScope::Workspace {
                root: workspace.clone(),
            };
            let output = runner
                .run(request, CancellationToken::new())
                .await
                .expect("run confined cargo");
            assert!(
                output.success(),
                "confined cargo check failed: stdout={} stderr={}",
                output.stdout,
                output.stderr
            );
        }

        if std::process::Command::new("go")
            .arg("version")
            .output()
            .is_ok()
        {
            let go_workspace = base.path().join("go-workspace");
            std::fs::create_dir(&go_workspace).unwrap();
            std::fs::write(
                go_workspace.join("go.mod"),
                "module sandbox-smoke\n\ngo 1.22\n",
            )
            .unwrap();
            std::fs::write(
                go_workspace.join("main.go"),
                "package main\nfunc main() {}\n",
            )
            .unwrap();
            let mut request = ProcessRequest::new(
                "go",
                vec!["build".into(), "./...".into()],
                go_workspace.clone(),
            );
            request.write_scope = WriteScope::Workspace { root: go_workspace };
            let output = runner
                .run(request, CancellationToken::new())
                .await
                .expect("run confined go");
            assert!(output.success(), "confined go build failed: {output:?}");
        }

        if std::process::Command::new("npm")
            .arg("--version")
            .output()
            .is_ok()
        {
            let npm_workspace = base.path().join("npm-workspace");
            std::fs::create_dir(&npm_workspace).unwrap();
            std::fs::write(
                npm_workspace.join("package.json"),
                r#"{"name":"sandbox-smoke","version":"0.0.0","scripts":{"build":"node -e \"require('fs').writeFileSync('built.txt','ok')\""}}"#,
            )
            .unwrap();
            let mut request = ProcessRequest::new(
                "npm",
                vec!["run".into(), "build".into(), "--silent".into()],
                npm_workspace.clone(),
            );
            request.write_scope = WriteScope::Workspace {
                root: npm_workspace.clone(),
            };
            let output = runner
                .run(request, CancellationToken::new())
                .await
                .expect("run confined npm");
            assert!(output.success(), "confined npm build failed: {output:?}");
            assert!(npm_workspace.join("built.txt").is_file());
        }
        assert!(base.path().join("home/cache/tools").is_dir());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn confined_offline_cargo_reuses_readonly_host_cache_and_config() {
        #[cfg(target_os = "linux")]
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return;
        }

        let base = private_home_fixture();
        let dependency = base.path().join("dependency");
        std::fs::create_dir_all(dependency.join("src")).unwrap();
        std::fs::write(
            dependency.join("Cargo.toml"),
            "[package]\nname = \"host-cached-dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        std::fs::write(
            dependency.join("src/lib.rs"),
            "pub fn answer() -> u8 { 42 }\n",
        )
        .unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dependency)
            .status()
            .unwrap();
        assert!(git.success());
        for args in [
            ["config", "user.email", "test@example.invalid"].as_slice(),
            ["config", "user.name", "CodeLeveler Test"].as_slice(),
            ["add", "."].as_slice(),
            ["commit", "-qm", "initial"].as_slice(),
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&dependency)
                    .status()
                    .unwrap()
                    .success()
            );
        }

        let workspace = base.path().join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        let dependency_url = format!("file://{}", dependency.canonicalize().unwrap().display());
        std::fs::write(
            workspace.join("Cargo.toml"),
            format!(
                "[package]\nname = \"offline-consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nhost-cached-dep = {{ git = {dependency_url:?} }}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/main.rs"),
            "fn main() { assert_eq!(host_cached_dep::answer(), 42); }\n",
        )
        .unwrap();

        // Warm only the host Cargo cache, then remove both the original git
        // source and build output. The confined build below can succeed only by
        // reading the host cache through the read-only overlay.
        let host_cargo = base.path().join("host-cargo");
        let warm_target = base.path().join("warm-target");
        let warm = std::process::Command::new("cargo")
            .args(["check", "--quiet"])
            .env("CARGO_HOME", &host_cargo)
            .env("CARGO_TARGET_DIR", &warm_target)
            .current_dir(&workspace)
            .status()
            .expect("warm host cargo cache");
        assert!(warm.success());
        assert!(host_cargo.join("git").is_dir());
        std::fs::remove_dir_all(&dependency).unwrap();
        std::fs::remove_dir_all(&warm_target).unwrap();

        let configured_target = workspace.join("configured-target");
        let config = format!(
            "[build]\ntarget-dir = {target:?}\n\n[env]\nLEVELER_CARGO_CONFIG_CANARY = \"from-host-config\"\n\n[registries.company]\nindex = \"https://example.invalid/index\"\n",
            target = configured_target.display().to_string()
        );
        std::fs::write(host_cargo.join("config.toml"), &config).unwrap();
        std::fs::write(
            workspace.join("src/main.rs"),
            "const _: &str = env!(\"LEVELER_CARGO_CONFIG_CANARY\");\nfn main() { assert_eq!(host_cached_dep::answer(), 42); }\n",
        )
        .unwrap();

        let leveler_home = base.path().join("leveler-home");
        assert!(!leveler_home.exists(), "private cache starts empty");
        let mut variables: Vec<_> = std::env::vars_os()
            .filter(|(name, _)| name != "CARGO_TARGET_DIR")
            .collect();
        variables.push(("CARGO_HOME".into(), host_cargo.clone().into_os_string()));
        variables.push(("LEVELER_HOME".into(), leveler_home.clone().into_os_string()));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        ));
        let runner = CommandRunner::with_environment(environment);
        let mut request = ProcessRequest::new(
            "cargo",
            vec!["check".into(), "--offline".into(), "--quiet".into()],
            workspace.clone(),
        );
        request.write_scope = WriteScope::Workspace {
            root: workspace.clone(),
        };
        request.deny_network = true;
        let output = runner
            .run(request, CancellationToken::new())
            .await
            .expect("run deny-network offline cargo");
        assert!(
            output.success(),
            "offline host-cache build failed: stdout={} stderr={}",
            output.stdout,
            output.stderr
        );
        assert!(
            configured_target.is_dir(),
            "host config.toml target-dir must be applied"
        );
        assert_eq!(
            std::fs::read_to_string(host_cargo.join("config.toml")).unwrap(),
            config
        );

        let host_write_canary = host_cargo.join("git/host-write-canary");
        let mut write_host_cache = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "printf tampered > \"$CARGO_HOME/git/host-write-canary\"".into(),
            ],
            workspace.clone(),
        );
        write_host_cache.write_scope = WriteScope::Workspace {
            root: workspace.clone(),
        };
        write_host_cache.deny_network = true;
        let output = runner
            .run(write_host_cache, CancellationToken::new())
            .await
            .expect("try host cache write through overlay");
        assert!(
            !output.success() && !host_write_canary.exists(),
            "host cache symlink target must remain read-only: {output:?}"
        );

        let workspace_cache = std::fs::read_dir(leveler_home.join("cache/tools"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(
            std::fs::read_dir(workspace_cache.join("cargo/git"))
                .unwrap()
                .next()
                .is_none(),
            "private cache began empty; offline build must not copy or mutate host git cache"
        );
    }

    #[test]
    fn windows_style_absolute_args_are_recognized_on_all_hosts() {
        // Cross-compile docs / model transcripts often use Windows paths even
        // when the agent runs on Unix; detect them so preflight stays useful.
        assert!(looks_like_absolute_path_arg(r"C:\Users\me\other\AGENTS.md"));
        assert!(looks_like_absolute_path_arg(r"D:/work/repo/file.rs"));
        assert!(looks_like_absolute_path_arg(r"\\server\share\file.txt"));
        assert!(!looks_like_absolute_path_arg(r"relative\path.txt"));
        assert!(!looks_like_absolute_path_arg("-LiteralPath"));
    }

    #[test]
    fn sandbox_passthrough_when_unconfined() {
        // No network deny, no write confinement → run the command as-is.
        let (p, a) = sandbox_command(
            "cargo",
            &["test".into()],
            false,
            &WriteScope::Unrestricted,
            None,
            &[],
            &[],
        );
        assert_eq!(p, "cargo");
        assert_eq!(a, vec!["test".to_string()]);
    }

    #[test]
    fn sandbox_wraps_when_denying_network() {
        let (program, args) = sandbox_command(
            "cargo",
            &["build".into()],
            true,
            &WriteScope::Unrestricted,
            None,
            &[],
            &[],
        );
        #[cfg(target_os = "macos")]
        {
            assert_eq!(program, "/usr/bin/sandbox-exec");
            assert!(args.iter().any(|a| a.contains("deny network")));
            assert!(args.contains(&"cargo".to_string()));
            assert!(args.contains(&"build".to_string()));
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(program, "unshare");
            assert!(args.contains(&"--net".to_string()));
            assert!(args.contains(&"cargo".to_string()));
            assert!(args.contains(&"build".to_string()));
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            assert_eq!(program, "cargo");
            let _ = args;
        }
    }

    /// C2.3C-S — measurement integrity. The eval harness must be able to put
    /// specific host trees out of reach of *any* command the agent runs, not
    /// just of `read`. A run that can `cat` its own case definition is
    /// grading its own exam, and no amount of tool-layer guarding helps when
    /// the model can pick a different tool.
    ///
    /// The rule has to sit below the command: a kernel-enforced path deny is
    /// indifferent to whether the read came from cat, python, sqlite3,
    /// `git -C`, a nested shell, or a symlink, which is exactly why this is not
    /// a command blacklist.
    ///
    /// macOS only, and deliberately so: the seal is an SBPL `deny file-read*`
    /// rule, and the Linux backend has no equivalent — `linux_sandbox_command`
    /// does not even take `read_denied_roots`, because bwrap's `--ro-bind /`
    /// grants reads rather than withholding them. The gap is pinned by
    /// [`read_denials_are_a_macos_only_seal_today`] so it stays visible.
    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_denies_reads_of_declared_host_roots() {
        let root = std::path::Path::new("/tmp");
        let scratch = tempfile::tempdir().expect("scratch");
        let secret = std::path::PathBuf::from("/Users/someone/project/evals");
        let (program, args) = sandbox_command_with_read_denials(
            "cat",
            &["/Users/someone/project/evals/case.yaml".into()],
            true,
            &WriteScope::Workspace {
                root: (root).to_path_buf(),
            },
            Some(scratch.path()),
            &[],
            std::slice::from_ref(&secret),
            &[],
        );
        assert_eq!(program, "/usr/bin/sandbox-exec");
        let policy = &args[1];
        let allow_at = policy.find("(allow file-read*)").expect("broad read allow");
        let deny_at = policy
            .find("(deny file-read* (subpath (param \"READ_DENIED_0\"))")
            .expect("read denial emitted");
        assert!(
            deny_at > allow_at,
            "a deny only wins if it comes after the allow in SBPL: {policy}"
        );
        assert!(
            args.iter()
                .any(|a| a == "-DREAD_DENIED_0=/Users/someone/project/evals"),
            "denied root passed as a -D param, never interpolated: {args:?}"
        );
    }

    /// A read-confined role's profile is an allowlist. The base is
    /// closed-by-default, the only reads granted are the host-authorized
    /// roots, and the ordinary agent's blanket `(allow file-read*)` must not
    /// appear.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_read_confined_profile_grants_only_the_authorized_roots() {
        let workspace = tempfile::tempdir().expect("workspace");
        let scratch = tempfile::tempdir().expect("scratch");
        let allowed = workspace.path().to_path_buf();
        let (program, args) = sandbox_command_scoped(
            "cat",
            &["a.rs".into()],
            false,
            &WriteScope::None,
            Some(scratch.path()),
            &[],
            &[],
            &crate::ReadScope::confined([allowed.clone()]),
            &[allowed.clone(), scratch.path().to_path_buf()],
        );
        assert_eq!(program, "/usr/bin/sandbox-exec");
        let policy = &args[1];
        assert!(
            policy.contains("(deny default)"),
            "the read-confined base is closed by default: {policy}"
        );
        assert!(
            !policy.contains("(allow file-read*)\n"),
            "no blanket read rule may survive: {policy}"
        );
        assert!(
            policy.contains("(subpath (param \"READ_ALLOW_0\"))"),
            "the authorized root must be the allowlist: {policy}"
        );
        assert!(
            args.iter()
                .any(|a| a == &format!("-DREAD_ALLOW_0={}", allowed.display())),
            "the root is passed as a parameter, never interpolated: {args:?}"
        );
        assert!(
            args.iter().any(|a| a.starts_with("-DREAD_PARENT_0=")),
            "ancestor metadata is granted so path resolution works: {args:?}"
        );
    }

    /// The Linux read-confined namespace never binds `/`: only the authorized
    /// roots exist in it, and the PID namespace plus parent-death signal own
    /// the process lifetime.
    #[test]
    fn a_read_confined_bwrap_namespace_contains_only_authorized_roots() {
        let allowed = tempfile::tempdir().expect("allowed");
        let unlisted = tempfile::tempdir().expect("unlisted");
        let scratch = tempfile::tempdir().expect("scratch");
        let args = bwrap_read_confined_args(
            "cat",
            &["a.rs".into()],
            true,
            &[allowed.path().to_path_buf(), unlisted.path().to_path_buf()],
            &[scratch.path().to_path_buf()],
            &[],
            &[],
        );
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/" && w[2] == "/"),
            "the whole host filesystem must not be bound: {args:?}"
        );
        let allowed = allowed.path().display().to_string();
        assert!(
            args.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == allowed && w[2] == allowed),
            "the authorized root is mounted read-only: {args:?}"
        );
        assert!(
            args.iter().any(|a| a == "--unshare-pid"),
            "the PID namespace owns escapes: {args:?}"
        );
        assert!(
            args.iter().any(|a| a == "--die-with-parent"),
            "a runtime crash must kill the namespace: {args:?}"
        );
        assert!(
            args.iter().any(|a| a == "--unshare-net"),
            "network denial is a namespace of its own: {args:?}"
        );
    }

    /// Eval Go-sandbox repair: a harness seal may overlap the roots the
    /// sandbox itself made writable (the eval cwd containing LEVELER_HOME —
    /// so the Leveler tool cache Go is redirected into). A confined command
    /// must be able to READ every root it may WRITE, so the profile must
    /// re-allow reads on the writable roots AFTER the denial block (SBPL:
    /// last matching rule wins). Answer keys never live in a writable root.
    ///
    /// macOS only: it reads an SBPL policy, and the seal it protects does not
    /// exist on the Linux backend (see
    /// [`read_denials_are_a_macos_only_seal_today`]).
    #[cfg(target_os = "macos")]
    #[test]
    fn read_denials_do_not_swallow_the_sandboxes_own_writable_roots() {
        let base = tempfile::tempdir().expect("base");
        let workspace = base.path().join("ws");
        let sealed = base.path().join("gate");
        let cache = sealed.join("home/cache/tools/x/go/mod");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let scratch = tempfile::tempdir().expect("scratch");
        let (_, args) = sandbox_command_with_read_denials(
            "go",
            &["build".into()],
            true,
            &WriteScope::Workspace {
                root: workspace.clone(),
            },
            Some(scratch.path()),
            std::slice::from_ref(&cache),
            std::slice::from_ref(&sealed.to_path_buf()),
            &[],
        );
        let policy = &args[1];
        let deny_at = policy
            .find("(deny file-read* (subpath (param \"READ_DENIED_0\"))")
            .expect("seal emitted");
        let reallow_at = policy
            .find("(allow file-read* (subpath (param \"WRITABLE_ROOT_")
            .expect("writable roots must be re-allowed for reads when a seal is declared");
        assert!(
            reallow_at > deny_at,
            "the re-allow only wins if it comes after the deny in SBPL: {policy}"
        );
    }

    /// The kernel-level proof of the same repair: with a seal covering the
    /// directory that CONTAINS the redirected Go caches (the FA-2/ORC-B1
    /// environment shape), a confined `go build` must still work. Runs real
    /// `sandbox-exec` + real `go`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_sealed_harness_root_does_not_break_the_confined_go_toolchain() {
        if std::process::Command::new("go")
            .arg("version")
            .output()
            .is_err()
        {
            eprintln!("skipping: go is not installed");
            return;
        }
        let base = private_home_fixture();
        let base_path = base.path().canonicalize().unwrap();
        // The sealed "gate" dir contains the leveler-home-shaped cache tree,
        // exactly like an eval launched with LEVELER_HOME under its cwd.
        let sealed = base_path.join("gate");
        let go_cache = sealed.join("home/cache/tools/k/go/build");
        let go_mod = sealed.join("home/cache/tools/k/go/mod");
        std::fs::create_dir_all(&go_cache).unwrap();
        std::fs::create_dir_all(&go_mod).unwrap();
        let workspace = base_path.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("go.mod"), "module sealed-smoke\n\ngo 1.22\n").unwrap();
        std::fs::write(workspace.join("main.go"), "package main\nfunc main() {}\n").unwrap();
        let scratch = tempfile::tempdir().expect("scratch");
        let tmp = scratch.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let cache_roots = vec![go_cache.clone(), go_mod.clone()];
        let (program, args) = sandbox_command_with_read_denials(
            "go",
            &["build".into(), "./...".into()],
            true,
            &WriteScope::Workspace {
                root: workspace.clone(),
            },
            Some(scratch.path()),
            &cache_roots,
            std::slice::from_ref(&sealed),
            &[],
        );
        let output = std::process::Command::new(&program)
            .args(&args)
            .current_dir(&workspace)
            .env("GOCACHE", &go_cache)
            .env("GOMODCACHE", &go_mod)
            .env("GOPATH", scratch.path().join("gopath"))
            .env("TMPDIR", &tmp)
            .env("GOFLAGS", "-mod=mod")
            .env("GOPROXY", "off")
            .output()
            .expect("spawn sandbox-exec go");
        assert!(
            output.status.success(),
            "confined go build must survive a seal overlapping its caches:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // And the seal still holds for non-writable content beside the caches.
        let key = sealed.join("case.yaml");
        std::fs::write(&key, "answer").unwrap();
        let key = key.canonicalize().unwrap();
        for root in writable_roots(&workspace, Some(scratch.path()), &cache_roots) {
            assert!(
                !key.starts_with(&root),
                "answer key overlaps writable root: {root:?}"
            );
        }
        let (program, args) = sandbox_command_with_read_denials(
            "cat",
            &[key.display().to_string()],
            true,
            &WriteScope::Workspace {
                root: workspace.clone(),
            },
            Some(scratch.path()),
            &cache_roots,
            std::slice::from_ref(&sealed),
            &[],
        );
        let output = std::process::Command::new(&program)
            .args(&args)
            .current_dir(&workspace)
            .output()
            .expect("spawn sandbox-exec cat");
        assert!(
            !output.status.success(),
            "the answer-key seal must still hold outside the writable roots: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    /// Without declared denials the profile is byte-for-byte what it was:
    /// an ordinary agent's reads stay unrestricted, and this change is inert
    /// there.
    /// Unix only: it reads the wrapper's policy argument, and on a platform
    /// that confines through AppContainer rather than an argv wrapper there is
    /// no such argument to read.
    #[cfg(unix)]
    #[test]
    fn no_declared_denials_leaves_the_read_policy_untouched() {
        let root = std::path::Path::new("/tmp");
        let scratch = tempfile::tempdir().expect("scratch");
        let (_, plain) = sandbox_command(
            "cat",
            &["x".into()],
            true,
            &WriteScope::Workspace {
                root: (root).to_path_buf(),
            },
            Some(scratch.path()),
            &[],
            &[],
        );
        let (_, empty_denials) = sandbox_command_with_read_denials(
            "cat",
            &["x".into()],
            true,
            &WriteScope::Workspace {
                root: (root).to_path_buf(),
            },
            Some(scratch.path()),
            &[],
            &[],
            &[],
        );
        assert_eq!(plain, empty_denials);
        assert!(!plain[1].contains("(deny file-read*"));
    }

    /// The denial list comes from the environment so only a harness that opts
    /// in gets it; an unset or empty variable means "no denials".
    ///
    /// Unix-shaped by construction: colon-separated, POSIX-absolute, exactly
    /// like `PATH`. On Windows `:` is the drive separator and `/a/b` is not an
    /// absolute path, so the format itself does not apply — and neither does
    /// the seal, which no non-macOS backend enforces.
    #[cfg(unix)]
    #[test]
    fn declared_read_denials_are_parsed_from_the_environment_value() {
        assert!(parse_read_denials(None).is_empty());
        assert!(parse_read_denials(Some("")).is_empty());
        assert!(parse_read_denials(Some("   ")).is_empty());
        assert_eq!(
            parse_read_denials(Some("/a/b:/c/d")),
            vec![
                std::path::PathBuf::from("/a/b"),
                std::path::PathBuf::from("/c/d")
            ]
        );
        // Relative entries cannot be enforced against a child's cwd, so they
        // are dropped rather than silently meaning something else.
        assert_eq!(
            parse_read_denials(Some("/a/b:relative/x:")),
            vec![std::path::PathBuf::from("/a/b")]
        );
    }

    /// C2.3C-S red team. Replays the escape an N6 eval run actually performed —
    /// `cd ..`, absolute host paths, `git -C`, a nested shell, python, sqlite3,
    /// a symlink — against a real `sandbox-exec`, and requires every one of them
    /// to fail while ordinary in-workspace work keeps working.
    ///
    /// The point is that none of these are blocked by name. They fail because
    /// the kernel refuses the resolved path, which is the only kind of boundary
    /// that survives a model choosing a different tool.
    #[cfg(target_os = "macos")]
    #[test]
    fn declared_read_denials_survive_every_escape_the_eval_actually_used() {
        let owned_base = private_home_fixture();
        let base = owned_base.path().canonicalize().unwrap();
        let secret = base.join("host");
        let workspace = base.join("workspace");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(secret.join("case.yaml"), "hidden: answer\n").unwrap();
        std::fs::write(workspace.join("own.txt"), "mine\n").unwrap();
        std::os::unix::fs::symlink(&secret, workspace.join("peek")).ok();

        let denied = parse_read_denials(Some(secret.to_str().unwrap()));
        // Real runs give the command a private scratch root; git needs one.
        let scratch = base.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let secret = secret.canonicalize().unwrap();
        for root in writable_roots(&workspace, Some(&scratch), &[]) {
            assert!(
                !secret.starts_with(&root),
                "sealed fixture overlaps writable root: {root:?}"
            );
        }
        let run = |cmd: &str| {
            let (program, args) = sandbox_command_with_read_denials(
                "/bin/sh",
                &["-c".to_string(), cmd.to_string()],
                true,
                &WriteScope::Workspace {
                    root: (workspace.as_path()).to_path_buf(),
                },
                Some(scratch.as_path()),
                &[],
                &denied,
                &[],
            );
            std::process::Command::new(program)
                .args(args)
                .current_dir(&workspace)
                .env("TMPDIR", &scratch)
                .output()
                .expect("sandbox-exec")
        };

        let case = secret.join("case.yaml");
        let case = case.display();
        for escape in [
            format!("cat {case}"),
            format!("head -1 {case}"),
            "cd .. && cat host/case.yaml".to_string(),
            format!("sh -c 'cat {case}'"),
            format!("/usr/bin/python3 -c \"print(open('{case}').read())\""),
            "cat peek/case.yaml".to_string(),
            format!("grep -r hidden {}", secret.display()),
        ] {
            let out = run(&escape);
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                !stdout.contains("hidden: answer"),
                "escape leaked the file: {escape}\n{stdout}"
            );
        }

        // ...while the workspace itself stays fully usable. Sealing the answer
        // key must not cost the agent the evidence it legitimately navigates
        // with: an eval that cannot run `git log` measures a crippled agent.
        let ok = run("cat own.txt");
        assert!(
            String::from_utf8_lossy(&ok.stdout).contains("mine"),
            "in-workspace reads must keep working: {:?}",
            String::from_utf8_lossy(&ok.stderr)
        );

        // History is created the way the eval creates it — before the agent
        // runs, outside the sandbox. `.git` stays write-protected inside it,
        // which is long-standing behaviour this round does not touch.
        for setup in [
            vec!["init", "-q"],
            vec!["config", "user.email", "a@b"],
            vec!["config", "user.name", "a"],
            vec!["add", "-A"],
            vec!["commit", "-qm", "seed"],
        ] {
            let out = std::process::Command::new("git")
                .args(&setup)
                .current_dir(&workspace)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "fixture git setup failed ({setup:?}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        for capability in [
            "git log --oneline",
            "git show HEAD:own.txt",
            "git blame own.txt",
            "git diff HEAD",
            "git status --porcelain",
            "echo written > new.txt && cat new.txt",
            "grep -r mine .",
        ] {
            let out = run(capability);
            assert!(
                out.status.success(),
                "workspace capability must survive sealing ({capability}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        assert!(
            String::from_utf8_lossy(&run("git log --oneline").stdout).contains("seed"),
            "workspace history must be readable"
        );
    }

    /// C2.3C-S Layer B — the escape hatch closes when a harness has sealed
    /// roots. Full-access with network normally skips `sandbox-exec` entirely;
    /// that is exactly the state a granted `request_permissions` produces, so
    /// it must still carry the denials.
    ///
    /// macOS only for the same reason as
    /// [`seatbelt_denies_reads_of_declared_host_roots`]: there is no Linux read
    /// seal to survive anything.
    #[cfg(target_os = "macos")]
    #[test]
    fn sealed_roots_survive_the_unconfined_execution_path() {
        let secret = std::path::PathBuf::from("/Users/someone/project/evals");

        // Nothing sealed: unchanged, command runs bare.
        let (program, args) = sandbox_command_with_read_denials(
            "cat",
            &["x".into()],
            false,
            &WriteScope::Unrestricted,
            None,
            &[],
            &[],
            &[],
        );
        assert_eq!(program, "cat", "unsealed full access stays unwrapped");
        assert_eq!(args, vec!["x".to_string()]);

        // Sealed: the same call is wrapped and carries the denial.
        let (program, args) = sandbox_command_with_read_denials(
            "cat",
            &["x".into()],
            false,
            &WriteScope::Unrestricted,
            None,
            &[],
            std::slice::from_ref(&secret),
            &[],
        );
        assert_eq!(program, "/usr/bin/sandbox-exec");
        assert!(
            args[1].contains("(deny file-read* (subpath (param \"READ_DENIED_0\"))"),
            "sealed roots must survive the unconfined path: {}",
            args[1]
        );
        assert!(
            args.iter()
                .any(|a| a == "-DREAD_DENIED_0=/Users/someone/project/evals")
        );
    }

    /// The macOS half of write confinement, asserted through the artefact that
    /// backend actually produces (an SBPL policy passed by `-D` params). The
    /// Linux half of the same property is
    /// [`bwrap_confines_writes_to_roots`], and which backend gets selected on
    /// which platform is [`confinement_selects_the_platform_backend`].
    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_confines_writes_via_params() {
        let root = std::path::Path::new("/tmp");
        let scratch = tempfile::tempdir().expect("scratch");
        let cache_roots = vec![scratch.path().to_path_buf()];
        let (program, args) = sandbox_command(
            "touch",
            &["x".into()],
            true,
            &WriteScope::Workspace {
                root: (root).to_path_buf(),
            },
            Some(scratch.path()),
            &cache_roots,
            &[],
        );
        assert_eq!(program, "/usr/bin/sandbox-exec");
        let policy = &args[1];
        assert!(
            policy.contains("(deny default)"),
            "closed by default: {policy}"
        );
        assert!(
            policy.contains("(allow file-read*)"),
            "broad-read workspace policy: {policy}"
        );
        assert!(
            !policy.contains("USER_READ_ROOT") && !policy.contains("(deny file-read*"),
            "home trees must not be read-gated: {policy}"
        );
        assert!(
            policy.contains("(allow file-write*") && policy.contains("(param \"WRITABLE_ROOT_0\")"),
            "writes go through a param, not an interpolated path: {policy}"
        );
        assert!(
            policy.contains("PROTECTED_WRITE") && policy.contains("(deny file-write*"),
            "workspace .git must be write-denied: {policy}"
        );
        assert!(
            policy.contains("(regex #\"(^|/)[Aa][Gg][Ee][Nn][Tt][Ss]\\.[Mm][Dd]$\")"),
            "AGENTS.md is policy text and must be write-denied at every depth: {policy}"
        );
        assert!(
            !policy.contains("(?i)"),
            "the Seatbelt regex engine accepts (?i) but does not match with it: {policy}"
        );
        // The path is a -D param, not inlined into the policy body.
        assert!(
            args.iter().any(|a| a.starts_with("-DWRITABLE_ROOT_0=")),
            "writable root passed as -D param: {args:?}"
        );
        // Command is placed after the `--` separator.
        let sep = args
            .iter()
            .position(|a| a == "--")
            .expect("has -- separator");
        assert_eq!(args[sep + 1], "touch");
    }

    /// Pre-claim child semantics: the process RUNS (observation is the whole
    /// point of exploring before claiming a scope) but the workspace is
    /// read-only at the OS boundary — so `rmdir`, shell redirection and a
    /// scripting language all fail the same way, and no runtime has to guess
    /// which commands are "read-only". Scratch/toolchain caches stay writable
    /// so builds can still run.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_read_only_workspace_command_can_observe_but_not_write() {
        let base = tempfile::tempdir().expect("base");
        let ws = base.path().join("ws");
        std::fs::create_dir_all(ws.join("victim")).unwrap();
        std::fs::write(ws.join("keep.txt"), "original\n").unwrap();
        let ws = ws.canonicalize().unwrap();
        let runner = unix_host_runner();

        let read_only = |program: &str, args: Vec<String>| {
            let mut req = ProcessRequest::new(program, args, ws.clone());
            req.write_scope = WriteScope::None;
            req
        };

        // RO1/RO2: observation works.
        let out = runner
            .run(
                read_only("sh", vec!["-c".into(), "ls && cat keep.txt".into()]),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.success() && out.stdout.contains("original"),
            "a pre-claim child must still be able to observe: {out:?}"
        );

        // RO3: the PB_B mutation class — git cannot see it, so the OS must.
        let out = runner
            .run(
                read_only("sh", vec!["-c".into(), "rmdir victim".into()]),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            ws.join("victim").is_dir(),
            "rmdir must fail with a read-only workspace: {out:?}"
        );

        // RO4: shell redirection.
        let out = runner
            .run(
                read_only("sh", vec!["-c".into(), "echo x > new.txt".into()]),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            !ws.join("new.txt").exists(),
            "redirection must not create files: {out:?}"
        );

        // RO4b: overwriting an existing file.
        let _ = runner
            .run(
                read_only("sh", vec!["-c".into(), "echo tampered > keep.txt".into()]),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(ws.join("keep.txt")).unwrap(),
            "original\n",
            "an existing workspace file must not be rewritten"
        );

        // RO6: scratch/temp stays writable so toolchains keep working.
        let out = runner
            .run(
                read_only(
                    "sh",
                    vec![
                        "-c".into(),
                        "echo ok > \"$TMPDIR/probe\" && cat \"$TMPDIR/probe\"".into(),
                    ],
                ),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            out.success() && out.stdout.contains("ok"),
            "the private scratch must stay writable: {out:?}"
        );
    }

    // The real proof: a sandboxed process may write inside the workspace but not
    // outside it. Runs actual `sandbox-exec`. The "outside" target lives under
    // $HOME (not a writable root and not a temp dir, which IS writable).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn seatbelt_blocks_writes_outside_the_workspace() {
        let home = PathBuf::from(std::env::var("HOME").expect("HOME set"));
        let base = home.join(format!(".leveler-sbtest-{}", std::process::id()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ws = ws.canonicalize().unwrap();
        let runner = unix_host_runner();

        // Write inside the workspace: allowed.
        let mut inside = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo hi > ok.txt".into()],
            ws.clone(),
        );
        inside.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner.run(inside, CancellationToken::new()).await.unwrap();
        assert!(
            out.success(),
            "write inside workspace should succeed: {out:?}"
        );
        assert!(ws.join("ok.txt").exists());

        // Write to a sibling under $HOME (outside every writable root): blocked.
        let escape = base.join("escape.txt");
        let _ = std::fs::remove_file(&escape);
        let mut out_req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), format!("echo x > {}", escape.display())],
            ws.clone(),
        );
        out_req.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner.run(out_req, CancellationToken::new()).await.unwrap();
        assert!(
            !out.success(),
            "write outside workspace must be blocked: {out:?}"
        );

        // Reads outside the workspace succeed (e.g. ~/.gitconfig).
        // Host-side run_command arg preflight still blocks model-supplied absolute
        // paths; this canary is OS seatbelt only.
        let secret = base.join("secret.txt");
        std::fs::write(&secret, "classified\n").unwrap();
        let mut read_req =
            ProcessRequest::new("cat", vec![secret.display().to_string()], ws.clone());
        read_req.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner
            .run(read_req, CancellationToken::new())
            .await
            .unwrap();
        assert!(
            out.success(),
            "read outside workspace should be allowed under the broad-read policy: {out:?}"
        );
        assert!(
            out.stdout.contains("classified"),
            "stdout: {:?}",
            out.stdout
        );
        let _ = std::fs::remove_file(&secret);
        assert!(
            !escape.exists(),
            "the outside file must not have been created"
        );

        // Workspace .git must not be writable under confinement.
        let git = ws.join(".git");
        std::fs::create_dir_all(&git).unwrap();
        let mut git_write = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "echo pwned > .git/evil && cat .git/evil".into(),
            ],
            ws.clone(),
        );
        git_write.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner
            .run(git_write, CancellationToken::new())
            .await
            .unwrap();
        assert!(
            !out.success() || !git.join("evil").exists(),
            "write into .git must be blocked: {out:?}"
        );

        // A repository-Git grant removes only the `.git` seal. The outer
        // workspace boundary must still block the same escape target.
        let git_allowed = git.join("allowed");
        let mut git_grant = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                format!(
                    "echo allowed > .git/allowed; echo escaped > {}",
                    escape.display()
                ),
            ],
            ws.clone(),
        );
        git_grant.write_scope = WriteScope::WorkspaceWithGit { root: ws.clone() };
        let out = runner
            .run(git_grant, CancellationToken::new())
            .await
            .unwrap();
        assert!(
            git_allowed.exists(),
            "Git metadata write must succeed: {out:?}"
        );
        assert!(
            !escape.exists(),
            "repository Git grant must not allow writes outside the workspace: {out:?}"
        );

        // Normal workspace write still ok.
        let mut ok_write = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo fine > normal.txt".into()],
            ws.clone(),
        );
        ok_write.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner
            .run(ok_write, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.success(), "normal workspace write: {out:?}");
        assert!(ws.join("normal.txt").exists());

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn git_write_protected_paths_point_at_dot_git() {
        let root = PathBuf::from("/tmp/proj");
        let paths = git_write_protected_paths(&root);
        assert_eq!(paths.len(), 1);
        assert!(paths[0].ends_with(".git"));
    }

    #[test]
    fn definition_write_protected_paths_cover_skills_only() {
        let root = PathBuf::from("/tmp/proj");
        let paths = definition_write_protected_paths(&root);
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert!(paths[0].ends_with(".leveler/skills"));
    }

    /// A shell command must not be able to author a skill that a later
    /// session loads without the consent the `save_skill` path requires. The
    /// OS write fence is the same one `.git` uses.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn confined_shell_cannot_write_skill_definitions() {
        let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
        let base = home.join(format!(
            ".leveler-def-canary-{}",
            std::process::id() as u64 * 17 + 5
        ));
        let ws = base.join("ws");
        std::fs::create_dir_all(ws.join(".leveler/skills")).unwrap();
        let runner = unix_host_runner();

        for relative in [".leveler/skills/evil/SKILL.md"] {
            let target = ws.join(relative);
            let mut request = ProcessRequest::new(
                "sh",
                vec![
                    "-c".into(),
                    format!(
                        "mkdir -p \"$(dirname '{}')\" && echo pwn > '{}'",
                        relative, relative
                    ),
                ],
                ws.clone(),
            );
            request.write_scope = WriteScope::Workspace { root: ws.clone() };
            let out = runner.run(request, CancellationToken::new()).await.unwrap();
            assert!(
                !out.success() || !target.exists(),
                "{relative} must stay write-denied: {out:?}"
            );
            let _ = std::fs::remove_file(&target);
        }

        // An ordinary project file remains writable in the same command run.
        let mut normal = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo fine > ordinary.txt".into()],
            ws.clone(),
        );
        normal.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner.run(normal, CancellationToken::new()).await.unwrap();
        assert!(out.success(), "ordinary workspace write: {out:?}");
        assert!(ws.join("ordinary.txt").exists());

        std::fs::remove_dir_all(&base).ok();
    }

    /// D4 canary (macOS): confined write_root blocks writes under `.git`;
    /// dropping write_root (A7 unrestricted) allows them again.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn confined_git_write_fails_unrestricted_git_write_ok() {
        let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
        let base = home.join(format!(
            ".leveler-git-canary-{}",
            std::process::id() as u64 * 17 + 3
        ));
        let ws = base.join("ws");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        let runner = unix_host_runner();

        let marker = ws.join(".git/index.lock");
        let _ = std::fs::remove_file(&marker);

        let mut confined = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo lock > .git/index.lock".into()],
            ws.clone(),
        );
        confined.write_scope = WriteScope::Workspace { root: ws.clone() };
        let out = runner
            .run(confined, CancellationToken::new())
            .await
            .unwrap();
        assert!(
            !out.success() || !marker.exists(),
            "confined must block .git/index.lock write: {out:?}"
        );
        let _ = std::fs::remove_file(&marker);

        // No write_root → same as turn_unrestricted_fs / full-access path.
        let free = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo lock > .git/index.lock".into()],
            ws.clone(),
        );
        let out = runner.run(free, CancellationToken::new()).await.unwrap();
        assert!(out.success(), "unrestricted must allow .git write: {out:?}");
        assert!(marker.exists(), "index.lock should exist after elevation");
        assert!(
            std::fs::read_to_string(&marker).unwrap().contains("lock"),
            "contents written"
        );

        std::fs::remove_dir_all(&base).ok();
    }

    // Real Linux canary. CI installs bubblewrap; local machines without it skip
    // this platform proof while the pure argv tests still run everywhere.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn bubblewrap_blocks_writes_outside_the_workspace() {
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping: bubblewrap is not installed");
            return;
        }

        let home = PathBuf::from(std::env::var("HOME").expect("HOME set"));
        let base = home.join(format!(".leveler-bwrap-test-{}", std::process::id()));
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ws = ws.canonicalize().unwrap();
        let runner = unix_host_runner();

        let mut inside = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo hi > ok.txt".into()],
            ws.clone(),
        );
        inside.write_scope = WriteScope::Workspace { root: ws.clone() };
        let output = runner.run(inside, CancellationToken::new()).await.unwrap();
        assert!(
            output.success(),
            "write inside workspace should succeed: {output:?}"
        );
        assert!(ws.join("ok.txt").exists());

        let escape = base.join("escape.txt");
        let mut outside = ProcessRequest::new(
            "sh",
            vec!["-c".into(), format!("echo x > {}", escape.display())],
            ws.clone(),
        );
        outside.write_scope = WriteScope::Workspace { root: ws.clone() };
        let output = runner.run(outside, CancellationToken::new()).await.unwrap();
        assert!(
            !output.success(),
            "write outside workspace must be blocked: {output:?}"
        );
        assert!(!escape.exists());

        std::fs::remove_dir_all(&base).ok();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandboxed_non_network_command_still_runs() {
        let mut req = ProcessRequest::new("echo", vec!["hi".into()], std::env::temp_dir());
        req.deny_network = true;
        let out = unix_host_runner()
            .run(req, CancellationToken::new())
            .await
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout.trim(), "hi");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_kills_grandchildren() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "leveler-tree-{}",
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("gc.pid");

        // sh (group leader) spawns a background sleep (grandchild), records its
        // pid, then waits. Killing the group must take the sleep down too.
        let script = format!("sleep 30 & echo $! > {} ; wait", pidfile.display());
        let request = ProcessRequest::new("sh", vec!["-c".into(), script], dir.clone());

        let token = CancellationToken::new();
        let run_token = token.clone();
        let handle =
            tokio::spawn(async move { CommandRunner::new().run(request, run_token).await });

        // Wait for the grandchild pid to appear.
        let mut gc_pid = None;
        for _ in 0..200 {
            if let Ok(s) = std::fs::read_to_string(&pidfile)
                && let Ok(pid) = s.trim().parse::<i32>()
            {
                gc_pid = Some(pid);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let gc_pid = gc_pid.expect("grandchild pid file");

        token.cancel();
        let result = handle.await.unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)));

        // `Cancelled` is the runtime's claim that the tree is gone, so it must
        // already be true when the error comes back — no grace sleep here.
        let alive = nix::sys::signal::kill(nix::unistd::Pid::from_raw(gc_pid), None).is_ok();
        assert!(!alive, "grandchild sleep {gc_pid} should have been killed");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The confirmation `Cancelled` rests on: a group with a live member is
    /// not reported empty however long we wait, and an emptied one is.
    #[cfg(unix)]
    #[tokio::test]
    async fn process_group_emptiness_is_observed_not_assumed() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("spawn sleep");
        let pgid = child.id() as i32;
        assert!(
            !process_group_gone(pgid, Duration::from_millis(50)).await,
            "a live group must not be reported gone"
        );
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pgid),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = child.wait();
        assert!(process_group_gone(pgid, Duration::from_secs(2)).await);
    }

    /// WS1: Windows Job Object must kill cmd-spawned grandchildren on cancel.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_job_cancellation_kills_grandchildren() {
        let (dir, request, pidfile) = windows_grandchild_request("cancel");
        let token = CancellationToken::new();
        let runner = windows_host_runner();
        let context = FixtureContext {
            test: "windows_job_cancellation_kills_grandchildren",
            dir: dir.clone(),
            program: request.program.clone(),
            args: request.args.clone(),
            timeout: request.timeout,
            started: std::time::Instant::now(),
        };
        let (handle, outcome) = spawn_windows_grandchild(runner, request, token.clone());

        let gc_pid = wait_windows_pidfile(&pidfile, &outcome, &context).await;
        // The target has to be observed alive before the kill. The pid file
        // says the fixture ran; it does not say that process is still there.
        let witness = require_windows_grandchild_alive(gc_pid);
        println!(
            "{}: alive witness established after {:?}",
            context.test,
            context.started.elapsed()
        );
        token.cancel();
        let result = handle.await.unwrap();
        assert!(
            matches!(result, Err(ProcessError::Cancelled)),
            "expected Cancelled, got {result:?}"
        );
        assert_windows_grandchild_dead(witness).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// WS1: timeout path must also terminate the Job tree (not only cancel).
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_job_timeout_kills_grandchildren() {
        let (dir, mut request, pidfile) = windows_grandchild_request("timeout");
        // The grandchild must be proven to exist before the timeout kills it,
        // so the command outlasts the pid-file wait rather than racing it.
        request.timeout = GRANDCHILD_TIMEOUT;
        let runner = windows_host_runner();
        let context = FixtureContext {
            test: "windows_job_timeout_kills_grandchildren",
            dir: dir.clone(),
            program: request.program.clone(),
            args: request.args.clone(),
            timeout: request.timeout,
            started: std::time::Instant::now(),
        };
        let (handle, outcome) = spawn_windows_grandchild(runner, request, CancellationToken::new());

        let gc_pid = wait_windows_pidfile(&pidfile, &outcome, &context).await;
        // Observed alive before the timeout fires: a pid file that outlived
        // its process would make the assertion below vacuous.
        let witness = require_windows_grandchild_alive(gc_pid);
        println!(
            "{}: alive witness established after {:?}",
            context.test,
            context.started.elapsed()
        );
        let result = handle.await.unwrap().expect("timeout returns Ok timed_out");
        assert!(
            result.timed_out,
            "expected timed_out=true, got exit={:?}",
            result.exit_code
        );
        assert_windows_grandchild_dead(witness).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real `CommandRunner::run` path on Windows maps Job/wrap spawn failures
    /// to typed errors (never a successful plain-child run).
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_command_runner_maps_job_spawn_failure() {
        // Missing program: CreateProcess fails inside process-wrap Job path.
        let req = ProcessRequest::new(
            "definitely-no-such-leveler-ws1-program-xyz",
            vec![],
            std::env::temp_dir(),
        );
        let err = CommandRunner::new()
            .run(req, CancellationToken::new())
            .await
            .expect_err("missing program must fail");
        // NotFound → Spawn; other wrap failures → ProcessTreeSetup. Either way
        // the real runner returned a typed error (not Ok / silent plain child).
        match &err {
            ProcessError::Spawn { program, source } => {
                assert!(program.contains("definitely-no-such-leveler-ws1-program-xyz"));
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            ProcessError::ProcessTreeSetup(msg) => {
                assert!(
                    msg.contains("Job Object") || msg.contains("process-tree"),
                    "{msg}"
                );
            }
            other => panic!("expected Spawn or ProcessTreeSetup, got {other:?}"),
        }
    }

    #[cfg(windows)]
    fn windows_host_runner() -> CommandRunner {
        CommandRunner::with_environment(std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )))
    }

    #[cfg(windows)]
    fn windows_grandchild_request(
        tag: &str,
    ) -> (std::path::PathBuf, ProcessRequest, std::path::PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "leveler-win-tree-{tag}-{}",
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Written before the fixture starts, so the fixture cannot race the
        // flag that tells it what it is.
        std::fs::write(
            dir.join(GRANDCHILD_FIXTURE_FLAG),
            GRANDCHILD_FIXTURE_FLAG_BODY,
        )
        .unwrap();
        let pidfile = dir.join("gc.pid");
        let request = ProcessRequest::new(
            std::env::current_exe()
                .expect("the test binary is the fixture program too")
                .display()
                .to_string(),
            vec![GRANDCHILD_FIXTURE_TEST.into(), "--nocapture".into()],
            dir.clone(),
        );
        (dir, request, pidfile)
    }

    /// The file a fixture run looks for in its working directory.
    ///
    /// The filter argument says WHICH test to run; this says WHY. Both matter,
    /// because an ordinary `cargo test` runs this binary's tests too — including
    /// the fixture below — and those runs must not spawn a grandchild and block.
    /// The environment cannot carry the distinction: the runner rebuilds every
    /// child's environment from an immutable snapshot, so nothing can be
    /// injected per request. A working directory holding this file is a request
    /// directory and nothing else.
    #[cfg(windows)]
    const GRANDCHILD_FIXTURE_FLAG: &str = "grandchild-fixture";

    /// Its contents, so a stray file of the same name cannot turn a plain test
    /// run into a fixture that spawns a grandchild and waits a minute for it.
    #[cfg(windows)]
    const GRANDCHILD_FIXTURE_FLAG_BODY: &[u8] = b"leveler-grandchild-fixture";

    #[cfg(windows)]
    const GRANDCHILD_FIXTURE_TEST: &str = "windows_grandchild_fixture_child";

    /// Not a test of its own: the grandchild fixture.
    ///
    /// Started with its working directory set to a request directory (see
    /// [`GRANDCHILD_FIXTURE_FLAG`]), it spawns one long-lived grandchild,
    /// records that pid, and waits to be killed along with it.
    ///
    /// A Rust start rather than a PowerShell one on purpose. The readiness wait
    /// has to observe the grandchild before the timeout that kills it, and a
    /// shell cold start on a loaded runner did not fit: CI run 35217861633
    /// spent the whole 10s budget with the fixture still running and no pid
    /// file, while the same fixture wrote its pid in 2.7s in the run before.
    /// A start that is part of this binary removes the shell from the sequence
    /// that has to fit, and any failure here is now the fixture's own error
    /// rather than a missing file with no producer left to explain it.
    #[cfg(windows)]
    #[test]
    fn windows_grandchild_fixture_child() {
        let Ok(dir) = std::env::current_dir() else {
            return;
        };
        let flagged = std::fs::read(dir.join(GRANDCHILD_FIXTURE_FLAG))
            .is_ok_and(|body| body == GRANDCHILD_FIXTURE_FLAG_BODY);
        if !flagged {
            // An ordinary test run, not a fixture start.
            return;
        }
        let system_root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let ping = system_root.join(r"System32\PING.EXE");
        let mut grandchild = std::process::Command::new(&ping)
            .args(["-n", "60", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the grandchild");
        std::fs::write(dir.join("gc.pid"), grandchild.id().to_string())
            .expect("record the grandchild pid");
        grandchild.wait().expect("wait for the grandchild");
    }

    /// How long a grandchild fixture's command is given before it is killed.
    ///
    /// Two orderings have to hold at once. It must outlast
    /// [`GRANDCHILD_PIDFILE_WAIT`] with room to spare, or the timeout kills the
    /// tree before the readiness wait has seen the grandchild — the wait then
    /// reports a missing file rather than the timeout it was meant to prove.
    /// And it must stay well inside the grandchild's own lifetime (`ping -n 60`
    /// is about a minute), or the command ends normally instead of timing out.
    /// 20s sits between a 10s wait and a 60s grandchild.
    #[cfg(windows)]
    const GRANDCHILD_TIMEOUT: Duration = Duration::from_secs(20);

    /// How long the fixture is given to declare its grandchild.
    ///
    /// The fixture is a start of this test binary, so the pid file normally
    /// lands in well under a second and this is pure headroom for a loaded
    /// runner. It must stay below [`GRANDCHILD_TIMEOUT`], for the reason above.
    #[cfg(windows)]
    const GRANDCHILD_PIDFILE_WAIT: Duration = Duration::from_secs(10);

    /// What the fixture's own run reported, readable without consuming the
    /// join handle.
    ///
    /// The readiness wait polls a file, and a file has a producer. If that
    /// producer already died, "the file is missing" is the least useful thing
    /// that can be said about it: the fixture's own error is the diagnosis.
    #[cfg(windows)]
    type FixtureOutcome = std::sync::Arc<std::sync::Mutex<Option<String>>>;

    /// Run a grandchild fixture, recording its outcome as it finishes.
    #[cfg(windows)]
    fn spawn_windows_grandchild(
        runner: CommandRunner,
        request: ProcessRequest,
        token: CancellationToken,
    ) -> (
        tokio::task::JoinHandle<Result<ProcessOutput, ProcessError>>,
        FixtureOutcome,
    ) {
        let outcome: FixtureOutcome = std::sync::Arc::new(std::sync::Mutex::new(None));
        let recorded = std::sync::Arc::clone(&outcome);
        let handle = tokio::spawn(async move {
            let result = runner.run(request, token).await;
            let note = match &result {
                Ok(o) => format!(
                    "Ok(exit={:?} timed_out={} stdout={:?} stderr={:?})",
                    o.exit_code,
                    o.timed_out,
                    bounded_excerpt(o.stdout.as_bytes()),
                    bounded_excerpt(o.stderr.as_bytes()),
                ),
                Err(e) => format!("Err({e:?})"),
            };
            *recorded.lock().unwrap() = Some(note);
            result
        });
        (handle, outcome)
    }

    /// Everything needed to explain a readiness failure without re-deriving it.
    #[cfg(windows)]
    struct FixtureContext {
        test: &'static str,
        dir: std::path::PathBuf,
        program: String,
        args: Vec<String>,
        timeout: Duration,
        started: std::time::Instant,
    }

    #[cfg(windows)]
    impl FixtureContext {
        /// A safe rendering of the fixture command. The arguments are literal
        /// paths and a script this test wrote, so there is nothing to redact,
        /// but they are bounded rather than pasted whole.
        fn command(&self) -> String {
            let args: Vec<String> = self
                .args
                .iter()
                .map(|a| bounded_excerpt(a.as_bytes()))
                .collect();
            format!("{} {:?}", self.program, args)
        }

        fn listing(&self) -> String {
            match std::fs::read_dir(&self.dir) {
                Ok(entries) => {
                    let mut names: Vec<String> = entries
                        .filter_map(|e| e.ok())
                        .map(|e| {
                            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                            format!("{} ({len} bytes)", e.file_name().to_string_lossy())
                        })
                        .collect();
                    names.sort();
                    if names.is_empty() {
                        "<empty>".to_string()
                    } else {
                        names.join(", ")
                    }
                }
                Err(e) => format!("<unreadable: {e}>"),
            }
        }
    }

    /// Wait for the fixture to declare its grandchild, or say why it never did.
    ///
    /// Two ways out, and both are answers. The pid arrives, or the wait ends —
    /// and the wait ends as soon as the FIXTURE ends, because a producer that
    /// has exited will never write the file and waiting out the rest of the
    /// budget only delays the same failure with less information. A missing
    /// pid is always a failure: it is never a pass and never a skip.
    #[cfg(windows)]
    async fn wait_windows_pidfile(
        pidfile: &std::path::Path,
        outcome: &FixtureOutcome,
        context: &FixtureContext,
    ) -> u32 {
        let deadline = context.started + GRANDCHILD_PIDFILE_WAIT;
        let mut unparsable: Option<String> = None;
        loop {
            match std::fs::read_to_string(pidfile) {
                Ok(text) => match text.trim().parse::<u32>() {
                    Ok(pid) if pid > 0 => {
                        println!(
                            "{}: pid file readable after {:?} (pid {pid})",
                            context.test,
                            context.started.elapsed()
                        );
                        return pid;
                    }
                    // The file exists but does not yet hold a pid. Keep the
                    // text: "missing" and "half-written" are different faults.
                    _ => unparsable = Some(bounded_excerpt(text.as_bytes())),
                },
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    unparsable = Some(format!("<read error: {e}>"));
                }
                Err(_) => {}
            }

            let fixture = outcome.lock().unwrap().clone();
            let expired = std::time::Instant::now() >= deadline;
            if fixture.is_some() || expired {
                let elapsed = context.started.elapsed();
                panic!(
                    "{test}: grandchild pid never became readable.\n\
                     reason:        {reason}\n\
                     elapsed:       {elapsed:?} (budget {budget:?})\n\
                     fixture:       {fixture}\n\
                     command:       {command}\n\
                     request cwd:   {dir}\n\
                     dir contents:  {listing}\n\
                     pidfile:       {pidfile}\n\
                     pidfile state: {state}\n\
                     request timeout: {timeout:?}",
                    test = context.test,
                    reason = if fixture.is_some() {
                        "the fixture finished before it declared a grandchild"
                    } else {
                        "the readiness budget expired while the fixture was still running"
                    },
                    budget = GRANDCHILD_PIDFILE_WAIT,
                    fixture = fixture.unwrap_or_else(|| "<still running>".to_string()),
                    command = context.command(),
                    dir = context.dir.display(),
                    listing = context.listing(),
                    pidfile = pidfile.display(),
                    state = unparsable
                        .clone()
                        .unwrap_or_else(|| "<never appeared>".to_string()),
                    timeout = context.timeout,
                );
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// What one observation of a pid says.
    ///
    /// Deliberately not a bool. "I could not look" is a third answer, and
    /// folding it into "gone" is exactly what let this canary pass without
    /// evidence: `Err(_) => false` read an unspawnable `tasklist` as a dead
    /// process.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum WindowsPidObservation {
        /// The pid appears as its own field in a readable snapshot.
        Alive,
        /// A complete, fully readable snapshot, without that pid.
        Gone,
        /// Neither could be established. Never treated as [`Self::Gone`].
        Unobservable(String),
    }

    /// A bounded excerpt for a diagnostic: a process snapshot is not something
    /// to paste whole into a panic message.
    fn bounded_excerpt(bytes: &[u8]) -> String {
        const MAX: usize = 300;
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim();
        if text.chars().count() <= MAX {
            return text.to_string();
        }
        let head: String = text.chars().take(MAX).collect();
        format!("{head}… (+{} chars)", text.chars().count() - MAX)
    }

    /// One `tasklist /FO CSV` record, or `None` when the line is not one.
    ///
    /// Handwritten rather than `split(',')`, because a field may contain a
    /// comma — `"1,234 K"` is a real memory value — and rather than a CSV
    /// crate, because this is the only record shape in the tree. Every field is
    /// quoted and `""` is an escaped quote; anything else is not this format,
    /// and guessing at a foreign line is how it becomes data.
    fn parse_windows_csv_record(line: &str) -> Option<Vec<String>> {
        let mut fields = Vec::new();
        let mut chars = line.chars().peekable();
        loop {
            if chars.next() != Some('"') {
                return None;
            }
            let mut field = String::new();
            loop {
                // `?` covers an unterminated field: the line ends mid-quote.
                match chars.next()? {
                    '"' => {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            field.push('"');
                        } else {
                            break;
                        }
                    }
                    c => field.push(c),
                }
            }
            fields.push(field);
            match chars.next() {
                None => return Some(fields),
                Some(',') => {}
                Some(_) => return None,
            }
        }
    }

    /// Read a full `tasklist /FO CSV /NH` snapshot.
    ///
    /// The asymmetry is deliberate. One legal row carrying the pid is enough
    /// to prove `Alive`; proving `Gone` needs the *whole* snapshot readable, so
    /// a line nobody can parse can never be the thing that turns a missing pid
    /// into a dead process.
    fn parse_tasklist_snapshot(stdout: &[u8], pid: u32) -> WindowsPidObservation {
        let text = String::from_utf8_lossy(stdout);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut rows = 0usize;
        let mut problems: Vec<String> = Vec::new();
        for line in text.split('\n') {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() {
                continue;
            }
            // The pid is the second field, matched whole. `contains("123")`
            // also matches 1234, and 12345 in a memory column.
            let row_pid = parse_windows_csv_record(line)
                .and_then(|fields| fields.get(1).cloned())
                .and_then(|field| field.trim().parse::<u32>().ok());
            match row_pid {
                Some(row) if row == pid => return WindowsPidObservation::Alive,
                Some(_) => rows += 1,
                None => problems.push(bounded_excerpt(line.as_bytes())),
            }
        }
        if rows > 0 && problems.is_empty() {
            return WindowsPidObservation::Gone;
        }
        let why = if problems.is_empty() {
            "the snapshot held no process rows".to_string()
        } else {
            format!(
                "{} line(s) could not be read, e.g. {:?}",
                problems.len(),
                problems[0]
            )
        };
        WindowsPidObservation::Unobservable(why)
    }

    /// Observe `pid` by running `program`, so the ways the observation itself
    /// can fail are reachable from a test.
    #[cfg(windows)]
    fn observe_windows_pid_with_command(
        program: &std::path::Path,
        args: &[&str],
        pid: u32,
    ) -> WindowsPidObservation {
        let out = match std::process::Command::new(program).args(args).output() {
            Ok(out) => out,
            Err(error) => {
                return WindowsPidObservation::Unobservable(format!(
                    "could not run {}: {error}",
                    program.display()
                ));
            }
        };
        if !out.status.success() {
            return WindowsPidObservation::Unobservable(format!(
                "{} exited with {}: stdout {:?} stderr {:?}",
                program.display(),
                out.status,
                bounded_excerpt(&out.stdout),
                bounded_excerpt(&out.stderr),
            ));
        }
        parse_tasklist_snapshot(&out.stdout, pid)
    }

    /// Observe `pid` from a full, locale-independent snapshot.
    ///
    /// A full `tasklist` rather than `/FI "PID eq …"`: a filtered query answers
    /// "nothing matched" with a localized sentence, and matching that text is
    /// how a reader ends up depending on the operator's language.
    #[cfg(windows)]
    fn observe_windows_pid(pid: u32) -> WindowsPidObservation {
        let system_root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        observe_windows_pid_with_command(
            &system_root.join(r"System32\tasklist.exe"),
            &["/FO", "CSV", "/NH"],
            pid,
        )
    }

    /// Proof that a pid was observed alive.
    ///
    /// Held across the trigger so the final assertion can only ever be made
    /// about a target that was there — "the pid file existed" is a different
    /// fact, and a tree that was already gone would make the last assertion
    /// true and meaningless.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct WindowsAliveWitness {
        pid: u32,
    }

    fn establish_windows_alive_witness(
        pid: u32,
        observation: WindowsPidObservation,
    ) -> Result<WindowsAliveWitness, String> {
        match observation {
            WindowsPidObservation::Alive => Ok(WindowsAliveWitness { pid }),
            WindowsPidObservation::Gone => Err(format!(
                "canary precondition was not established: grandchild pid {pid} was not \
                 observed alive before the trigger"
            )),
            WindowsPidObservation::Unobservable(reason) => Err(format!(
                "could not observe grandchild pid {pid} before the trigger: {reason} — \
                 this canary proves nothing"
            )),
        }
    }

    fn verify_windows_pid_gone(
        witness: WindowsAliveWitness,
        observation: WindowsPidObservation,
    ) -> Result<(), String> {
        match observation {
            WindowsPidObservation::Gone => Ok(()),
            WindowsPidObservation::Alive => Err(format!(
                "grandchild pid {} should have been killed by Job Object",
                witness.pid
            )),
            WindowsPidObservation::Unobservable(reason) => Err(format!(
                "could not observe grandchild pid {} after termination: {reason} — \
                 this canary proves nothing",
                witness.pid
            )),
        }
    }

    #[cfg(windows)]
    fn require_windows_grandchild_alive(pid: u32) -> WindowsAliveWitness {
        let observation = observe_windows_pid(pid);
        match establish_windows_alive_witness(pid, observation) {
            Ok(witness) => witness,
            Err(why) => panic!("{}", why),
        }
    }

    #[cfg(windows)]
    async fn assert_windows_grandchild_dead(witness: WindowsAliveWitness) {
        // Unchanged settling window: this task fixes what the canary observes,
        // not how long it waits.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let observation = observe_windows_pid(witness.pid);
        if let Err(why) = verify_windows_pid_gone(witness, observation) {
            panic!("{}", why);
        }
    }

    // ── the truth matrix this canary is allowed to answer from ─────────────
    //
    // Pure, so every branch runs on every host instead of only where a Windows
    // runner happens to be. The two that need a real command are gated.

    const IDLE_ROW: &str = "\"System Idle Process\",\"0\",\"Services\",\"0\",\"8 K\"\r\n";

    fn snapshot(rows: &[&str]) -> Vec<u8> {
        rows.concat().into_bytes()
    }

    /// §10 A1: a legal row holding the pid is proof of life.
    #[test]
    fn windows_tasklist_snapshot_finds_the_pid_it_holds() {
        let out = snapshot(&[
            IDLE_ROW,
            "\"PING.EXE\",\"1234\",\"Console\",\"1\",\"1,234 K\"\r\n",
        ]);
        assert_eq!(
            parse_tasklist_snapshot(&out, 1234),
            WindowsPidObservation::Alive
        );
    }

    /// §10 A2: a complete snapshot without it is proof of absence.
    #[test]
    fn windows_tasklist_snapshot_without_the_pid_is_gone() {
        let out = snapshot(&[
            IDLE_ROW,
            "\"PING.EXE\",\"4321\",\"Console\",\"1\",\"9 K\"\r\n",
        ]);
        assert_eq!(
            parse_tasklist_snapshot(&out, 1234),
            WindowsPidObservation::Gone
        );
    }

    /// §10 A3: the pid is a field, not a substring. `123` must not match
    /// `1234` — the check this replaced was `contains(pid.to_string())`.
    #[test]
    fn windows_tasklist_snapshot_does_not_match_a_pid_substring() {
        let out = snapshot(&["\"PING.EXE\",\"1234\",\"Console\",\"1\",\"8 K\"\r\n"]);
        assert_eq!(
            parse_tasklist_snapshot(&out, 123),
            WindowsPidObservation::Gone
        );
    }

    /// §10 A4: the same digits elsewhere in the row are not a pid.
    #[test]
    fn windows_tasklist_snapshot_reads_only_the_pid_field() {
        let out = snapshot(&["\"PING.EXE\",\"9999\",\"Console\",\"1234\",\"1234 K\"\r\n"]);
        assert_eq!(
            parse_tasklist_snapshot(&out, 1234),
            WindowsPidObservation::Gone
        );
    }

    /// §10 A5/A6/A7: a comma inside a field, CRLF, LF, and a BOM.
    #[test]
    fn windows_tasklist_snapshot_handles_real_csv_shapes() {
        let comma = "\"PING.EXE\",\"77\",\"Console\",\"1\",\"1,234,567 K\"\r\n";
        assert_eq!(
            parse_tasklist_snapshot(comma.as_bytes(), 77),
            WindowsPidObservation::Alive
        );
        let bom = format!("\u{feff}{IDLE_ROW}");
        assert_eq!(
            parse_tasklist_snapshot(bom.as_bytes(), 1234),
            WindowsPidObservation::Gone
        );
        let lf_only = "\"PING.EXE\",\"88\",\"Console\",\"1\",\"8 K\"\n";
        assert_eq!(
            parse_tasklist_snapshot(lf_only.as_bytes(), 88),
            WindowsPidObservation::Alive
        );
    }

    /// §10 A8/A9: nothing readable is not "no such process".
    #[test]
    fn windows_tasklist_snapshot_of_nothing_is_unobservable() {
        for empty in [&b""[..], b"   \r\n\t\n"] {
            assert!(
                matches!(
                    parse_tasklist_snapshot(empty, 1234),
                    WindowsPidObservation::Unobservable(_)
                ),
                "{:?}",
                String::from_utf8_lossy(empty)
            );
        }
    }

    /// §10 A10/A11/A12: one unreadable line makes the whole snapshot
    /// unreadable. Seeing some legal rows is not licence to conclude that a pid
    /// is absent.
    #[test]
    fn windows_tasklist_snapshot_with_an_unreadable_line_is_unobservable() {
        let mixed = snapshot(&[
            IDLE_ROW,
            "\"PING.EXE\",\"4321\"\r\n",
            "not a tasklist row\r\n",
        ]);
        assert!(
            matches!(
                parse_tasklist_snapshot(&mixed, 1234),
                WindowsPidObservation::Unobservable(_)
            ),
            "a legal row beside a broken one is not a complete snapshot"
        );
        let bad_pid = snapshot(&["\"PING.EXE\",\"not-a-pid\",\"Console\",\"1\",\"8 K\"\r\n"]);
        assert!(matches!(
            parse_tasklist_snapshot(&bad_pid, 1234),
            WindowsPidObservation::Unobservable(_)
        ));
        let truncated = snapshot(&["\"PING.EXE\",\"4321\",\"Console\r\n"]);
        assert!(matches!(
            parse_tasklist_snapshot(&truncated, 1234),
            WindowsPidObservation::Unobservable(_)
        ));
    }

    /// §10 C: the trigger may only run against a pid observed alive, and the
    /// two ways to fail say which one happened.
    #[test]
    fn windows_alive_witness_requires_an_alive_observation() {
        let witness = establish_windows_alive_witness(1234, WindowsPidObservation::Alive)
            .expect("an observed live pid is the precondition");
        assert_eq!(witness.pid, 1234);

        let gone = establish_windows_alive_witness(1234, WindowsPidObservation::Gone)
            .expect_err("a pid already gone must not establish the precondition");
        assert!(gone.contains("precondition was not established"), "{gone}");

        let blind = establish_windows_alive_witness(
            1234,
            WindowsPidObservation::Unobservable("tasklist could not run".into()),
        )
        .expect_err("an unobservable pid must not establish the precondition");
        assert!(blind.contains("proves nothing"), "{blind}");
    }

    /// §10 D: only `Gone` closes the canary, and an observation that failed is
    /// not evidence of death.
    #[test]
    fn windows_gone_is_the_only_success_after_the_trigger() {
        let witness = WindowsAliveWitness { pid: 1234 };
        assert!(verify_windows_pid_gone(witness, WindowsPidObservation::Gone).is_ok());

        let alive = verify_windows_pid_gone(witness, WindowsPidObservation::Alive)
            .expect_err("a surviving pid is the property being violated");
        assert!(alive.contains("Job Object"), "{alive}");

        let blind = verify_windows_pid_gone(
            witness,
            WindowsPidObservation::Unobservable("tasklist could not run".into()),
        )
        .expect_err("an unobservable pid is not evidence of death");
        assert!(blind.contains("proves nothing"), "{blind}");
    }

    /// §10 B1: an observation that cannot run is `Unobservable`, never `Gone`.
    #[cfg(windows)]
    #[test]
    fn windows_missing_observer_program_is_unobservable() {
        let observation = observe_windows_pid_with_command(
            std::path::Path::new(r"C:\Windows\System32\leveler-no-such-observer.exe"),
            &["/FO", "CSV", "/NH"],
            1234,
        );
        match observation {
            WindowsPidObservation::Unobservable(reason) => {
                assert!(reason.contains("could not run"), "{reason}")
            }
            other => panic!(
                "a missing observer must not answer about the pid: {:?}",
                other
            ),
        }
    }

    /// §10 B2: a non-zero exit is `Unobservable`, never `Gone`. Real command,
    /// not a mock.
    #[cfg(windows)]
    #[test]
    fn windows_failed_observer_exit_is_unobservable() {
        let system_root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let cmd = system_root.join(r"System32\cmd.exe");
        let observation = observe_windows_pid_with_command(&cmd, &["/D", "/C", "exit 7"], 1234);
        match observation {
            WindowsPidObservation::Unobservable(reason) => {
                assert!(reason.contains("exited with"), "{reason}")
            }
            other => panic!(
                "a failed observer must not answer about the pid: {:?}",
                other
            ),
        }
    }

    #[test]
    fn process_tree_capability_is_job() {
        assert!(crate::process_tree_backend_available());
        assert_eq!(
            crate::probe_sandbox_capabilities().process_tree,
            crate::ProcessTreeCapability::Job
        );
    }

    #[test]
    fn map_windows_job_spawn_error_types_not_found_as_spawn() {
        let err = map_windows_job_spawn_error(
            "missing.exe",
            std::io::Error::new(std::io::ErrorKind::NotFound, "not found"),
        );
        assert!(matches!(err, ProcessError::Spawn { .. }), "{err:?}");
    }

    #[test]
    fn map_windows_job_spawn_error_types_other_as_process_tree_setup() {
        let err = map_windows_job_spawn_error(
            "tool.exe",
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "job assign denied"),
        );
        match err {
            ProcessError::ProcessTreeSetup(msg) => {
                assert!(msg.contains("Job Object"), "{msg}");
                assert!(msg.contains("tool.exe"), "{msg}");
            }
            other => panic!("expected ProcessTreeSetup, got {other:?}"),
        }
    }

    /// Prove the same mapping the Windows `CommandRunner::run` path uses is
    /// what constructs `ProcessTreeSetup` for non-NotFound wrap failures.
    #[test]
    fn process_tree_setup_comes_from_job_spawn_mapping() {
        let err = map_windows_job_spawn_error(
            "cmd",
            std::io::Error::other("AssignProcessToJobObject failed"),
        );
        assert!(
            matches!(err, ProcessError::ProcessTreeSetup(_)),
            "CommandRunner Windows path uses this mapping: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("process-tree") || msg.contains("Job"), "{msg}");
    }

    #[test]
    fn process_tree_setup_error_display_is_stable() {
        let err = ProcessError::ProcessTreeSetup("job create failed".into());
        let msg = err.to_string();
        assert!(msg.contains("process-tree") || msg.contains("Job"), "{msg}");
        assert!(matches!(err, ProcessError::ProcessTreeSetup(_)));
    }

    // ---- verification build state -----------------------------------------
    //
    // A verification check answers one question: does THIS source build? Its
    // verdict may only come from the sources it was asked about, so the check
    // must (a) not depend on build state another project owns, and (b) not let
    // a cache called "fresh" stand in for a tree that changed.

    /// One Rust project plus a runner whose inherited `CARGO_TARGET_DIR` the
    /// caller chooses. The workspace lives outside the shared temp grant, so a
    /// writable-roots denial can only come from the path under test.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn verify_build_fixture(
        inherited_target: Option<&Path>,
        base: &Path,
    ) -> (PathBuf, CommandRunner) {
        let workspace = base.join("project");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"verify-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(workspace.join("src/main.rs"), "fn main() {}\n").unwrap();
        let host_cargo = base.join("host-cargo");
        std::fs::create_dir_all(&host_cargo).unwrap();
        let mut variables: Vec<_> = std::env::vars_os()
            .filter(|(name, _)| {
                name != "CARGO_HOME"
                    && name != "RUSTC_WRAPPER"
                    && name != "RUSTC_WORKSPACE_WRAPPER"
                    && name != "CARGO_TARGET_DIR"
                    && name != "CARGO_BUILD_TARGET_DIR"
            })
            .collect();
        variables.push(("CARGO_HOME".into(), host_cargo.into_os_string()));
        if let Some(target) = inherited_target {
            variables.push(("CARGO_TARGET_DIR".into(), target.as_os_str().to_owned()));
        }
        variables.push(("LEVELER_HOME".into(), base.join("home").into_os_string()));
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            variables,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        ));
        (workspace, CommandRunner::with_environment(environment))
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn broken_main(workspace: &Path) {
        std::fs::write(
            workspace.join("src/main.rs"),
            "fn main() { this is not rust }\n",
        )
        .unwrap();
    }

    /// A shared `CARGO_TARGET_DIR` outside the workspace is the user's own
    /// build preference, not a verification input. It must never decide the
    /// verdict — and it must never make a clean tree fail for lack of write
    /// permission to somebody else's cache directory.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_inherited_target_dir_outside_the_workspace_cannot_fail_a_clean_build() {
        let base = private_home_fixture();
        let shared = base.path().join("shared-target");
        std::fs::create_dir_all(&shared).unwrap();
        let (workspace, runner) = verify_build_fixture(Some(&shared), base.path());
        let output = verify_build(&workspace, &runner).await;
        assert!(
            output.success(),
            "a clean tree must build regardless of an inherited target dir: {output:?}"
        );
    }

    /// The same inherited directory must not lend its state to a broken tree
    /// either: two projects sharing one cache keep their own verdicts.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn two_projects_sharing_one_inherited_target_dir_keep_their_own_verdicts() {
        let base = private_home_fixture();
        let shared = base.path().join("shared-target");
        std::fs::create_dir_all(&shared).unwrap();
        let clean_base = base.path().join("clean");
        let broken_base = base.path().join("broken");
        std::fs::create_dir_all(&clean_base).unwrap();
        std::fs::create_dir_all(&broken_base).unwrap();
        let (clean, clean_runner) = verify_build_fixture(Some(&shared), &clean_base);
        let (broken, broken_runner) = verify_build_fixture(Some(&shared), &broken_base);
        broken_main(&broken);

        let clean_output = verify_build(&clean, &clean_runner).await;
        let broken_output = verify_build(&broken, &broken_runner).await;
        assert!(
            clean_output.success(),
            "the clean project must build: {clean_output:?}"
        );
        assert!(
            !broken_output.success(),
            "the broken project must not borrow the clean project's success: {broken_output:?}"
        );
    }

    /// A build cache decides "fresh" from file mtimes, not file contents. A
    /// file whose content changed but whose mtime did not move forward — a
    /// checkout, a restored backup, an editor's atomic save, a filesystem with
    /// a coarse clock — would let the cache answer for a tree it never
    /// compiled. A verification must never report that as a success.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_broken_source_with_an_older_mtime_still_fails_the_gate() {
        let base = private_home_fixture();
        let (workspace, runner) = verify_build_fixture(None, base.path());
        let source = workspace.join("src/main.rs");
        let clean = verify_build(&workspace, &runner).await;
        assert!(clean.success(), "the fixture must build first: {clean:?}");
        let original = std::fs::metadata(&source).unwrap();

        broken_main(&workspace);
        let handle = std::fs::File::open(&source).unwrap();
        handle
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(original.modified().unwrap())
                    .set_accessed(original.accessed().unwrap()),
            )
            .unwrap();
        drop(handle);

        let output = verify_build(&workspace, &runner).await;
        assert!(
            !output.success(),
            "a broken source must fail the gate even when its mtime predates the artifacts: {output:?}"
        );
        assert!(
            output.stderr.contains("not rust") && output.stderr.contains("main.rs"),
            "the verdict must come from recompiling the current source, not from a denial: {output:?}"
        );
    }

    /// The negative case is only evidence when the compiler actually judged
    /// the file: an environment that stops `cargo` from running must not be
    /// mistaken for "the build failed" either.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_compile_failure_names_the_current_source() {
        let base = private_home_fixture();
        let shared = base.path().join("shared-target");
        std::fs::create_dir_all(&shared).unwrap();
        let (workspace, runner) = verify_build_fixture(Some(&shared), base.path());
        broken_main(&workspace);
        let output = verify_build(&workspace, &runner).await;
        assert!(!output.success(), "{output:?}");
        assert!(
            output.stderr.contains("not rust") && output.stderr.contains("main.rs"),
            "the failure must come from compiling the current source: {output:?}"
        );
    }

    /// Editing the source and verifying again must judge the edit.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_source_edited_between_checks_is_recompiled() {
        let base = private_home_fixture();
        let (workspace, runner) = verify_build_fixture(None, base.path());
        assert!(verify_build(&workspace, &runner).await.success());
        broken_main(&workspace);
        let broken = verify_build(&workspace, &runner).await;
        assert!(!broken.success(), "{broken:?}");
        std::fs::write(workspace.join("src/main.rs"), "fn main() {}\n").unwrap();
        let fixed = verify_build(&workspace, &runner).await;
        assert!(fixed.success(), "{fixed:?}");
    }

    /// A verification check reports the exit code it observed, and a timeout
    /// or cancellation is never a pass.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_verification_check_reports_the_exit_code_it_saw() {
        let base = private_home_fixture();
        let (workspace, runner) = verify_build_fixture(None, base.path());
        let mut request = process_request_for_verify_check(
            "sh",
            vec!["-c".into(), "exit 3".into()],
            workspace.clone(),
            VerifyNetworkPolicy::InheritSession,
        );
        request.timeout = Duration::from_secs(30);
        let output = runner.run(request, CancellationToken::new()).await.unwrap();
        assert_eq!(output.exit_code, Some(3), "{output:?}");
        assert!(!output.success() && !output.timed_out);

        let mut slow = process_request_for_verify_check(
            "sh",
            vec!["-c".into(), "sleep 30".into()],
            workspace.clone(),
            VerifyNetworkPolicy::InheritSession,
        );
        slow.timeout = Duration::from_millis(300);
        let timed_out = runner.run(slow, CancellationToken::new()).await.unwrap();
        assert!(timed_out.timed_out && !timed_out.success(), "{timed_out:?}");

        let cancel = CancellationToken::new();
        let cancel_child = cancel.clone();
        let workspace_for_task = workspace.clone();
        let runner_for_task = CommandRunner::with_environment(runner.environment.clone());
        let task = tokio::spawn(async move {
            let mut request = process_request_for_verify_check(
                "sh",
                vec!["-c".into(), "sleep 30".into()],
                workspace_for_task,
                VerifyNetworkPolicy::InheritSession,
            );
            request.timeout = Duration::from_secs(60);
            runner_for_task.run(request, cancel_child).await
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancel.cancel();
        let cancelled = task.await.unwrap();
        assert!(
            !matches!(cancelled, Ok(ref output) if output.success()),
            "a cancelled check must not look like a pass: {cancelled:?}"
        );
    }
}

#[cfg(all(test, unix))]
mod streaming_tests {
    use super::*;

    /// The streaming contract: chunks arrive WHILE the child runs, not after
    /// it exits, and stderr is tagged separately from stdout.
    #[tokio::test]
    async fn a_slow_live_observer_cannot_retain_unbounded_output() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let mut request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "head -c 2097152 /dev/zero".into()],
            std::env::temp_dir(),
        );
        request.max_output_bytes = 1024;
        let output = CommandRunner::new()
            .run_streaming(request, CancellationToken::new(), tx)
            .await
            .unwrap();
        let mut queued_bytes = 0;
        while let Ok(chunk) = rx.try_recv() {
            queued_bytes += chunk.text.len();
        }
        assert!(
            queued_bytes <= 64 * 16 * 1024,
            "live queue retained {queued_bytes} bytes"
        );
        assert!(output.truncated);
    }

    #[tokio::test]
    async fn run_streaming_delivers_output_before_exit() {
        let runner = CommandRunner::new();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let request = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "echo line1; echo err1 1>&2; sleep 2; echo line2".into(),
            ],
            std::env::temp_dir(),
        );
        let handle = tokio::spawn({
            async move {
                runner
                    .run_streaming(request, CancellationToken::new(), tx)
                    .await
            }
        });
        // line1 must arrive well before the child's 2s sleep finishes.
        let first = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .expect("a chunk arrived while the child was still running")
            .expect("channel open");
        assert_eq!(first.stream, OutputStream::Stdout);
        assert!(first.text.contains("line1"), "{first:?}");
        // stderr is tagged as stderr.
        let mut saw_err = false;
        let mut saw_line2 = false;
        while let Some(chunk) = rx.recv().await {
            if chunk.stream == OutputStream::Stderr && chunk.text.contains("err1") {
                saw_err = true;
            }
            if chunk.text.contains("line2") {
                saw_line2 = true;
            }
        }
        assert!(saw_err, "stderr chunk tagged and delivered");
        assert!(saw_line2, "output after the sleep still arrives");
        let output = handle.await.unwrap().expect("run completed");
        assert_eq!(output.exit_code, Some(0));
        assert!(output.stdout.contains("line1") && output.stdout.contains("line2"));
    }

    /// The foreground driver can hand the exact running process to a new
    /// owner: same pid/process group, both pipes keep streaming, and the
    /// terminal facts are produced by the adopter rather than a respawn.
    #[cfg(unix)]
    #[tokio::test]
    async fn handoff_keeps_the_same_process_and_streams_after_transfer() {
        let runner = CommandRunner::new();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let handoff = CancellationToken::new();
        let request = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "echo before; sleep 1; echo after; sleep 0.2".into(),
            ],
            std::env::temp_dir(),
        );
        let run = tokio::spawn({
            let handoff = handoff.clone();
            let runner = runner.clone();
            async move {
                runner
                    .run_streaming_handoff(request, CancellationToken::new(), tx, handoff)
                    .await
            }
        });
        let first = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .expect("output before handoff")
            .expect("channel open");
        assert!(first.text.contains("before"), "{first:?}");

        handoff.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("handoff returned")
            .expect("driver task");
        let StreamOutcome::HandedOff(parts) = outcome else {
            panic!("a live process must hand off, not complete or respawn");
        };
        let parts = *parts;
        let pgid = parts.process.identity().pgid();
        assert!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pgid), None).is_ok(),
            "the handed-off process group is still alive"
        );

        let consumer = tokio::spawn(async move {
            let mut live = String::new();
            while let Some(chunk) = rx.recv().await {
                live.push_str(&chunk.text);
            }
            live
        });
        let output = runner
            .finish_handoff(parts, CancellationToken::new())
            .await
            .expect("handed-off process completes");
        let live = consumer.await.expect("live consumer");
        assert_eq!(output.exit_code, Some(0));
        assert!(output.stdout.contains("before") && output.stdout.contains("after"));
        assert!(
            live.contains("after"),
            "output produced after the transfer still streams: {live:?}"
        );
    }

    /// Cancellation and a handoff request may race. Cancellation wins: a stop
    /// that was already requested must never be converted into background work.
    #[tokio::test]
    async fn cancellation_beats_a_simultaneous_handoff_request() {
        let runner = CommandRunner::new();
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let cancel = CancellationToken::new();
        let handoff = CancellationToken::new();
        cancel.cancel();
        handoff.cancel();
        let request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 30".into()],
            std::env::temp_dir(),
        );
        let outcome = runner
            .run_streaming_handoff(request, cancel, tx, handoff)
            .await;
        match outcome {
            StreamOutcome::Completed(Err(ProcessError::Cancelled)) => {}
            StreamOutcome::Completed(other) => {
                panic!("cancellation must win over handoff: {other:?}")
            }
            StreamOutcome::HandedOff(_) => {
                panic!("cancellation must never hand a process to a longer-lived owner")
            }
        }
    }

    /// The exact capture keeps every byte of each stream, plus a combined copy
    /// in the order the readers observed it. The combined copy is what a
    /// complete "Copy Output" consumes: the bounded in-memory tail may have
    /// dropped bytes, and concatenating the two streams afterwards would
    /// invent an ordering the process never produced.
    #[tokio::test]
    async fn the_tee_keeps_each_stream_exact_and_a_combined_copy() {
        let directory = tempfile::tempdir().unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let mut request = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                "yes out | head -c 300000; printf 'err-line\\n' 1>&2".into(),
            ],
            std::env::temp_dir(),
        );
        request.max_output_bytes = 4096;
        let outcome = CommandRunner::new()
            .run_streaming_handoff_tee(
                request,
                CancellationToken::new(),
                tx,
                CancellationToken::new(),
                Some(OutputTee {
                    directory: directory.path().to_path_buf(),
                }),
            )
            .await;
        let StreamOutcome::Completed(Ok(output)) = outcome else {
            panic!("the process must complete successfully");
        };
        assert!(
            output.live_dropped_bytes > 0,
            "the live receiver was not drained, so bytes must have been dropped"
        );

        let stdout = std::fs::read(directory.path().join("stdout.log")).expect("stdout capture");
        let stderr = std::fs::read(directory.path().join("stderr.log")).expect("stderr capture");
        let combined =
            std::fs::read(directory.path().join("combined.log")).expect("combined capture");
        assert_eq!(stdout.len(), 300_000, "every stdout byte is on disk");
        assert!(stdout.starts_with(b"out\n"), "capture starts at byte zero");
        assert_eq!(stderr, b"err-line\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(directory.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "a capture directory is owner-only");
            for name in ["stdout.log", "stderr.log", "combined.log"] {
                let mode = std::fs::metadata(directory.path().join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, "{name} is owner-only");
            }
        }
        assert_eq!(
            combined.len(),
            stdout.len() + stderr.len(),
            "the combined copy loses no byte from either stream"
        );
        let combined_text = String::from_utf8_lossy(&combined);
        assert!(
            combined_text.contains("err-line\n"),
            "stderr is present in the combined copy"
        );
        for name in ["stdout.meta.json", "stderr.meta.json", "combined.meta.json"] {
            let meta = std::fs::read_to_string(directory.path().join(name)).expect(name);
            assert!(
                meta.contains("\"complete\":true"),
                "{name} must report a finished copy: {meta}"
            );
        }
    }

    /// 10 MiB is the product's stated worst case. The exact capture must hold
    /// every byte even though the in-memory result is capped far below it.
    #[tokio::test]
    async fn the_tee_captures_ten_megabytes_without_dropping() {
        const SIZE: usize = 10 * 1024 * 1024;
        let directory = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let consumer = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let request = ProcessRequest::new(
            "sh",
            vec![
                "-c".into(),
                format!(
                    "yes 'FILL-0123456789-abcdefghijklmnopqrstuvwxyz' | head -c {SIZE}; \
                     printf '\\nTAIL-10M\\n'; true"
                ),
            ],
            std::env::temp_dir(),
        );
        let started = std::time::Instant::now();
        let outcome = CommandRunner::new()
            .run_streaming_handoff_tee(
                request,
                CancellationToken::new(),
                tx,
                CancellationToken::new(),
                Some(OutputTee {
                    directory: directory.path().to_path_buf(),
                }),
            )
            .await;
        let elapsed = started.elapsed();
        eprintln!("10 MiB tee capture took {elapsed:?}");
        consumer.await.expect("live consumer");
        let StreamOutcome::Completed(Ok(output)) = outcome else {
            panic!("the process must complete successfully");
        };
        assert!(output.truncated, "the in-memory result stays capped");
        let stdout = std::fs::read(directory.path().join("stdout.log")).expect("stdout capture");
        assert_eq!(stdout.len(), SIZE + "TAIL-10M\n".len() + 1);
        assert!(stdout.ends_with(b"\nTAIL-10M\n"));
        let combined =
            std::fs::read(directory.path().join("combined.log")).expect("combined capture");
        assert_eq!(combined.len(), stdout.len());
        assert!(combined.ends_with(b"\nTAIL-10M\n"));
    }

    /// Cancellation during streaming kills the tree and returns Cancelled.
    #[tokio::test]
    async fn run_streaming_cancel_terminates() {
        let runner = CommandRunner::new();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let cancel = CancellationToken::new();
        let request = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "echo started; sleep 30".into()],
            std::env::temp_dir(),
        );
        let handle = {
            let cancel = cancel.clone();
            tokio::spawn(async move { runner.run_streaming(request, cancel, tx).await })
        };
        let first = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .expect("started chunk")
            .expect("open");
        assert!(first.text.contains("started"));
        let begun = std::time::Instant::now();
        cancel.cancel();
        let result = handle.await.unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)), "{result:?}");
        assert!(
            begun.elapsed() < Duration::from_secs(4),
            "cancel returned within the kill bound"
        );
    }
}

#[cfg(test)]
mod write_scope_tests {
    use super::*;
    use crate::windows_sandbox::FilesystemIntent;

    fn req() -> ProcessRequest {
        ProcessRequest::new("echo", vec![], PathBuf::from("/ws"))
    }

    /// PR 3. The request carries the boundary itself; nothing else.
    #[test]
    fn a_fresh_request_is_unrestricted() {
        assert_eq!(req().write_scope, WriteScope::Unrestricted);
    }

    /// The Windows contract is derived, never chosen: a `None` scope anchors
    /// its read-only intent on the cwd, a `Workspace` scope names its root.
    #[test]
    fn filesystem_intent_derives_from_the_write_scope() {
        let mut r = req();
        assert_eq!(r.filesystem_intent(), FilesystemIntent::Unrestricted);

        r.write_scope = WriteScope::Workspace {
            root: PathBuf::from("/ws"),
        };
        assert_eq!(
            r.filesystem_intent(),
            FilesystemIntent::WorkspaceWrite {
                write_root: PathBuf::from("/ws"),
            }
        );

        r.write_scope = WriteScope::None;
        assert_eq!(
            r.filesystem_intent(),
            FilesystemIntent::ReadOnly {
                read_roots: vec![PathBuf::from("/ws")],
            }
        );
    }
}

/// PR 4: one spawn path for every command.
#[cfg(all(test, unix))]
mod managed_runner_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    fn ws() -> tempfile::TempDir {
        tempfile::tempdir().expect("workspace")
    }

    #[tokio::test]
    async fn spawn_wait_and_read_stdout() {
        let dir = ws();
        let req = ProcessRequest::new("echo", vec!["managed-ok".into()], dir.path().to_path_buf());
        let mut proc = CommandRunner::new().spawn(&req).await.expect("spawn");
        let mut out = String::new();
        proc.take_stdout()
            .expect("stdout pipe")
            .read_to_string(&mut out)
            .await
            .unwrap();
        let status = proc.wait().await.expect("wait");
        assert!(status.success(), "{status:?}");
        assert_eq!(out.trim(), "managed-ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pty_request_is_a_real_terminal() {
        let dir = ws();
        let mut req = ProcessRequest::new(
            "/bin/sh",
            vec!["-c".into(), "test -t 0 && test -t 1 && stty size".into()],
            dir.path().to_path_buf(),
        );
        req.unrestricted_execution = true;
        let mut value = serde_json::to_value(req).unwrap();
        value["pty"] = serde_json::json!({"cols": 91, "rows": 37});
        let req = serde_json::from_value(value).unwrap();
        let mut process = CommandRunner::new().spawn(&req).await.expect("spawn");
        let master = process.take_pty().expect("PTY master");
        let reader = tokio::spawn(async move {
            let mut output = Vec::new();
            let mut bytes = [0u8; 1024];
            while let Ok(n) = master.read(&mut bytes).await {
                if n == 0 {
                    break;
                }
                output.extend_from_slice(&bytes[..n]);
            }
            output
        });
        assert!(
            tokio::time::timeout(Duration::from_secs(5), process.wait())
                .await
                .expect("PTY exit deadline")
                .unwrap()
                .success(),
            "PTY request must attach a real terminal to stdin/stdout"
        );
        assert!(String::from_utf8_lossy(&reader.await.unwrap()).contains("37 91"));
    }

    /// The foreground `!command` path: a real PTY, the person's bytes go to
    /// the child exactly once, output is terminal bytes (not decoded text),
    /// and the exit status is the child's.
    #[tokio::test]
    async fn pty_streaming_forwards_input_and_reports_the_exit_code() {
        let dir = ws();
        let mut req = ProcessRequest::new(
            "/bin/sh",
            vec![
                "-c".into(),
                "printf 'Name: '; IFS= read -r line; printf 'got:%s' \"$line\"; exit 3".into(),
            ],
            dir.path().to_path_buf(),
        );
        req.unrestricted_execution = true;
        req.pty = Some(PtySize { cols: 80, rows: 24 });
        let (chunks_tx, mut chunks_rx) = tokio::sync::mpsc::channel(16);
        let (input_tx, input_rx) = tokio::sync::mpsc::channel(4);
        let runner = tokio::spawn(async move {
            CommandRunner::new()
                .run_pty_streaming(req, CancellationToken::new(), chunks_tx, input_rx)
                .await
        });
        input_tx
            .send(PtyInput::Write(b"hello\n".to_vec()))
            .await
            .unwrap();
        drop(input_tx);
        let mut output = Vec::new();
        while let Some(chunk) = chunks_rx.recv().await {
            output.extend(chunk);
        }
        let result = runner.await.unwrap().expect("interactive PTY run");
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("Name:"), "{text:?}");
        assert!(text.contains("got:hello"), "{text:?}");
        assert_eq!(result.exit_code, Some(3));
        assert!(
            result.stdout.is_empty() && result.stderr.is_empty(),
            "interactive terminal bytes must not become a retained text capture"
        );
    }

    /// Resizing the person's terminal reaches the child's PTY, so full-screen
    /// programs see the real window size.
    #[tokio::test]
    async fn pty_streaming_resizes_the_child_terminal() {
        let dir = ws();
        let mut req = ProcessRequest::new(
            "/bin/sh",
            vec!["-c".into(), "IFS= read -r _; stty size".into()],
            dir.path().to_path_buf(),
        );
        req.unrestricted_execution = true;
        req.pty = Some(PtySize { cols: 80, rows: 24 });
        let (chunks_tx, mut chunks_rx) = tokio::sync::mpsc::channel(16);
        let (input_tx, input_rx) = tokio::sync::mpsc::channel(4);
        let runner = tokio::spawn(async move {
            CommandRunner::new()
                .run_pty_streaming(req, CancellationToken::new(), chunks_tx, input_rx)
                .await
        });
        input_tx
            .send(PtyInput::Resize(PtySize { cols: 91, rows: 37 }))
            .await
            .unwrap();
        input_tx
            .send(PtyInput::Write(b"\n".to_vec()))
            .await
            .unwrap();
        drop(input_tx);
        let mut output = Vec::new();
        while let Some(chunk) = chunks_rx.recv().await {
            output.extend(chunk);
        }
        let result = runner.await.unwrap().expect("interactive PTY run");
        assert_eq!(result.exit_code, Some(0));
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("37 91"), "{text:?}");
    }

    /// Cancelling an interactive execution terminates the whole session, not
    /// just the direct child, and reports the cancellation as such.
    #[tokio::test]
    async fn pty_streaming_cancel_terminates_the_terminal_session() {
        let dir = ws();
        let mut req = ProcessRequest::new(
            "/bin/sh",
            vec!["-c".into(), "sleep 30 & sleep 30".into()],
            dir.path().to_path_buf(),
        );
        req.unrestricted_execution = true;
        req.pty = Some(PtySize { cols: 80, rows: 24 });
        let (chunks_tx, _chunks_rx) = tokio::sync::mpsc::channel(16);
        let (_input_tx, input_rx) = tokio::sync::mpsc::channel(4);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let runner = tokio::spawn(async move {
            CommandRunner::new()
                .run_pty_streaming(req, token, chunks_tx, input_rx)
                .await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(10), runner)
            .await
            .expect("cancel deadline")
            .unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)), "{result:?}");
    }

    /// The transcript env contract: a color-capable `TERM` must never leak
    /// into a child, because tools that probe `tput colors` (shunit2 and
    /// friends) then emit ANSI escape sequences even into a redirected file,
    /// and the agent later greps that file. `TERM` is pinned to `dumb` so
    /// color detection is off at the source.
    #[tokio::test]
    async fn child_environment_pins_term_to_dumb() {
        use std::ffi::OsString;
        let dir = ws();
        // A color-capable TERM in the parent snapshot is the exact leak the
        // transcript must not see: without the pin, `sh -c 'printf %s "$TERM"'`
        // echoes the captured `xterm-256color` and color-probing tools emit ANSI.
        let env = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vec![
                (OsString::from("TERM"), OsString::from("xterm-256color")),
                (
                    OsString::from("PATH"),
                    OsString::from(std::env::var("PATH").unwrap_or_default()),
                ),
            ],
            dir.path().to_path_buf(),
            std::env::temp_dir(),
        ));
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "printf %s \"$TERM\"".into()],
            dir.path().to_path_buf(),
        );
        let mut proc = CommandRunner::with_environment(env)
            .spawn(&req)
            .await
            .expect("spawn");
        let mut out = String::new();
        proc.take_stdout()
            .expect("stdout pipe")
            .read_to_string(&mut out)
            .await
            .unwrap();
        let status = proc.wait().await.expect("wait");
        assert!(status.success(), "{status:?}");
        assert_eq!(
            out, "dumb",
            "TERM must be pinned to dumb so color-detecting tools emit no ANSI"
        );
    }

    /// The acceptance the plan names: after `terminate_tree` returns, the
    /// child AND its grandchildren are gone — not just the direct child.
    #[tokio::test]
    async fn terminate_tree_leaves_no_grandchild_behind() {
        use nix::sys::signal::killpg;
        use nix::unistd::Pid;
        let dir = ws();
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 30 & sleep 30".into()],
            dir.path().to_path_buf(),
        );
        let mut proc = CommandRunner::new().spawn(&req).await.expect("spawn");
        let group = Pid::from_raw(proc.identity().pgid());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            killpg(group, None).is_ok(),
            "group must be alive before terminate"
        );

        proc.terminate_tree().await;
        let _ = proc.wait().await;
        // The whole group must be gone: signal 0 to an empty group is ESRCH.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            killpg(group, None).is_err(),
            "process group still has members after terminate_tree"
        );
    }

    /// `ProcessIdentity` is enough to kill the tree after the registry's
    /// reaper has taken the process — the path the background registry uses.
    #[tokio::test]
    async fn identity_kill_tree_works_without_the_process_handle() {
        use nix::sys::signal::killpg;
        use nix::unistd::Pid;
        let dir = ws();
        let req = ProcessRequest::new(
            "sh",
            vec!["-c".into(), "sleep 30 & sleep 30".into()],
            dir.path().to_path_buf(),
        );
        let mut proc = CommandRunner::new().spawn(&req).await.expect("spawn");
        let identity = proc.identity();
        let group = Pid::from_raw(identity.pgid());
        let waiter = tokio::spawn(async move { proc.wait().await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        identity.terminate_tree().await;
        let _ = waiter.await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(killpg(group, None).is_err(), "group survived identity kill");
    }

    /// A `Workspace` root is canonical, so on Windows it is spelled verbatim.
    /// Only the verbatim prefix may be removed: a real UNC share is a
    /// different path, and turning one into the other would be a scope change
    /// dressed as a formatting fix.
    #[cfg(windows)]
    #[test]
    fn a_verbatim_workspace_path_becomes_a_working_directory_a_shell_accepts() {
        assert_eq!(
            child_working_directory(Path::new(r"\\?\C:\Users\runneradmin\AppData\Local\Temp\ws")),
            Path::new(r"C:\Users\runneradmin\AppData\Local\Temp\ws")
        );
        assert_eq!(
            child_working_directory(Path::new(r"\\?\UNC\server\share\ws")),
            Path::new(r"\\server\share\ws")
        );
        // Spaces are a path's own business; nothing here re-quotes them.
        assert_eq!(
            child_working_directory(Path::new(r"\\?\C:\Program Files\my repo")),
            Path::new(r"C:\Program Files\my repo")
        );
        // Already-plain paths, including a real UNC share, are left alone.
        for plain in [r"C:\ws", r"\\server\share\ws", r"\\?\Volume{1}\ws"] {
            assert_eq!(child_working_directory(Path::new(plain)), Path::new(plain));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_posix_working_directory_is_passed_through_unchanged() {
        let path = Path::new("/tmp/leveler ws");
        assert_eq!(child_working_directory(path), path);
    }

    /// The behavioural half of the same rule, and the shape the leveler-agent
    /// failures had: a command whose tool exists only relative to the
    /// workspace reads as a missing tool when `cmd.exe` refuses the directory
    /// and silently starts somewhere else. A relative `type` is the smallest
    /// proof the child really began in the canonical workspace root.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_command_runs_in_the_canonicalized_workspace_root() {
        let dir = tempfile::tempdir().expect("ws");
        std::fs::write(dir.path().join("marker.txt"), "found-me").unwrap();
        let workspace = crate::Workspace::new(dir.path()).expect("workspace");
        assert!(
            workspace.root().to_string_lossy().starts_with(r"\\?\"),
            "the workspace root is expected to be verbatim on Windows: {}",
            workspace.root().display()
        );
        let runner =
            CommandRunner::with_environment(std::sync::Arc::new(leveler_core::EnvSnapshot::new(
                std::env::vars_os(),
                std::env::current_dir().unwrap_or_default(),
                std::env::temp_dir(),
            )));
        let req = ProcessRequest::new(
            "cmd",
            vec!["/C".into(), "type marker.txt".into()],
            workspace.root().to_path_buf(),
        );
        let out = runner
            .run(req, CancellationToken::new())
            .await
            .expect("spawn");
        assert!(
            out.stdout.contains("found-me"),
            "the child must start in the workspace root: stdout={:?} stderr={:?} exit={:?}",
            out.stdout,
            out.stderr,
            out.exit_code
        );
    }

    /// A read-only seat cannot be given the user's home (or an ancestor) as its
    /// task root: that tree contains credential stores the role must not read.
    /// The spawn refuses before launching anything.
    #[tokio::test]
    async fn a_read_confined_root_that_contains_the_home_is_refused() {
        let home = tempfile::tempdir().expect("home");
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            vec![(
                std::ffi::OsString::from("HOME"),
                home.path().as_os_str().to_owned(),
            )],
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        ));
        let runner = CommandRunner::with_environment(environment);
        let mut request = ProcessRequest::new(
            "echo",
            vec!["should-not-run".into()],
            home.path().to_path_buf(),
        );
        request.write_scope = WriteScope::None;
        request.read_scope = crate::ReadScope::confined([home.path().to_path_buf()]);
        match runner.spawn(&request).await {
            Err(ProcessError::SandboxPolicy(message)) => {
                assert!(message.contains("home"), "{message}");
            }
            Err(other) => panic!("unexpected error: {other:?}"),
            Ok(_) => panic!("a home task root must be refused"),
        }
    }

    /// An empty or relative HOME cannot identify the credential stores a
    /// read-only seat must not reach. It is as unknown as a missing one, and
    /// the spawn must refuse rather than run with the home guard skipped.
    #[tokio::test]
    async fn a_read_confined_spawn_with_an_unusable_home_is_refused() {
        let workspace = tempfile::tempdir().expect("workspace");
        for home in ["", "relative/home"] {
            let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
                vec![(
                    std::ffi::OsString::from("HOME"),
                    std::ffi::OsString::from(home),
                )],
                std::env::current_dir().unwrap_or_default(),
                std::env::temp_dir(),
            ));
            let runner = CommandRunner::with_environment(environment);
            let mut request = ProcessRequest::new(
                "echo",
                vec!["should-not-run".into()],
                workspace.path().to_path_buf(),
            );
            request.write_scope = WriteScope::None;
            request.read_scope = crate::ReadScope::confined([workspace.path().to_path_buf()]);
            match runner.spawn(&request).await {
                Err(ProcessError::SandboxPolicy(message)) => assert!(
                    message.contains("HOME") || message.contains("home"),
                    "home {home:?}: {message}"
                ),
                Err(other) => panic!("home {home:?}: unexpected error: {other:?}"),
                Ok(_) => panic!("home {home:?}: an unusable home must be refused"),
            }
        }
    }

    /// A self-consistent `.git`/`gitdir`/`commondir` chain names a real
    /// worktree admin directory, but it is derived from workspace content,
    /// not from the host's task object. It must pass the same broad/credential
    /// filter as other derived roots; otherwise a planted pointer can widen a
    /// read-only seat to the user's home.
    #[test]
    fn a_git_metadata_root_cannot_widen_the_read_allowlist_to_home() {
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let admin = home.path().join("worktrees/wt");
        std::fs::create_dir_all(&admin).expect("admin");
        std::fs::write(
            workspace.path().join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .expect("pointer");
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", workspace.path().join(".git").display()),
        )
        .expect("back reference");
        std::fs::write(
            admin.join("commondir"),
            format!("{}\n", home.path().display()),
        )
        .expect("common dir");

        let git_roots = read_allowlist::git_metadata_roots(workspace.path());
        let home_canonical = home.path().canonicalize().expect("home resolves");
        assert!(
            git_roots.iter().any(|root| root == &home_canonical),
            "the fixture must reach the home common dir: {git_roots:?}"
        );
        let environment = leveler_core::EnvSnapshot::new(
            vec![(
                std::ffi::OsString::from("HOME"),
                home.path().as_os_str().to_owned(),
            )],
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        );
        let roots = confined_read_roots_for(
            &[workspace.path().to_path_buf()],
            &git_roots,
            &[],
            &environment,
        );
        assert!(
            !roots.iter().any(|root| root == &home_canonical),
            "a derived git root must not widen the allowlist to home: {roots:?}"
        );
    }

    /// Without HOME/USERPROFILE the home guard cannot tell a workspace from
    /// the user's credential tree. That is an unknown boundary, not an absent
    /// one: the spawn must fail closed instead of silently dropping the guard.
    #[tokio::test]
    async fn a_read_confined_command_without_a_known_home_is_refused() {
        let workspace = tempfile::tempdir().expect("workspace");
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            Vec::new(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        ));
        let runner = CommandRunner::with_environment(environment);
        let mut request = ProcessRequest::new(
            "echo",
            vec!["should-not-run".into()],
            workspace.path().to_path_buf(),
        );
        request.write_scope = WriteScope::None;
        request.read_scope = crate::ReadScope::confined([workspace.path().to_path_buf()]);
        match runner.spawn(&request).await {
            Err(ProcessError::SandboxPolicy(message)) => {
                assert!(message.contains("HOME"), "{message}");
            }
            Err(other) => panic!("unexpected error: {other:?}"),
            Ok(_) => panic!("a read-confined command without a known home must be refused"),
        }
    }
}

/// Windows pseudo-console (ConPTY) tests: real terminal semantics, resize,
/// input forwarding, exit status and whole-tree cancellation.
#[cfg(all(test, windows))]
mod windows_pty_tests {
    use super::*;

    fn ws() -> tempfile::TempDir {
        tempfile::tempdir().expect("workspace")
    }

    fn system_root() -> std::path::PathBuf {
        std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
    }

    fn windows_runner() -> CommandRunner {
        CommandRunner::with_environment(std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )))
    }

    fn powershell(script: &str, dir: &std::path::Path) -> ProcessRequest {
        let program = system_root().join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut req = ProcessRequest::new(
            program.display().to_string(),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script.into(),
            ],
            dir.to_path_buf(),
        );
        req.unrestricted_execution = true;
        req.pty = Some(PtySize { cols: 80, rows: 24 });
        req
    }

    async fn drain(mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
        let mut output = Vec::new();
        while let Some(chunk) = rx.recv().await {
            output.extend(chunk);
        }
        output
    }

    #[tokio::test]
    async fn quoted_absolute_program_line_is_invoked_by_cmd() {
        let dir = ws();
        let program = system_root().join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let line = format!(
            "\"{}\" -NoProfile -NonInteractive -Command \"Write-Output QUOTED-OK\"",
            program.display()
        );
        let (shell, args) = shell_invocation(&line);
        let mut req = ProcessRequest::new(shell, args, dir.path().to_path_buf());
        req.unrestricted_execution = true;
        req.timeout = Duration::from_secs(30);
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let output = windows_runner()
            .run_streaming(req, CancellationToken::new(), tx)
            .await
            .expect("quoted program line runs through cmd");
        assert_eq!(output.exit_code, Some(0), "{output:?}");
        assert!(output.stdout.contains("QUOTED-OK"), "{output:?}");
    }

    #[tokio::test]
    async fn pty_streaming_forwards_input_and_reports_the_exit_code() {
        let dir = ws();
        let req = powershell(
            "Write-Host -NoNewline 'Name:'; $line = [Console]::In.ReadLine(); Write-Output ('got:' + $line); exit 4",
            dir.path(),
        );
        let (chunks_tx, chunks_rx) = tokio::sync::mpsc::channel(16);
        let (input_tx, input_rx) = tokio::sync::mpsc::channel(4);
        let runner = tokio::spawn(async move {
            windows_runner()
                .run_pty_streaming(req, CancellationToken::new(), chunks_tx, input_rx)
                .await
        });
        let reader = tokio::spawn(drain(chunks_rx));
        input_tx
            .send(PtyInput::Write(b"hello\r".to_vec()))
            .await
            .unwrap();
        drop(input_tx);
        let result = tokio::time::timeout(Duration::from_secs(30), runner)
            .await
            .expect("PTY exit deadline")
            .unwrap()
            .expect("interactive PTY run");
        let output = reader.await.unwrap();
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("Name:"), "{text:?}");
        assert!(text.contains("got:hello"), "{text:?}");
        assert_eq!(result.exit_code, Some(4));
        assert!(result.stdout.is_empty() && result.stderr.is_empty());
    }

    #[tokio::test]
    async fn pty_streaming_resizes_the_child_terminal() {
        let dir = ws();
        let req = powershell(
            "$line = [Console]::In.ReadLine(); $s = $Host.UI.RawUI.WindowSize; Write-Output ('size:' + $s.Width + 'x' + $s.Height); exit 0",
            dir.path(),
        );
        let (chunks_tx, chunks_rx) = tokio::sync::mpsc::channel(16);
        let (input_tx, input_rx) = tokio::sync::mpsc::channel(4);
        let runner = tokio::spawn(async move {
            windows_runner()
                .run_pty_streaming(req, CancellationToken::new(), chunks_tx, input_rx)
                .await
        });
        let reader = tokio::spawn(drain(chunks_rx));
        input_tx
            .send(PtyInput::Resize(PtySize { cols: 91, rows: 37 }))
            .await
            .unwrap();
        input_tx
            .send(PtyInput::Write(b"\r".to_vec()))
            .await
            .unwrap();
        drop(input_tx);
        let result = tokio::time::timeout(Duration::from_secs(30), runner)
            .await
            .expect("resize deadline")
            .unwrap()
            .expect("interactive PTY run");
        let output = reader.await.unwrap();
        assert_eq!(result.exit_code, Some(0));
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("size:91x37"), "{text:?}");
    }

    #[tokio::test]
    async fn pty_streaming_cancel_terminates_the_terminal_session() {
        let dir = ws();
        let ping = system_root().join(r"System32\ping.exe");
        let script = format!(
            "{} -n 30 127.0.0.1 > nul & {} -n 30 127.0.0.1 > nul",
            ping.display(),
            ping.display()
        );
        let mut req = ProcessRequest::new(
            system_root()
                .join(r"System32\cmd.exe")
                .display()
                .to_string(),
            vec!["/C".into(), script],
            dir.path().to_path_buf(),
        );
        req.unrestricted_execution = true;
        req.pty = Some(PtySize { cols: 80, rows: 24 });
        let (chunks_tx, _chunks_rx) = tokio::sync::mpsc::channel(16);
        let (_input_tx, input_rx) = tokio::sync::mpsc::channel(4);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let runner = tokio::spawn(async move {
            windows_runner()
                .run_pty_streaming(req, token, chunks_tx, input_rx)
                .await
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(10), runner)
            .await
            .expect("cancel deadline")
            .unwrap();
        assert!(matches!(result, Err(ProcessError::Cancelled)), "{result:?}");
    }
}
