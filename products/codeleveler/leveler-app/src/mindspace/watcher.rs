//! Bounded, debounced MindSpace Vault watcher.
//!
//! The watcher is a host-layer trigger only: it observes filesystem events,
//! coalesces them, filters events that are already consistent with state
//! (self-writes), and calls the existing `MindSpaceService::reconcile` path.
//! It never writes Vault files itself and never creates a second commit
//! authority. OS overflow / event loss and restart trigger a full bounded
//! reconcile.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use leveler_mindspace::MindSpaceService;
use leveler_mindspace::reconcile::ReconcileReport;
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher as _};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::mindspace::{MindSpaceRuntime, ResolvedBinding};

const DEBOUNCE: Duration = Duration::from_millis(200);
const MAX_DEBOUNCE_WAIT: Duration = Duration::from_secs(2);
const MAX_PENDING_PATHS: usize = 256;
const BUSY_RETRY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct WatcherStatus {
    pub running: bool,
    pub started_at: Option<i64>,
    pub reconciles: u64,
    pub full_scans: u64,
    pub overflow_full_scans: u64,
    pub self_writes_ignored: u64,
    pub last_reconcile_at: Option<i64>,
    pub last_external_edits: usize,
    pub last_adopted: usize,
    pub last_moves: usize,
    pub last_renames: usize,
    pub last_reconcile_ms: u64,
    pub last_error: Option<String>,
}

impl WatcherStatus {
    fn record_reconcile(
        &mut self,
        full_scan: bool,
        overflow: bool,
        report: &ReconcileReport,
        elapsed_ms: u64,
        at: i64,
    ) {
        self.reconciles += 1;
        if full_scan {
            self.full_scans += 1;
        }
        if overflow {
            self.overflow_full_scans += 1;
        }
        self.last_reconcile_at = Some(at);
        self.last_external_edits = report.external_edits;
        self.last_adopted = report.adopted;
        self.last_moves = report.moves;
        self.last_renames = report.renames;
        self.last_reconcile_ms = elapsed_ms;
        self.last_error = report.index_error.clone();
    }
}

#[derive(Debug, Default)]
struct PendingBatch {
    paths: BTreeSet<String>,
    full_scan: bool,
    overflow: bool,
    events: usize,
}

impl PendingBatch {
    fn push_event(&mut self, event: Event, vault_root: &Path) {
        self.events += 1;
        if self.full_scan {
            return;
        }
        if event.need_rescan() {
            self.full_scan = true;
            self.overflow = true;
            self.paths.clear();
            return;
        }
        for path in event.paths {
            let Some(relative) = normalize_event_relative(&path, vault_root) else {
                continue;
            };
            // Dot directories/files are ignored by reconcile; skip common
            // editor noise (`.obsidian`, `.git`, `.trash`, `.mindspace`).
            if relative.split('/').any(|segment| segment.starts_with('.')) {
                continue;
            }
            // Ignore transient non-Markdown file events (atomic-write temp
            // files); directory events without `.md` are kept so moves/renames
            // still reconcile. Managed/no-copy asset paths under Assets are
            // also observed so reconcile can verify or relocate originals
            // without re-parsing every document on unrelated events.
            let lower = relative.to_ascii_lowercase();
            let is_markdown = lower.ends_with(".md");
            let is_asset_path = relative.split('/').any(|segment| segment == "Assets")
                && [".pdf", ".png", ".jpg", ".jpeg", ".webp", ".txt", ".docx"]
                    .iter()
                    .any(|extension| lower.ends_with(extension));
            if !is_markdown && !is_asset_path && !vault_root.join(&relative).is_dir() {
                continue;
            }
            self.paths.insert(relative);
            if self.paths.len() > MAX_PENDING_PATHS {
                self.full_scan = true;
                self.overflow = true;
                self.paths.clear();
                break;
            }
        }
    }
}

fn normalize_event_relative(path: &Path, vault_root: &Path) -> Option<String> {
    let relative = path.strip_prefix(vault_root).ok()?;
    let text = relative.to_string_lossy().replace('\\', "/");
    (!text.is_empty()).then_some(text)
}

/// True when every pending path already matches the authoritative state/Vault
/// hash, i.e. the event was caused by our own commit/adoption write.
fn events_are_state_consistent(binding: &ResolvedBinding, paths: &BTreeSet<String>) -> bool {
    if paths.is_empty() {
        return false;
    }
    let Ok(service) = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
    else {
        return false;
    };
    let space_id = &service.space().space_id;
    for path in paths {
        let Ok(Some(node)) = service.state().get_node_by_path(space_id, path) else {
            return false;
        };
        let Ok(Some(hash)) = service.vault().file_hash(path) else {
            return false;
        };
        if hash != node.content_hash {
            return false;
        }
    }
    true
}

