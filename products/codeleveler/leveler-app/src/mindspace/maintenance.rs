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
use leveler_mindspace::StateStore;
use leveler_mindspace::backup::{
    self, BackupCreateOutcome, BackupSummary, BackupVerifyReport, RestoreOptions, RestoreOutcome,
    RestorePreflight,
};

use super::MindSpaceRuntime;
use super::cutover::{self, BackendStatus, CutoverDirection, CutoverOutcome, CutoverPreflight};
use crate::config_manager::ReloadOrigin;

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

    fn active_scope_lease_count(
        config: &leveler_mindspace::MindSpaceConfig,
    ) -> Result<usize, String> {
        if !config.state_db_path().is_file() {
            return Ok(0);
        }
        let state = StateStore::open_existing(&config.state_db_path())
            .map_err(|error| format!("MindSpace state unavailable: {error}"))?;
        let now = chrono::Utc::now().timestamp();
        state
            .list_active_scope_leases(now)
            .map(|leases| leases.len())
            .map_err(|error| format!("MindSpace scope leases unreadable: {error}"))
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
        let mut mapped = map_restore_preflight(preflight);
        // Restore swaps the whole state directory; an active writer would be
        // reading or committing into displaced data. Fail closed like cutover.
        match Self::active_scope_lease_count(&config) {
            Ok(leases) if leases > 0 => {
                mapped.ok = false;
                mapped.blockers.push(format!(
                    "{leases} active MindSpace scope lease(s); finish or stop running sessions/workers first"
                ));
            }
            Ok(_) => {}
            Err(error) => {
                mapped.ok = false;
                mapped.blockers.push(error);
            }
        }
        Ok(mapped)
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
        let preflight =
            self.restore_preflight(backup_id, replace_existing, allow_forget_revival)?;
        if !preflight.ok {
            return Err(format!(
                "restore preflight blocked: {}",
                preflight.blockers.join("; ")
            ));
        }
        let config = self.maintenance_config()?;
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
        let _ = self.config.reload(ReloadOrigin::Command, true).await;
        match direction {
            CutoverDirection::ToMindSpace => {
                if let Ok(Some(binding)) = self.resolve_binding() {
                    self.spawn_scheduler();
                    self.ensure_watcher_task(binding);
                }
            }
            CutoverDirection::ToLegacy => {
                self.shutdown_workers().await;
                self.stop_watcher().await;
            }
        }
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
