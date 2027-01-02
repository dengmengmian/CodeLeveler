//! R5.1 host-side maintenance operations used by the Desktop product:
//! consistent backup/restore, backend cutover/rollback, and the provider
//! usage ledger projection.
//!
//! Every operation delegates to the existing authority (`leveler-mindspace`
//! backup, the cutover module, and the durable `model_requests` ledger). This
//! module resolves the current configuration, coordinates background workers
//! around directory swaps, and maps typed results to the client wire
//! projection. It never reimplements an algorithm or writes Vault files.

use leveler_client_protocol::{
    UiMindSpaceBackupCreateResult, UiMindSpaceBackupList, UiMindSpaceBackupSummary,
    UiMindSpaceBackupVerifyReport, UiMindSpaceCutoverDirection, UiMindSpaceCutoverOutcome,
    UiMindSpaceCutoverPreflight, UiMindSpaceCutoverStatus, UiMindSpaceCutoverView,
    UiMindSpaceForgetRevivalRisk, UiMindSpaceRestoreOutcome, UiMindSpaceRestorePreflight,
    UiMindSpaceUsage, UiMindSpaceUsageGroup, UiMindSpaceUsageLane,
};
use leveler_mindspace::backup::{
    self, BackupCreateOutcome, BackupSummary, BackupVerifyReport, RestoreOptions, RestoreOutcome,
    RestorePreflight,
};

use super::MindSpaceRuntime;
use super::cutover::{self, BackendStatus, CutoverDirection, CutoverOutcome, CutoverPreflight};
use crate::config_manager::ReloadOrigin;
use std::path::{Path, PathBuf};

fn map_cutover_direction(direction: CutoverDirection) -> UiMindSpaceCutoverDirection {
    match direction {
        CutoverDirection::ToMindSpace => UiMindSpaceCutoverDirection::ToMindSpace,
        CutoverDirection::ToLegacy => UiMindSpaceCutoverDirection::ToLegacy,
    }
}

fn map_backup_summary(summary: BackupSummary) -> UiMindSpaceBackupSummary {
    UiMindSpaceBackupSummary {
        backup_id: summary.backup_id,
        space_id: summary.space_id,
        created_at: summary.created_at,
        format_version: summary.format_version,
        state_schema_version: summary.state_schema_version,
        file_count: summary.file_count as u64,
        total_bytes: summary.total_bytes,
    }
}

fn map_backup_create(outcome: BackupCreateOutcome) -> UiMindSpaceBackupCreateResult {
    let manifest = outcome.manifest;
    UiMindSpaceBackupCreateResult {
        backup_id: outcome.backup_id,
        backup_path: outcome.backup_path,
        space_id: manifest.space_id,
        created_at: manifest.created_at,
        file_count: manifest.file_count as u64,
        total_bytes: manifest.total_bytes,
        state_nodes: manifest.state_summary.nodes_active as u64,
        state_revisions: manifest.state_summary.revisions as u64,
        state_proposals: manifest.state_summary.proposals_total as u64,
        state_tombstones: manifest.state_summary.tombstones as u64,
        external_references: manifest.external_references.len() as u64,
        manifest_checksum: manifest.manifest_checksum,
    }
}

fn map_backup_verify(report: BackupVerifyReport) -> UiMindSpaceBackupVerifyReport {
    UiMindSpaceBackupVerifyReport {
        backup_id: report.backup_id,
        valid: report.valid,
        manifest_present: report.manifest_present,
        checksum_ok: report.checksum_ok,
        format_supported: report.format_supported,
        schema_supported: report.schema_supported,
        declared_files: report.declared_files as u64,
        verified_files: report.verified_files as u64,
        total_bytes: report.total_bytes,
        state_db_ok: report.state_db_ok,
        state_space_present: report.state_space_present,
        errors: report.errors,
        warnings: report.warnings,
    }
}

fn map_restore_preflight(preflight: RestorePreflight) -> UiMindSpaceRestorePreflight {
    UiMindSpaceRestorePreflight {
        ok: preflight.ok,
        backup_id: preflight.backup_id,
        space_id: preflight.space_id,
        target_vault_path: preflight.target_vault_path,
        target_state_path: preflight.target_state_path,
        required_bytes: preflight.required_bytes,
        available_bytes: preflight.available_bytes,
        target_vault_nonempty: preflight.target_vault_nonempty,
        target_state_present: preflight.target_state_present,
        replace_existing: preflight.replace_existing,
        forget_revival_risks: preflight
            .forget_revival_risks
            .into_iter()
            .map(|risk| UiMindSpaceForgetRevivalRisk {
                tombstone_id: risk.tombstone_id,
                target_kind: risk.target_kind,
                target_id: risk.target_id,
                target_path: risk.target_path,
                matched_by: risk.matched_by,
            })
            .collect(),
        post_backup_forget_unknown: preflight.post_backup_forget_unknown,
        blockers: preflight.blockers,
        warnings: preflight.warnings,
    }
}

fn map_restore_outcome(outcome: RestoreOutcome) -> UiMindSpaceRestoreOutcome {
    UiMindSpaceRestoreOutcome {
        backup_id: outcome.backup_id,
        space_id: outcome.space_id,
        restored_files: outcome.restored_files as u64,
        restored_bytes: outcome.restored_bytes,
        state_space_present: outcome.state_space_present,
        state_db_ok: outcome.state_db_ok,
        displaced_vault: outcome.displaced_vault,
        displaced_state: outcome.displaced_state,
        forget_revival_overridden: outcome.forget_revival_overridden,
        warnings: outcome.warnings,
    }
}

fn map_cutover_status(status: BackendStatus) -> UiMindSpaceCutoverStatus {
    UiMindSpaceCutoverStatus {
        config_path: status.config_path,
        backend: status.backend,
        reason: status.reason,
        mindspace_enabled: status.mindspace_enabled,
        legacy_rollout: status.legacy_rollout,
        vault_path: status.vault_path,
        state_path: status.state_path,
        space_id: status.space_id,
        legacy_memory_dir: status.legacy_memory_dir,
        legacy_memory_present: status.legacy_memory_present,
    }
}