fn run_reconcile_once(
    binding: &ResolvedBinding,
    path: Option<&str>,
) -> Result<(ReconcileReport, bool), leveler_mindspace::MindSpaceError> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))?;
    if let Some(path) = path
        && let Some(report) = service.try_reconcile_changed_path(path)?
    {
        return Ok((report, false));
    }
    Ok((service.reconcile()?, true))
}

fn record_status<F: FnOnce(&mut WatcherStatus)>(status: &Arc<Mutex<WatcherStatus>>, update: F) {
    let mut guard = status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    update(&mut guard);
}

async fn reconcile_with_busy_retry(
    runtime: MindSpaceRuntime,
    binding: ResolvedBinding,
    cancel: CancellationToken,
    status: Arc<Mutex<WatcherStatus>>,
    single_path: Option<String>,
    overflow: bool,
) {
    for attempt in 0..50 {
        if cancel.is_cancelled() {
            return;
        }
        let binding_clone = binding.clone();
        let started = std::time::Instant::now();
        let path = single_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            run_reconcile_once(&binding_clone, path.as_deref())
        })
        .await;
        match result {
            Ok(Ok((report, full_scan))) => {
                if !full_scan && report.unchanged == 1 {
                    record_status(&status, |status| status.self_writes_ignored += 1);
                    runtime.notify_space_changed(&binding.space_id);
                    return;
                }
                // Busy retry is not a completed reconcile; success is recorded once.
                let elapsed = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                let now = leveler_core::now().timestamp();
                record_status(&status, |status| {
                    status.record_reconcile(full_scan, overflow, &report, elapsed, now)
                });
                // Every reconciled batch started from a real Vault filesystem
                // event. Even a report with no remaining edits means another
                // process (CLI) or our own commit already updated state (for
                // example token-bound forget removes state and file before the
                // watcher runs); attached clients still need the boundary.
                runtime.notify_space_changed(&binding.space_id);
                return;
            }
            Ok(Err(leveler_mindspace::MindSpaceError::Busy(message))) => {
                if attempt == 0 {
                    tracing::debug!(%message, "MindSpace watcher reconcile deferred: scope busy");
                }
                tokio::time::sleep(BUSY_RETRY).await;
            }
            Ok(Err(error)) => {
                record_status(&status, |status| {
                    status.last_error = Some(error.to_string());
                });
                return;
            }
            Err(error) => {
                record_status(&status, |status| {
                    status.last_error = Some(format!("watcher reconcile task failed: {error}"));
                });
                return;
            }
        }
    }
    record_status(&status, |status| {
        status.last_error =
            Some("MindSpace watcher reconcile could not acquire scope lease".into());
    });
}