fn map_cutover_preflight(preflight: CutoverPreflight) -> UiMindSpaceCutoverPreflight {
    UiMindSpaceCutoverPreflight {
        direction: map_cutover_direction(preflight.direction),
        ok: preflight.ok,
        current_backend: preflight.current_backend,
        requested_backend: preflight.requested_backend,
        already_in_target: preflight.already_in_target,
        config_path: preflight.config_path,
        config_valid: preflight.config_valid,
        vault_path: preflight.vault_path,
        state_path: preflight.state_path,
        space_id: preflight.space_id,
        mindspace_initialized: preflight.mindspace_initialized,
        state_schema_version: preflight.state_schema_version,
        index_status: preflight.index_status,
        pending_proposals: preflight.pending_proposals as u64,
        pending_observations: preflight.pending_observations as u64,
        pending_commit_intents: preflight.pending_commit_intents as u64,
        critical_commit_intents: preflight.critical_commit_intents as u64,
        pending_tombstones: preflight.pending_tombstones as u64,
        pending_adoptions: preflight.pending_adoptions as u64,
        visual_in_flight: preflight.visual_in_flight as u64,
        asset_imports_in_flight: preflight.asset_imports_in_flight as u64,
        active_scope_leases: preflight.active_scope_leases as u64,
        legacy_memory_dir: preflight.legacy_memory_dir,
        legacy_memory_present: preflight.legacy_memory_present,
        legacy_rollout: preflight.legacy_rollout,
        legacy_data_preserved: preflight.legacy_data_preserved,
        mindspace_data_preserved: preflight.mindspace_data_preserved,
        rollback_path_available: preflight.rollback_path_available,
        blockers: preflight.blockers,
        warnings: preflight.warnings,
    }
}

fn map_cutover_outcome(outcome: CutoverOutcome) -> UiMindSpaceCutoverOutcome {
    UiMindSpaceCutoverOutcome {
        direction: map_cutover_direction(outcome.direction),
        status: outcome.status,
        backend_from: outcome.backend_from,
        backend_to: outcome.backend_to,
        config_path: outcome.config_path,
        config_hash_before: outcome.config_hash_before,
        config_hash_after: outcome.config_hash_after,
        space_id: outcome.space_id,
        journal_path: outcome.journal_path,
        legacy_data_preserved: outcome.legacy_data_preserved,
        mindspace_data_preserved: outcome.mindspace_data_preserved,
        warnings: outcome.warnings,
    }
}

impl super::MindSpaceSettings {
    pub(super) fn can_initialize(
        &self,
        memory: leveler_mindspace::memory_engine::config::MemoryConfig,
        automatic: bool,
    ) -> bool {
        self.initialize_on_write
            && memory.rollout == leveler_mindspace::memory_engine::config::MemoryRollout::Active
            && memory.file_writes_enabled
            && (!automatic || (self.auto_capture && memory.can_capture()))
    }
}

fn usable_new_space_path(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            std::fs::read_dir(path)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false)
        }
        Ok(_) => false,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Find an empty or not-yet-created directory for a new Space. Product
/// defaults stay unchanged when usable; an occupied path falls back to the
/// first free numbered sibling without touching the existing data.
fn available_new_space_path(base: &Path) -> PathBuf {
    if usable_new_space_path(base) {
        return base.to_path_buf();
    }
    let parent = base.parent().unwrap_or_else(|| Path::new(""));
    let stem = base
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("mindspace");
    for index in 2..=9999 {
        let candidate = parent.join(format!("{stem}-{index}"));
        if usable_new_space_path(&candidate) {
            return candidate;
        }
    }
    base.to_path_buf()
}

impl MindSpaceRuntime {
    /// Configured MindSpace paths for maintenance actions. Works even when
    /// the active route is Legacy Memory so a user can still inspect or back
    /// up their MindSpace data before enabling it.
    fn maintenance_config(&self) -> Result<leveler_mindspace::MindSpaceConfig, String> {
        let settings = self.settings();
        if settings.vault_path.is_none() || settings.state_path.is_none() {
            return Err(
                "[mindspace].vault_path and state_path must be configured before backup or restore"
                    .to_owned(),
            );
        }
        self.resolved_config(&settings)
    }

    /// The first write must use the same defaults as the setup UI. When the
    /// process runs with an explicit isolated `LEVELER_HOME`, the default
    /// Vault stays inside that home instead of writing to the user's real
    /// Documents folder; the documented product default remains
    /// `~/Documents/leveler-mindspace` for a normal installation.
    pub(super) fn setup_defaults(&self, settings: &mut super::MindSpaceSettings) {
        let isolated = std::env::var_os("LEVELER_HOME").is_some();
        settings.vault_path.get_or_insert_with(|| {
            if isolated {
                self.home_root.join("mindspace").join("vault")
            } else {
                leveler_mindspace::config::default_vault_path()
            }
        });
        settings.state_path.get_or_insert_with(|| {
            if isolated {
                self.home_root.join("mindspace").join("state")
            } else {
                self.home_root.join("mindspace")
            }
        });
    }

    pub(super) fn setup_paths(&self) -> (String, String) {
        let mut settings = self.settings();
        self.setup_defaults(&mut settings);
        let display = |path: Option<std::path::PathBuf>| {
            self.home_root
                .join(path.expect("setup path set above"))
                .to_string_lossy()
                .into_owned()
        };
        (display(settings.vault_path), display(settings.state_path))
    }

    /// Create-form suggestions always start from product defaults instead of
    /// another Space's configured paths, and never point at an occupied
    /// directory. Existing data is only inspected, never modified.
    pub(super) fn suggested_new_space_paths(&self) -> (String, String) {
        let vault = available_new_space_path(&leveler_mindspace::config::default_vault_path());
        let state = available_new_space_path(&self.home_root.join("mindspace"));
        (
            vault.to_string_lossy().into_owned(),
            state.to_string_lossy().into_owned(),
        )
    }

    /// Called only for a non-empty note or an accepted capture, never a query.
    /// An explicit route stays authoritative even when its files are missing.
    ///
    /// MSM: MindSpace is the only memory authority and is enabled by default,
    /// so the first real memory write initializes the default Space when the
    /// user has not pinned an explicit `space_id` (fail closed otherwise). A
    /// disabled MindSpace returns `false`: there is no hidden fallback store.
    pub(crate) async fn ensure_for_write(
        &self,
        session_id: &str,
        automatic: bool,
    ) -> Result<bool, String> {
        let settings = self.settings();
        if !settings.enabled {
            return Ok(false);
        }
        if self.resolve_binding().ok().flatten().is_some() {
            return Ok(true);
        }
        let memory = self.memory.config_for(Some(session_id));
        if !settings.can_initialize(memory, automatic) || !self.config.reads_layout_config() {
            return Ok(false);
        }
        if settings.space_id.is_some() {
            // An explicit Space binding that cannot be resolved is a real
            // failure, not permission to create a different Space.
            return Ok(false);
        }
        self.apply_setup(cutover::Setup::FirstWrite {
            session_id: session_id.to_owned(),
            automatic,
        })
        .await
        .map_err(|error| error.message)?;
        Ok(self.enabled() && self.resolve_binding().ok().flatten().is_some())
    }

    #[cfg(test)]
    pub(crate) async fn configure_space(
        &self,
        create: bool,
        name: &str,
        vault_path: &str,
        state_path: &str,
    ) -> Result<String, String> {
        self.configure_space_detailed(create, name, vault_path, state_path)
            .await
            .map_err(|error| error.message)
    }

    pub(crate) async fn configure_space_detailed(
        &self,
        create: bool,
        name: &str,
        vault_path: &str,
        state_path: &str,
    ) -> Result<String, super::MindSpaceSetupError> {
        let target =
            leveler_mindspace::MindSpaceConfig::for_paths(vault_path.into(), state_path.into());
        let name = create.then(|| name.trim().to_owned());
        self.apply_setup(cutover::Setup::Explicit { target, name })
            .await?
            .ok_or_else(|| super::MindSpaceSetupError::new("CONFLICT", "No Space was selected"))
    }

    async fn apply_setup(
        &self,
        setup: cutover::Setup,
    ) -> Result<Option<String>, super::MindSpaceSetupError> {
        use super::MindSpaceSetupError;
        let language =
            crate::language::Language::resolve(self.config.snapshot().loaded.lang.as_deref());
        let runtime = self.clone();
        let id = tokio::task::spawn_blocking(move || {
            cutover::configure_space(&runtime, setup, language)
        })
        .await
        .map_err(|error| {
            MindSpaceSetupError::new("INTERNAL_ERROR", format!("MindSpace setup failed: {error}"))
        })??;
        if let crate::config_manager::ReloadOutcome::Failed { error, .. } =
            self.config.reload(ReloadOrigin::Command, true).await
        {
            return Err(MindSpaceSetupError::new(
                "CONFIGURATION",
                format!("MindSpace configuration reload failed: {error}"),
            ));
        }
        self.refresh_watcher().await.map_err(|error| {
            MindSpaceSetupError::new(
                "CONFIGURATION",
                format!("MindSpace watcher failed: {error}"),
            )
        })?;
        if id.is_some() && self.settings().space_id != id {
            return Err(MindSpaceSetupError::new(
                "CONFLICT",
                "The selected Space changed while reloading configuration",
            ));
        }
        Ok(id)
    }

    pub(crate) fn list_backups(&self) -> Result<UiMindSpaceBackupList, String> {
        let config = self.maintenance_config()?;
        let backup_root = config.backup_dir();
        let backups = backup::list_backups(&backup_root).map_err(|error| error.to_string())?;
        Ok(UiMindSpaceBackupList {
            backup_root: backup_root.to_string_lossy().into_owned(),
            backups: backups.into_iter().map(map_backup_summary).collect(),
        })
    }

    pub(crate) fn create_backup(
        &self,
        space: Option<&str>,
    ) -> Result<UiMindSpaceBackupCreateResult, String> {
        let config = self.maintenance_config()?;
        let outcome = backup::create_backup(&config, space).map_err(|error| error.to_string())?;
        Ok(map_backup_create(outcome))
    }

    pub(crate) fn verify_backup(
        &self,
        backup_id: &str,
    ) -> Result<UiMindSpaceBackupVerifyReport, String> {
        let config = self.maintenance_config()?;
        let report = backup::verify_backup(&config.backup_dir(), backup_id)
            .map_err(|error| error.to_string())?;
        Ok(map_backup_verify(report))
    }

    pub(crate) fn restore_preflight(
        &self,
        backup_id: &str,
        replace_existing: bool,
        allow_forget_revival: bool,
    ) -> Result<UiMindSpaceRestorePreflight, String> {
        let config = self.maintenance_config()?;
        let options = RestoreOptions {
            replace_existing,
            allow_forget_revival,
        };
        let preflight =
            backup::restore_preflight(&config, &config.backup_dir(), backup_id, &options)
                .map_err(|error| error.to_string())?;
        Ok(map_restore_preflight(preflight))
    }

    /// Apply a restore after re-running the same preflight. The watcher and
    /// background workers are quiesced around the directory swap, and the
    /// derived index is rebuilt so the restored Space is immediately usable.
    pub(crate) async fn apply_restore(
        &self,
        backup_id: &str,
        replace_existing: bool,
        allow_forget_revival: bool,
    ) -> Result<UiMindSpaceRestoreOutcome, String> {
        let config = self.maintenance_config()?;
        if let Err(error) = leveler_mindspace::backup::recover_interrupted_restore(&config) {
            return Err(format!("interrupted restore recovery failed: {error}"));
        }
        let preflight =
            self.restore_preflight(backup_id, replace_existing, allow_forget_revival)?;
        if !preflight.ok {
            return Err(format!(
                "restore preflight blocked: {}",
                preflight.blockers.join("; ")
            ));
        }
        let root = config.backup_dir();
        let options = RestoreOptions {
            replace_existing,
            allow_forget_revival,
        };
        let backup_id_owned = backup_id.to_owned();
        self.shutdown_workers().await;
        self.stop_watcher().await;
        let outcome = tokio::task::spawn_blocking(move || -> Result<RestoreOutcome, String> {
            backup::restore_backup(&config, &root, &backup_id_owned, &options)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("restore task failed: {error}"))??;
        let mut mapped = map_restore_outcome(outcome);
        let config = self.maintenance_config()?;
        let space_id = mapped.space_id.clone();
        let rebuilt = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let service =
                leveler_mindspace::MindSpaceService::open_existing(&config, Some(&space_id))
                    .map_err(|error| error.to_string())?;
            service
                .rebuild_index()
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("index rebuild task failed: {error}"))?;
        if let Err(error) = rebuilt {
            mapped.warnings.push(format!(
                "restored, but rebuild of the derived index failed: {error}"
            ));
        }
        if self.settings().enabled
            && let Ok(Some(binding)) = self.resolve_binding()
        {
            self.spawn_scheduler();
            self.ensure_watcher_task(binding);
        }
        Ok(mapped)
    }