/// Worker loop. The watcher handle lives until cancellation; dropping it stops
/// OS notifications. Startup always performs one bounded full reconcile.
pub(crate) async fn run_watcher(
    runtime: MindSpaceRuntime,
    binding: ResolvedBinding,
    cancel: CancellationToken,
) {
    let status = runtime.watcher_status_arc();
    let vault_root = binding.config.vault_path.clone();
    record_status(&status, |status| {
        status.running = true;
        status.started_at = Some(leveler_core::now().timestamp());
        status.last_error = None;
    });
    // Observe before the initial full reconcile so changes during the scan
    // cannot be lost; events arriving during startup are coalesced after it.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<notify::Result<Event>>();
    let handler = move |result: notify::Result<Event>| {
        let _ = tx.send(result);
    };
    let watcher_result = RecommendedWatcher::new(handler, Config::default());
    let mut watcher = match watcher_result {
        Ok(watcher) => watcher,
        Err(error) => {
            record_status(&status, |status| {
                status.running = false;
                status.last_error = Some(format!("watcher initialization failed: {error}"));
            });
            runtime.finish_watcher();
            return;
        }
    };
    if let Err(error) = watcher.watch(&vault_root, RecursiveMode::Recursive) {
        record_status(&status, |status| {
            status.running = false;
            status.last_error = Some(format!(
                "watcher could not observe {}: {error}",
                vault_root.display()
            ));
        });
        runtime.finish_watcher();
        return;
    }
    reconcile_with_busy_retry(
        runtime.clone(),
        binding.clone(),
        cancel.clone(),
        status.clone(),
        None,
        false,
    )
    .await;

    let mut pending = PendingBatch::default();
    let mut retry_pending = false;
    loop {
        if cancel.is_cancelled() {
            break;
        }
        if pending.events == 0 && !retry_pending {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                message = rx.recv() => {
                    match message {
                        Some(Ok(event)) => pending.push_event(event, &vault_root),
                        Some(Err(error)) => {
                            pending.full_scan = true;
                            pending.overflow = true;
                            pending.events += 1;
                            tracing::warn!(%error, "MindSpace watcher reported an event error; scheduling full reconcile");
                        }
                        None => break,
                    }
                }
            }
        }
        if pending.events == 0 {
            retry_pending = false;
            continue;
        }
        // Trailing-edge debounce with a hard cap so continuous edits still
        // converge and the batch remains bounded.
        let started_wait = tokio::time::Instant::now();
        loop {
            let now = tokio::time::Instant::now();
            let hard_deadline = started_wait + MAX_DEBOUNCE_WAIT;
            let deadline = (now + DEBOUNCE).min(hard_deadline);
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                message = rx.recv() => {
                    match message {
                        Some(Ok(event)) => pending.push_event(event, &vault_root),
                        Some(Err(error)) => {
                            pending.full_scan = true;
                            pending.overflow = true;
                            tracing::warn!(%error, "MindSpace watcher reported an event error; scheduling full reconcile");
                        }
                        None => {
                            pending.full_scan = true;
                            break;
                        }
                    }
                }
                () = tokio::time::sleep_until(deadline) => break,
            }
            if now >= hard_deadline {
                break;
            }
        }
        if cancel.is_cancelled() {
            break;
        }
        let full_scan = pending.full_scan;
        let overflow = pending.overflow;
        let paths = std::mem::take(&mut pending.paths);
        let events = pending.events;
        pending.events = 0;
        pending.full_scan = false;
        pending.overflow = false;
        // The single-path fast path checks both the file and its index row
        // under the scope lease. Do not pre-read the same Markdown here.
        if !full_scan && events > 0 && paths.len() > 1 {
            let binding_check = binding.clone();
            let paths_check = paths.clone();
            let consistent = tokio::task::spawn_blocking(move || {
                events_are_state_consistent(&binding_check, &paths_check)
            })
            .await
            .unwrap_or(false);
            if consistent {
                record_status(&status, |status| {
                    status.self_writes_ignored += 1;
                });
                // The state/Vault pair is already current, but another client,
                // process (CLI) or our own commit changed it: publish the
                // change boundary so attached clients refresh without polling.
                runtime.notify_space_changed(&binding.space_id);
                continue;
            }
        }
        let single_path = if !full_scan && paths.len() == 1 {
            paths.into_iter().next()
        } else {
            None
        };
        reconcile_with_busy_retry(
            runtime.clone(),
            binding.clone(),
            cancel.clone(),
            status.clone(),
            single_path,
            overflow,
        )
        .await;
        // Events produced by our own reconcile (adoption rewrites, index-safe
        // state changes) are drained and filtered by the next consistency pass.
    }
    record_status(&status, |status| {
        status.running = false;
    });
    runtime.finish_watcher();
}

/// Kept for unit tests of event filtering without a live watcher.
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn pending_batch_bounds_paths_and_marks_overflow() {
        let root = Path::new("/vault");
        let mut batch = PendingBatch::default();
        for index in 0..(MAX_PENDING_PATHS + 5) {
            batch.push_event(
                Event {
                    kind: notify::EventKind::Any,
                    paths: vec![root.join(format!("03-Knowledge/note-{index}.md"))],
                    attrs: notify::event::EventAttributes::new(),
                },
                root,
            );
        }
        assert!(batch.full_scan);
        assert!(batch.overflow);
        assert!(batch.paths.is_empty());
    }

    #[test]
    fn pending_batch_skips_dot_directories_and_non_vault_paths() {
        let root = Path::new("/vault");
        let mut batch = PendingBatch::default();
        batch.push_event(
            Event {
                kind: notify::EventKind::Any,
                paths: vec![
                    root.join(".obsidian/app.json"),
                    root.join(".git/index"),
                    PathBuf::from("/elsewhere/file.md"),
                    root.join("03-Knowledge/note.md"),
                ],
                attrs: notify::event::EventAttributes::new(),
            },
            root,
        );
        assert_eq!(
            batch.paths.into_iter().collect::<Vec<_>>(),
            vec!["03-Knowledge/note.md".to_owned()]
        );
    }

    #[test]
    fn state_consistency_normalizes_event_paths() {
        let root = Path::new("/vault");
        assert_eq!(
            normalize_event_relative(Path::new("/vault/03-Knowledge/a.md"), root).as_deref(),
            Some("03-Knowledge/a.md")
        );
        assert_eq!(
            normalize_event_relative(Path::new("/other/a.md"), root),
            None
        );
    }
}