    pub(crate) fn cutover_view(
        &self,
        direction: CutoverDirection,
    ) -> Result<UiMindSpaceCutoverView, String> {
        let config_path = self.config.config_file();
        let status = cutover::backend_status(
            &config_path,
            &self.home_root,
            Some(self.workspace.as_path()),
        );
        let preflight = cutover::cutover_preflight(
            &config_path,
            &self.home_root,
            Some(self.workspace.as_path()),
            direction,
        );
        Ok(UiMindSpaceCutoverView {
            status: map_cutover_status(status),
            preflight: map_cutover_preflight(preflight),
        })
    }

    /// Toggle the persisted backend switch and apply the new route to this
    /// running process immediately. Data in both backends is preserved.
    pub(crate) async fn apply_cutover(
        &self,
        direction: CutoverDirection,
    ) -> Result<UiMindSpaceCutoverOutcome, String> {
        let config_path = self.config.config_file();
        let outcome = match direction {
            CutoverDirection::ToMindSpace => cutover::cutover_apply(
                &config_path,
                &self.home_root,
                Some(self.workspace.as_path()),
            ),
            CutoverDirection::ToLegacy => cutover::rollback_apply(
                &config_path,
                &self.home_root,
                Some(self.workspace.as_path()),
            ),
        }?;
        if let crate::config_manager::ReloadOutcome::Failed { error, .. } =
            self.config.reload(ReloadOrigin::Command, true).await
        {
            return Err(format!("Backend saved but config reload failed: {error}"));
        }
        self.refresh_watcher().await?;
        Ok(map_cutover_outcome(outcome))
    }
}

fn parse_usage_timestamp(value: Option<&str>, field: &str) -> Result<Option<String>, String> {
    match value.map(str::trim).filter(|text| !text.is_empty()) {
        None => Ok(None),
        Some(text) => chrono::DateTime::parse_from_rfc3339(text)
            .map(|time| Some(time.with_timezone(&chrono::Utc).to_rfc3339()))
            .map_err(|error| format!("invalid {field} timestamp (expected RFC 3339): {error}")),
    }
}

fn usage_lane_from_storage(lane: leveler_storage::ModelUsageKindSummary) -> UiMindSpaceUsageLane {
    UiMindSpaceUsageLane {
        kind: lane.kind,
        requests: lane.requests,
        unmeasured_requests: lane.unmeasured_requests,
        failed_requests: lane.failed_requests,
        priced_requests: lane.priced_requests,
        input_tokens: lane.input_tokens,
        output_tokens: lane.output_tokens,
        cached_input_tokens: lane.cached_input_tokens,
        reasoning_tokens: lane.reasoning_tokens,
        cost_usd_micros: lane.cost_usd_micros,
        retries: lane.retries,
        total_latency_ms: lane.total_latency_ms,
    }
}

fn usage_group_from_storage(
    group: leveler_storage::ModelUsageGroupSummary,
) -> UiMindSpaceUsageGroup {
    UiMindSpaceUsageGroup {
        key: group.key,
        requests: group.requests,
        unmeasured_requests: group.unmeasured_requests,
        failed_requests: group.failed_requests,
        priced_requests: group.priced_requests,
        input_tokens: group.input_tokens,
        output_tokens: group.output_tokens,
        cached_input_tokens: group.cached_input_tokens,
        reasoning_tokens: group.reasoning_tokens,
        cost_usd_micros: group.cost_usd_micros,
    }
}

fn sum_optional(total: &mut Option<u64>, value: Option<u64>) {
    if let Some(value) = value {
        *total = Some(total.unwrap_or(0).saturating_add(value));
    }
}

fn usage_total(lanes: &[UiMindSpaceUsageLane]) -> UiMindSpaceUsageLane {
    let mut total = UiMindSpaceUsageLane {
        kind: "total".to_owned(),
        ..UiMindSpaceUsageLane::default()
    };
    for lane in lanes {
        total.requests = total.requests.saturating_add(lane.requests);
        total.unmeasured_requests = total
            .unmeasured_requests
            .saturating_add(lane.unmeasured_requests);
        total.failed_requests = total.failed_requests.saturating_add(lane.failed_requests);
        total.priced_requests = total.priced_requests.saturating_add(lane.priced_requests);
        total.input_tokens = total.input_tokens.saturating_add(lane.input_tokens);
        total.output_tokens = total.output_tokens.saturating_add(lane.output_tokens);
        total.retries = total.retries.saturating_add(lane.retries);
        total.total_latency_ms = total.total_latency_ms.saturating_add(lane.total_latency_ms);
        sum_optional(&mut total.cached_input_tokens, lane.cached_input_tokens);
        sum_optional(&mut total.reasoning_tokens, lane.reasoning_tokens);
        sum_optional(&mut total.cost_usd_micros, lane.cost_usd_micros);
    }
    total
}

/// Aggregate the one durable model-request ledger for presentation. Cost
/// stays `None` when no priced rows exist; zero is never fabricated.
pub(crate) async fn usage_summary(
    app: &crate::Application,
    since: Option<String>,
    until: Option<String>,
) -> Result<UiMindSpaceUsage, String> {
    let since = parse_usage_timestamp(since.as_deref(), "since")?;
    let until = parse_usage_timestamp(until.as_deref(), "until")?;
    if let (Some(since), Some(until)) = (&since, &until)
        && since >= until
    {
        return Err("since must be earlier than until".to_owned());
    }
    let database_path = app.layout.database_path();
    let ledger_present = database_path.is_file();
    let summary = if ledger_present {
        let db = app
            .open_database()
            .await
            .map_err(|error| format!("usage ledger unreadable: {error}"))?;
        leveler_storage::ModelRequestRepository::new(&db)
            .summarize_usage(since.as_deref(), until.as_deref())
            .await
            .map_err(|error| format!("usage ledger query failed: {error}"))?
    } else {
        leveler_storage::ModelUsageSummary {
            lanes: Vec::new(),
            by_provider: Vec::new(),
            by_model: Vec::new(),
        }
    };
    let lanes: Vec<UiMindSpaceUsageLane> = summary
        .lanes
        .into_iter()
        .map(usage_lane_from_storage)
        .collect();
    let total = usage_total(&lanes);
    Ok(UiMindSpaceUsage {
        generated_at: leveler_mindspace::model::now_utc_rfc3339(),
        ledger_present,
        since,
        until,
        total,
        lanes,
        by_provider: summary
            .by_provider
            .into_iter()
            .map(usage_group_from_storage)
            .collect(),
        by_model: summary
            .by_model
            .into_iter()
            .map(usage_group_from_storage)
            .collect(),
    })
}

#[cfg(test)]
mod setup_tests {
    use super::*;

    fn toml_path(path: &Path) -> String {
        path.display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    }

    fn runtime(root: &std::path::Path) -> MindSpaceRuntime {
        let layout = leveler_project::Layout::from_parts(
            root.join("repo"),
            root.join("configs"),
            root.join("runtime"),
        );
        std::fs::create_dir_all(root.join("repo")).unwrap();
        crate::Application::assemble_for_home(layout)
            .unwrap()
            .mindspace()
            .clone()
    }

    #[tokio::test]
    async fn first_write_creates_once_even_when_two_hosts_start_together() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let config = root.join("config.toml");
        std::fs::write(&config, "# keep me\n[mindspace]\nvault_path='My Notes'\n").unwrap();
        let first = runtime(root);
        let second = runtime(root);
        assert!(!first.query_status(None).initialized);
        let vault = root.join("My Notes");
        let state = root.join("mindspace");
        assert!(!vault.exists() && !state.exists());
        let (a, b) = tokio::join!(
            first.ensure_for_write("chat-a", false),
            second.ensure_for_write("chat-b", true)
        );
        assert!(a.unwrap() && b.unwrap());
        let id = first.settings().space_id.unwrap();
        assert_eq!(second.settings().space_id.as_deref(), Some(id.as_str()));
        assert!(vault.join("Home.md").is_file());
        assert!(state.join("state.sqlite").is_file());
        let before = std::fs::read_to_string(&config).unwrap();
        assert!(before.contains("# keep me") && before.contains(&id));
        assert!(second.ensure_for_write("chat-c", true).await.unwrap());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
        first.shutdown_workers().await;
        second.shutdown_workers().await;
    }

    #[tokio::test]
    async fn first_write_respects_opt_out_and_preserves_existing_directories() {
        for (prefix, automatic) in [
            ("[mindspace]\nenabled=false", false),
            ("[memory]\nrollout='off'\n[mindspace]", false),
            ("[memory]\nrollout='shadow'\n[mindspace]", true),
            ("[mindspace]\nauto_capture=false", true),
        ] {
            let home = tempfile::tempdir().unwrap();
            let root = home.path();
            let text = format!("{prefix}\nvault_path='notes'\n");
            let config = root.join("config.toml");
            std::fs::write(&config, &text).unwrap();
            let host = runtime(root);
            assert!(!host.ensure_for_write("chat", automatic).await.unwrap());
            assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
            assert!(!root.join("notes").exists() && !root.join("mindspace").exists());
        }
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let config = root.join("config.toml");
        let text = "[mindspace]\nvault_path='notes'\nstate_path='db'\n";
        std::fs::write(&config, text).unwrap();
        let host = runtime(root);
        host.memory
            .set_session_enabled(&leveler_core::SessionId::new("paused"), false)
            .unwrap();
        assert!(!host.ensure_for_write("paused", false).await.unwrap());
        assert!(!root.join("db").exists() && !root.join("notes").exists());
        std::fs::create_dir(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/Keep.md"), "keep").unwrap();
        assert!(host.ensure_for_write("active", false).await.is_err());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        assert_eq!(
            std::fs::read_to_string(root.join("notes/Keep.md")).unwrap(),
            "keep"
        );
        assert!(!root.join("db").exists());
    }

    #[tokio::test]
    async fn first_write_rechecks_concurrent_config_and_never_recreates_missing_bound_data() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let config = root.join("config.toml");
        let initial = "[mindspace]\nvault_path='notes'\nstate_path='db'\n";
        std::fs::write(&config, initial).unwrap();
        let host = runtime(root);
        let changed = format!("{initial}enabled=false\n");
        std::fs::write(&config, &changed).unwrap();
        assert!(!host.ensure_for_write("chat", false).await.unwrap());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), changed);
        let damaged = format!("{initial}enabled=true\nspace_id='missing'\n");
        std::fs::write(&config, &damaged).unwrap();
        let bound = runtime(root);
        // MSM: an explicit space_id that cannot be resolved fails closed instead
        // of creating a different Space or falling back to another store.
        assert!(!bound.ensure_for_write("chat", false).await.unwrap());
        let context = crate::mindspace::memory::MemorySessionContext::default();
        assert!(
            bound
                .remember_memory(&context, "global", None, "do not recreate", None, true)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&config).unwrap(), damaged);
        assert!(!root.join("db").exists() && !root.join("notes").exists());
    }

    #[tokio::test]
    async fn first_write_never_recreates_a_missing_bound_vault() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let config = root.join("config.toml");
        let vault = root.join("notes");
        let state = root.join("db");
        let host = runtime(root);
        host.configure_space(
            true,
            "Notes",
            vault.to_str().unwrap(),
            state.to_str().unwrap(),
        )
        .await
        .unwrap();
        host.stop_watcher().await;
        let original = std::fs::read(&config).unwrap();
        std::fs::rename(&vault, root.join("moved")).unwrap();
        assert!(
            host.resolve_binding().is_err(),
            "a missing Vault is not a writable Space"
        );
        let context = crate::mindspace::memory::MemorySessionContext::default();
        assert!(
            host.remember_memory(&context, "global", None, "do not recreate", None, true)
                .await
                .is_err()
        );
        assert!(!vault.exists());
        assert_eq!(std::fs::read(&config).unwrap(), original);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn setup_suggests_paths_without_writing_and_creates_first_space() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = home.join("config.toml");
        std::fs::write(&config, "# keep\n[memory]\nrollout = \"off\"\n").unwrap();
        let runtime = runtime(home);
        let vault = home.join("My Notes");
        let state = home.join("mindspace");
        let status = runtime.query_status(None);
        assert!(!status.initialized);
        assert_eq!(status.state_path.as_deref(), state.to_str());
        assert!(status.vault_path.is_some());
        assert!(!state.exists());
        let id = runtime
            .configure_space(
                true,
                "个人知识库",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await
            .unwrap();
        let active = runtime.query_status(None);
        assert!(active.initialized, "{active:?}");
        assert_eq!(active.active_space_id.as_deref(), Some(id.as_str()));
        assert_eq!(active.active_space.as_ref().unwrap().name, "个人知识库");
        assert!(vault.join("Home.md").is_file());
        assert!(state.join("index.sqlite").is_file());
        assert_eq!(active.vault_path.as_deref(), vault.to_str());
        assert_eq!(active.state_path.as_deref(), state.to_str());
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("# keep") && text.contains("rollout = \"off\""));
        runtime.stop_watcher().await;
        assert!(
            !runtime
                .watcher_started
                .load(std::sync::atomic::Ordering::SeqCst),
            "the original Vault watcher must stop before a switch"
        );
        runtime.shutdown_workers().await;
    }

    #[tokio::test]
    async fn setup_rejects_new_directory_aliases_before_writing_space_files() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        std::fs::create_dir(root.join("Probe")).unwrap();
        if !root.join("probe").is_dir() {
            return; // Case-sensitive volume.
        }
        let runtime = runtime(root);
        let vault = root.join("Notes");
        let state = root.join("notes");
        let result = runtime
            .configure_space(
                true,
                "Notes",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await;
        assert!(result.is_err());
        assert!(!vault.join("state.sqlite").exists());
        assert!(!vault.join("Home.md").exists());
        assert!(!root.join("config.toml").exists());
        runtime.shutdown_workers().await;
    }

    #[tokio::test]
    async fn open_checks_identity_and_preserves_existing_config_on_failure() {
        use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let runtime = runtime(home);
        let config = home.join("config.toml");
        let vault = home.join("notes");
        let state = home.join("state");
        let target = MindSpaceConfig::for_paths(vault.clone(), state.clone());
        let id = init_space(&target, "From CLI", SpaceKind::Personal)
            .unwrap()
            .space_id;
        let path = vault.to_str().unwrap();
        let database = state.to_str().unwrap();
        let opened = runtime
            .configure_space(false, "", path, database)
            .await
            .unwrap();
        assert_eq!(opened, id);
        let before = std::fs::read(&config).unwrap();
        let other = home.join("other");
        std::fs::create_dir(&other).unwrap();
        let other_path = other.to_str().unwrap();
        assert!(
            runtime
                .configure_space(false, "", other_path, database)
                .await
                .is_err()
        );
        assert!(
            runtime
                .configure_space(false, "", path, other_path)
                .await
                .is_err()
        );
        assert!(
            runtime
                .configure_space(true, "new", path, other_path)
                .await
                .is_err()
        );
        assert!(
            runtime
                .configure_space(true, "new", other_path, other_path)
                .await
                .is_err()
        );
        assert!(
            runtime
                .configure_space(true, "new", "relative", other_path)
                .await
                .is_err()
        );
        assert!(std::fs::read_dir(&other).unwrap().next().is_none());
        assert_eq!(std::fs::read(&config).unwrap(), before);

        runtime.stop_watcher().await;
        let store = StateStore::open_existing(&target.state_db_path()).unwrap();
        let lease = store
            .acquire_scope_lease(
                &leveler_mindspace::proposal::scope_key(&id),
                "1234-test-holder",
                chrono::Utc::now().timestamp(),
                std::time::Duration::from_secs(60),
            )
            .unwrap();
        let next_state = home.join("next");
        let error = runtime
            .configure_space(true, "B", other_path, next_state.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(
            error.contains("lease") || error.contains("正在处理"),
            "{error}"
        );
        assert!(!next_state.exists());
        assert_eq!(std::fs::read(&config).unwrap(), before);
        store
            .release_scope_lease(&lease.scope_key, &lease.owner, lease.generation)
            .unwrap();
        runtime.shutdown_workers().await;
    }

    #[tokio::test]
    async fn setup_explains_incorrect_directories_in_the_configured_language() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::write(home.join("config.toml"), "lang = 'zh'\n").unwrap();
        let runtime = runtime(home);
        let vault = home.join("notes");
        let state = home.join("state");
        std::fs::create_dir(&vault).unwrap();
        std::fs::write(vault.join("Keep.md"), "Keep").unwrap();
        let path = vault.to_str().unwrap();
        let database = state.to_str().unwrap();
        let error = runtime
            .configure_space(true, "Notes", path, database)
            .await
            .unwrap_err();
        let language = crate::language::Language::resolve(Some("zh"));
        assert!(
            error.contains(match language {
                crate::language::Language::Zh => "其他内容",
                crate::language::Language::En => "empty directory",
            }),
            "{error}"
        );
        let error = runtime
            .configure_space(false, "", path, database)
            .await
            .unwrap_err();
        assert!(
            error.contains(match language {
                crate::language::Language::Zh => "状态目录",
                crate::language::Language::En => "state directory",
            }),
            "{error}"
        );
        assert!(!state.exists());
    }

    #[tokio::test]
    async fn second_runtime_switches_its_watcher_after_global_reload() {
        use std::sync::Arc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let first = runtime(home);
        let create = |folder: &'static str| {
            let vault = home.join(folder);
            let state = home.join(format!("state-{folder}"));
            let host = first.clone();
            async move {
                host.configure_space(
                    true,
                    folder,
                    vault.to_str().unwrap(),
                    state.to_str().unwrap(),
                )
                .await
                .unwrap();
                host.stop_watcher().await;
            }
        };
        create("A").await;
        let layout = leveler_project::Layout::from_parts(
            home.join("repo"),
            home.join("configs"),
            home.join("runtime-b"),
        );
        let second = Arc::new(crate::Application::assemble_for_home(layout).unwrap());
        let client = Arc::new(crate::InProcessRuntimeClient::new(
            second.clone(),
            leveler_model::ModelRef::new("unused", "m"),
            leveler_execution::PermissionProfile::Assisted,
            false,
        ));
        client.spawn_config_bridge();
        second.start_mindspace_watcher().await.unwrap();
        let watcher = second.mindspace();
        let old = watcher.watcher_token.lock().unwrap().clone().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while watcher.watcher_status.lock().unwrap().reconciles == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        create("B").await;
        let outcome = second
            .config_manager()
            .reload(ReloadOrigin::Watch, false)
            .await;
        assert!(matches!(
            outcome,
            crate::config_manager::ReloadOutcome::Applied(_)
        ));
        tokio::time::timeout(Duration::from_secs(3), old.cancelled())
            .await
            .expect("the second runtime kept watching A");
        tokio::time::timeout(Duration::from_secs(5), async {
            while watcher.watcher_status.lock().unwrap().reconciles < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the second runtime did not watch B");
        assert_eq!(watcher.query_status(None).active_space.unwrap().name, "B");
        watcher.stop_watcher().await;
        watcher.shutdown_workers().await;
        first.shutdown_workers().await;
    }

    #[tokio::test]
    async fn initialized_disabled_space_is_recognized_and_readable_without_enabling() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let vault = root.join("notes");
        let state = root.join("state");
        let host = runtime(root);
        let id = host
            .configure_space(
                true,
                "已有空间",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await
            .unwrap();
        let config_path = root.join("config.toml");
        let enabled_config = std::fs::read_to_string(&config_path).unwrap();
        let disabled_config = enabled_config.replace("enabled = true", "enabled = false");
        assert_ne!(enabled_config, disabled_config);
        std::fs::write(&config_path, &disabled_config).unwrap();
        host.shutdown_workers().await;
        let read_only = runtime(root);
        let status = read_only.query_status(None);
        assert!(status.initialized, "{status:?}");
        assert!(!status.enabled, "{status:?}");
        assert_eq!(status.backend, "disabled", "{status:?}");
        assert_eq!(
            status.initialization_state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializedDisabled,
            "{status:?}"
        );
        assert_eq!(status.active_space.as_ref().unwrap().space_id, id);
        assert_eq!(status.active_space.as_ref().unwrap().name, "已有空间");
        assert_eq!(status.vault_path.as_deref(), vault.to_str());
        assert_eq!(status.state_path.as_deref(), state.to_str());
        assert!(status.error.is_none(), "{status:?}");
        assert_eq!(
            std::fs::read_to_string(&config_path).unwrap(),
            disabled_config
        );
        let page = read_only.query_nodes(None, None, 10, 0).unwrap();
        assert!(!page.items.is_empty(), "{page:?}");
        assert!(
            read_only.open_service_for_space(None).is_err(),
            "browsing does not grant mutation access while disabled"
        );
        assert!(
            !read_only
                .create_note(None, "chat", None, None, "不会写入".into(), "body".into())
                .ok
        );
        read_only.shutdown_workers().await;
    }

    #[tokio::test]
    async fn initialization_inspection_distinguishes_incomplete_and_mismatched_state() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("residue"), "partial").unwrap();
        let vault = root.join("notes");
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                "[mindspace]\nenabled = false\nvault_path = \"{}\"\nstate_path = \"{}\"\n",
                toml_path(&vault),
                toml_path(&state)
            ),
        )
        .unwrap();
        let host = runtime(root);
        let status = host.query_status(None);
        assert_eq!(
            status.initialization_state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializationIncomplete,
            "{status:?}"
        );
        assert_eq!(status.error_code.as_deref(), Some("STATE_INCOMPLETE"));
        assert!(!status.initialized);
        assert!(!vault.exists());
        assert_eq!(
            std::fs::read_to_string(state.join("residue")).unwrap(),
            "partial"
        );

        // A valid state bound to another Vault must be rejected without
        // changing either backend or the existing configuration.
        let other_vault = root.join("other-notes");
        let other_state = root.join("other-state");
        use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
        let id = init_space(
            &MindSpaceConfig::for_paths(other_vault.clone(), other_state.clone()),
            "Other",
            SpaceKind::Personal,
        )
        .unwrap()
        .space_id;
        std::fs::write(
            &config_path,
            format!(
                "[mindspace]\nenabled = false\nvault_path = \"{}\"\nstate_path = \"{}\"\nspace_id = \"{}\"\n",
                toml_path(&vault),
                toml_path(&other_state),
                id
            ),
        )
        .unwrap();
        host.shutdown_workers().await;
        let mismatched = runtime(root);
        let status = mismatched.query_status(None);
        assert_eq!(
            status.initialization_state,
            leveler_client_protocol::UiMindSpaceInitializationState::InvalidOrInaccessible,
            "{status:?}"
        );
        assert_eq!(status.error_code.as_deref(), Some("VAULT_MISSING"));
        assert!(!status.initialized);
        assert!(status.error.is_some());
        assert!(
            std::fs::read_to_string(&config_path)
                .unwrap()
                .contains("enabled = false")
        );
        mismatched.shutdown_workers().await;
    }

    #[tokio::test]
    async fn setup_errors_carry_structured_codes_and_partial_init_recovers_safely() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = runtime(root);
        let vault = root.join("notes");
        let state = root.join("state");

        // Non-empty target is classified without consuming or changing content.
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("Keep.md"), "keep-user-content").unwrap();
        let error = host
            .configure_space_detailed(
                true,
                "Blocked",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "DIRECTORY_NOT_EMPTY", "{error:?}");
        assert_eq!(
            std::fs::read_to_string(vault.join("Keep.md")).unwrap(),
            "keep-user-content"
        );
        assert!(!state.exists());

        // Invalid paths are classified separately from non-empty folders.
        let error = host
            .configure_space_detailed(true, "Relative", "relative/vault", state.to_str().unwrap())
            .await
            .unwrap_err();
        assert!(
            matches!(error.code, "INVALID_PATH" | "CONFIGURATION"),
            "{error:?}"
        );

        // Unknown residue is not treated as recoverable initialization.
        let residue_state = root.join("residue-state");
        std::fs::create_dir_all(&residue_state).unwrap();
        std::fs::write(residue_state.join("unknown.bin"), "x").unwrap();
        let error = host
            .configure_space_detailed(
                true,
                "Residue",
                root.join("residue-vault").to_str().unwrap(),
                residue_state.to_str().unwrap(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "DIRECTORY_NOT_EMPTY", "{error:?}");
        assert_eq!(
            std::fs::read_to_string(residue_state.join("unknown.bin")).unwrap(),
            "x"
        );

        // Known partial residue (canonical empty Vault layout + missing state DB)
        // is recorded as incomplete and can be completed in place without
        // deleting or overwriting the existing Home file.
        let partial_vault = root.join("partial-vault");
        let partial_state = root.join("partial-state");
        std::fs::create_dir_all(partial_vault.join("03-Knowledge")).unwrap();
        std::fs::create_dir_all(partial_vault.join("00-Inbox")).unwrap();
        std::fs::write(partial_vault.join("Home.md"), "# keep home\n").unwrap();
        std::fs::create_dir_all(&partial_state).unwrap();
        let partial_config = root.join("partial.toml");
        std::fs::write(
            &partial_config,
            format!(
                "[mindspace]\nenabled = false\nvault_path = \"{}\"\nstate_path = \"{}\"\n",
                toml_path(&partial_vault),
                toml_path(&partial_state)
            ),
        )
        .unwrap();
        let _ = partial_config;
        let partial = runtime(root);
        let status = partial.query_status(None);
        // The active config above has not been written to root/config.toml yet;
        // verify recovery through the explicit create path instead.
        let id = partial
            .configure_space_detailed(
                true,
                "Recovered",
                partial_vault.to_str().unwrap(),
                partial_state.to_str().unwrap(),
            )
            .await
            .unwrap();
        assert!(id.starts_with("sp_"));
        assert!(
            std::fs::read_to_string(partial_vault.join("Home.md"))
                .unwrap()
                .contains("# keep home\n"),
            "recovery must preserve the existing home content"
        );
        assert!(partial_vault.join("03-Knowledge").is_dir());
        assert!(partial_state.join("state.sqlite").is_file());
        assert!(
            !status.initialized,
            "initial state must not claim the unrelated default space is initialized"
        );
        host.shutdown_workers().await;
        partial.shutdown_workers().await;
    }

    #[tokio::test]
    async fn incomplete_state_database_with_no_space_is_detected_and_recovered() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let vault = root.join("notes");
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        {
            let _store =
                leveler_mindspace::StateStore::open_or_create(&state.join("state.sqlite")).unwrap();
        }
        std::fs::write(
            root.join("config.toml"),
            format!(
                "[mindspace]\nenabled = false\nvault_path = \"{}\"\nstate_path = \"{}\"\n",
                toml_path(&vault),
                toml_path(&state)
            ),
        )
        .unwrap();
        let host = runtime(root);
        let status = host.query_status(None);
        assert_eq!(
            status.initialization_state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializationIncomplete,
            "{status:?}"
        );
        assert_eq!(status.error_code.as_deref(), Some("STATE_INCOMPLETE"));
        let id = host
            .configure_space_detailed(
                true,
                "Recovered State",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await
            .unwrap();
        assert!(id.starts_with("sp_"));
        let recovered = host.query_status(None);
        assert_eq!(
            recovered.initialization_state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializedEnabled
        );
        assert_eq!(recovered.active_space.unwrap().name, "Recovered State");
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn create_on_existing_initialized_space_reports_already_initialized() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let host = runtime(root);
        let vault = root.join("notes");
        let state = root.join("state");
        let id = host
            .configure_space(
                true,
                "Existing",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await
            .unwrap();
        let config_before = std::fs::read(root.join("config.toml")).unwrap();
        let state_bytes = std::fs::read(state.join("state.sqlite")).unwrap();
        // Configuring starts the watcher, whose startup full reconcile takes the
        // scope lease; wait until that observable reconcile completes so the
        // duplicate-configure check below runs on an idle Space.
        let watcher_status = host.watcher_status_arc();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while watcher_status.lock().unwrap().reconciles == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("initial watcher reconcile did not finish");
        let error = host
            .configure_space_detailed(
                true,
                "Duplicate",
                vault.to_str().unwrap(),
                state.to_str().unwrap(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "ALREADY_INITIALIZED", "{error:?}");
        assert_eq!(
            std::fs::read(root.join("config.toml")).unwrap(),
            config_before
        );
        let status = host.query_status(None);
        assert_eq!(status.active_space.unwrap().space_id, id);
        assert_eq!(status.spaces.len(), 1);
        assert!(!state_bytes.is_empty());
        host.shutdown_workers().await;
    }

    #[test]
    fn new_space_suggestions_use_first_free_directory_without_creating_paths() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("leveler-mindspace");
        assert_eq!(available_new_space_path(&base), base);
        assert!(!base.exists());

        std::fs::create_dir_all(&base).unwrap();
        assert_eq!(available_new_space_path(&base), base);
        std::fs::write(base.join("note.md"), "keep").unwrap();
        let second = dir.path().join("leveler-mindspace-2");
        assert_eq!(available_new_space_path(&base), second);
        assert!(!second.exists());

        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("keep"), "occupied").unwrap();
        let third = dir.path().join("leveler-mindspace-3");
        assert_eq!(available_new_space_path(&base), third);

        let file_base = dir.path().join("file-target");
        std::fs::write(&file_base, "not a directory").unwrap();
        assert_eq!(
            available_new_space_path(&file_base),
            dir.path().join("file-target-2")
        );
        let empty_second = dir.path().join("file-target-2");
        std::fs::create_dir_all(&empty_second).unwrap();
        assert_eq!(available_new_space_path(&file_base), empty_second);
    }

    #[test]
    fn create_suggestions_ignore_existing_space_paths_and_skip_occupied_state() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let occupied_state = home.join("mindspace");
        std::fs::create_dir_all(&occupied_state).unwrap();
        std::fs::write(occupied_state.join("state.sqlite"), "existing state").unwrap();
        let old_vault = home.join("Documents").join("MindSpace");
        let config = format!(
            "[mindspace]\nenabled = true\nvault_path = \"{}\"\nstate_path = \"{}\"\n",
            toml_path(&old_vault),
            toml_path(&occupied_state)
        );
        std::fs::write(home.join("config.toml"), config).unwrap();
        let runtime = runtime(home);
        let (vault, state) = runtime.suggested_new_space_paths();
        assert_eq!(
            PathBuf::from(&state),
            home.join("mindspace-2"),
            "occupied default state must fall back to an unused sibling"
        );
        assert_ne!(PathBuf::from(&vault), old_vault);
        assert!(
            PathBuf::from(&vault)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("leveler-mindspace")),
            "create default should be the new product default, got {vault}"
        );
        let status = runtime.query_status(None);
        assert_eq!(status.suggested_state_path.as_deref(), Some(state.as_str()));
        assert_eq!(status.suggested_vault_path.as_deref(), Some(vault.as_str()));
        assert_eq!(
            status.vault_path.as_deref(),
            Some(old_vault.to_string_lossy().as_ref()),
            "open-existing form keeps the configured explicit path"
        );
        assert_eq!(
            status.state_path.as_deref(),
            Some(occupied_state.to_string_lossy().as_ref())
        );
    }
}
