//! R4 MindSpace resource asset handlers and controlled document evidence
//! proposal runner.

use std::sync::Arc;

use leveler_client_protocol::{
    UiMindSpaceActionResult, UiMindSpaceAssetDetail, UiMindSpaceAssetPage,
    UiMindSpaceAssetSearchPage,
};
use leveler_core::SessionId;
use leveler_mindspace::MindSpaceService;
use leveler_mindspace::asset::{AssetImportMode, ParseStatus};
use leveler_mindspace::model::{Observation, ObservationKind, ObservationStatus, now_utc_rfc3339};

use super::dream::{self, ClaimedObservationInfo};
use super::organizer;
use super::projection;
use super::{Language, MindSpaceRuntime};
use crate::Application;

const MAX_ASSET_IMPORT_PATH_BYTES: usize = 4096;
const MAX_ASSET_PROPOSAL_CHUNKS: usize = 8;
const MAX_ASSET_PROPOSAL_FOCUS_CHARS: usize = 200;
const MAX_OBSERVATION_BODY_BYTES: usize = 8 * 1024;

impl MindSpaceRuntime {
    pub(crate) fn list_assets(
        &self,
        requested_space: Option<&str>,
        parse_status: Option<&str>,
        limit: u16,
        offset: u32,
    ) -> Result<UiMindSpaceAssetPage, String> {
        let opened = self.open_service_for_space(requested_space)?;
        projection::list_assets(&opened.service, parse_status, limit, offset)
    }

    pub(crate) fn read_asset(
        &self,
        requested_space: Option<&str>,
        asset_id: &str,
        max_original_bytes: u32,
        max_chunks: u16,
    ) -> Result<UiMindSpaceAssetDetail, String> {
        let opened = self.open_service_for_space(requested_space)?;
        let mut detail =
            projection::read_asset(&opened.service, asset_id, max_original_bytes, max_chunks)?;
        detail.visual_analyses = super::visual::analysis_views(&opened.service, asset_id)?;
        let (models, default_model, unavailable_reason) =
            super::visual::vision_models_for_runtime(self);
        let unavailable_code =
            super::visual::vision_unavailable_code(&models, &unavailable_reason)
                .map(str::to_owned);
        detail.vision_models = models;
        detail.default_vision_model = default_model;
        detail.vision_unavailable_reason = unavailable_reason;
        detail.vision_unavailable_code = unavailable_code;
        Ok(detail)
    }

    pub(crate) fn search_assets(
        &self,
        requested_space: Option<&str>,
        query: &str,
        limit: u16,
        offset: u32,
    ) -> Result<UiMindSpaceAssetSearchPage, String> {
        let opened = self.open_service_for_space(requested_space)?;
        projection::search_assets(&opened.service, query, limit, offset)
    }

    pub(crate) fn import_asset(
        &self,
        requested_space: Option<&str>,
        session_id: Option<&str>,
        path: &str,
        reference_only: bool,
    ) -> UiMindSpaceActionResult {
        let path = path.trim();
        if path.is_empty()
            || path.len() > MAX_ASSET_IMPORT_PATH_BYTES
            || path.chars().any(|ch| ch == '\0' || ch.is_control())
        {
            return projection::action_failed(
                "import_asset",
                "asset path must be a bounded non-empty local path",
            );
        }
        let path = std::path::PathBuf::from(path);
        if !path.is_absolute() {
            return projection::action_failed("import_asset", "asset source path must be absolute");
        }
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("import_asset", error),
        };
        let now = now_utc_rfc3339();
        let mode = if reference_only {
            AssetImportMode::ExternalReference
        } else {
            AssetImportMode::Managed
        };
        match opened.service.import_asset_file(&path, mode, &now) {
            Ok(outcome) => {
                let (_, available, _) = opened.service.inspect_asset(&outcome.asset);
                let parse_status = outcome.asset.parse_status;
                let (ok, status, mut message) = match parse_status {
                    ParseStatus::Parsed | ParseStatus::Partial | ParseStatus::MetadataOnly => {
                        if outcome.deduplicated {
                            (
                                true,
                                "deduplicated".to_owned(),
                                format!(
                                    "Asset already imported as {} ({}); original bytes verified.",
                                    outcome.asset.asset_id, outcome.asset.original_filename
                                ),
                            )
                        } else if reference_only {
                            (
                                true,
                                "registered".to_owned(),
                                format!(
                                    "External reference {} registered without copying; extraction requires explicit authorization.",
                                    outcome.asset.asset_id
                                ),
                            )
                        } else {
                            (
                                true,
                                "applied".to_owned(),
                                format!(
                                    "Asset {} imported ({}); parse status {}, {} chunk(s).",
                                    outcome.asset.asset_id,
                                    outcome.asset.original_filename,
                                    parse_status.as_str(),
                                    outcome.chunk_count
                                ),
                            )
                        }
                    }
                    ParseStatus::Pending => (
                        true,
                        "registered".to_owned(),
                        format!(
                            "Asset {} registered; parse status pending.",
                            outcome.asset.asset_id
                        ),
                    ),
                    ParseStatus::TextUnavailable => (
                        false,
                        "text_unavailable".to_owned(),
                        format!(
                            "Asset {} stored and hash-verified, but no text was available: {}",
                            outcome.asset.asset_id,
                            outcome
                                .asset
                                .parse_error
                                .clone()
                                .unwrap_or_else(|| "no extractable text".to_owned())
                        ),
                    ),
                    ParseStatus::Failed => (
                        false,
                        "parse_failed".to_owned(),
                        format!(
                            "Asset {} stored and hash-verified, but parsing failed: {}",
                            outcome.asset.asset_id,
                            outcome
                                .asset
                                .parse_error
                                .clone()
                                .unwrap_or_else(|| "unknown parse failure".to_owned())
                        ),
                    ),
                };
                if outcome.index_synced
                    && parse_status == ParseStatus::Parsed
                    && !outcome.deduplicated
                {
                    message.push_str(" Search index synced.");
                } else if !outcome.index_synced && !reference_only {
                    message.push_str(" Search index is pending; run retry or rebuild index.");
                }
                let _ = session_id;
                UiMindSpaceActionResult {
                    action: "import_asset".to_owned(),
                    status,
                    ok,
                    message,
                    asset_id: Some(outcome.asset.asset_id),
                    asset_status: Some(outcome.asset.status.as_str().to_owned()),
                    asset_parse_status: Some(parse_status.as_str().to_owned()),
                    asset_available: Some(available),
                    asset_chunks: Some(outcome.chunk_count as u64),
                    deduplicated: Some(outcome.deduplicated),
                    content_hash: Some(outcome.asset.content_hash),
                    warnings: outcome.warnings,
                    ..UiMindSpaceActionResult::default()
                }
            }
            Err(error) => projection::action_failed("import_asset", error.to_string()),
        }
    }

    pub(crate) fn retry_asset(
        &self,
        requested_space: Option<&str>,
        asset_id: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("parse_asset", error),
        };
        let now = now_utc_rfc3339();
        match opened.service.retry_asset_parse(asset_id, &now) {
            Ok(asset) => asset_action_result(
                "parse_asset",
                &opened.service,
                asset,
                "Asset re-parsed from verified original bytes.",
            ),
            Err(error) => projection::action_failed("parse_asset", error.to_string()),
        }
    }

    pub(crate) fn extract_asset(
        &self,
        requested_space: Option<&str>,
        asset_id: &str,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("extract_asset", error),
        };
        let now = now_utc_rfc3339();
        match opened.service.extract_external_asset(asset_id, &now) {
            Ok(asset) => asset_action_result(
                "extract_asset",
                &opened.service,
                asset,
                "External reference content extracted and indexed.",
            ),
            Err(error) => projection::action_failed("extract_asset", error.to_string()),
        }
    }

    pub(crate) fn forget_asset(
        &self,
        requested_space: Option<&str>,
        asset_id: &str,
        expected_content_hash: &str,
        remove_original: Option<bool>,
    ) -> UiMindSpaceActionResult {
        let opened = match self.open_service_for_space(requested_space) {
            Ok(opened) => opened,
            Err(error) => return projection::action_failed("forget_asset", error),
        };
        let now = now_utc_rfc3339();
        match opened.service.forget_asset(
            asset_id,
            expected_content_hash,
            leveler_mindspace::ForgetReason::UserRequest,
            remove_original.unwrap_or(true),
            &now,
        ) {
            Ok(outcome) => {
                let ok = !outcome.quarantined;
                let status = if outcome.quarantined {
                    "quarantined"
                } else if outcome.already_forgotten {
                    "already_applied"
                } else {
                    "applied"
                };
                UiMindSpaceActionResult {
                    action: "forget_asset".to_owned(),
                    status: status.to_owned(),
                    ok,
                    message: if outcome.quarantined {
                        "Forget quarantined the original: bytes no longer matched the forgotten hash; the file was left untouched.".to_owned()
                    } else if outcome.already_forgotten {
                        format!("Asset {asset_id} was already forgotten.")
                    } else {
                        format!(
                            "Asset {asset_id} forgotten; {} derived chunk(s) removed, original_removed={}.",
                            outcome.derived_chunks_removed, outcome.original_removed
                        )
                    },
                    asset_id: Some(asset_id.to_owned()),
                    asset_status: Some("forgotten".to_owned()),
                    content_hash: Some(outcome.content_hash),
                    ..UiMindSpaceActionResult::default()
                }
            }
            Err(error) => projection::action_failed("forget_asset", error.to_string()),
        }
    }

    pub(crate) fn begin_asset_proposal(
        &self,
        requested_space: Option<&str>,
        session_id: &str,
        asset_id: &str,
        focus: Option<&str>,
    ) -> Result<(String, UiMindSpaceActionResult), String> {
        let focus = normalize_focus(focus)?;
        let opened = self.open_service_for_space(requested_space)?;
        let asset = opened
            .service
            .get_asset(asset_id)
            .map_err(|error| error.to_string())?;
        if !asset.is_active() {
            return Err(format!("asset {asset_id} was forgotten"));
        }
        let (_, available, detail) = opened.service.inspect_asset(&asset);
        if !available {
            return Err(format!(
                "asset original cannot be verified: {}",
                detail.unwrap_or_else(|| asset.storage_state.clone())
            ));
        }
        let chunks = opened
            .service
            .state()
            .list_asset_chunks(&opened.service.space().space_id, asset_id)
            .map_err(|error| error.to_string())?;
        if chunks.is_empty() {
            return Err(format!(
                "asset {asset_id} has no extracted text evidence (status {})",
                asset.parse_status.as_str()
            ));
        }
        let seed = format!(
            "{}\0{}\0{}\0{}",
            opened.service.space().space_id,
            asset_id,
            session_id,
            focus.as_deref().unwrap_or("")
        );
        let operation_id = leveler_mindspace::ids::deterministic_id(
            "op",
            "mkp-asset-proposal-op-v1",
            seed.as_bytes(),
        )
        .map_err(|error| error.to_string())?;
        let accepted = UiMindSpaceActionResult {
            action: "asset_proposal".to_owned(),
            status: "accepted".to_owned(),
            ok: true,
            message: format!(
                "Accepted asset evidence proposal request for {} ({} chunk(s) available).",
                asset.original_filename,
                chunks.len()
            ),
            asset_id: Some(asset_id.to_owned()),
            asset_status: Some(asset.status.as_str().to_owned()),
            asset_parse_status: Some(asset.parse_status.as_str().to_owned()),
            asset_chunks: Some(chunks.len() as u64),
            ..UiMindSpaceActionResult::default()
        };
        Ok((operation_id, accepted))
    }
}

fn normalize_focus(focus: Option<&str>) -> Result<Option<String>, String> {
    let focus = focus.map(str::trim).filter(|value| !value.is_empty());
    match focus {
        None => Ok(None),
        Some(value) if value.chars().count() > MAX_ASSET_PROPOSAL_FOCUS_CHARS => Err(format!(
            "focus exceeds {MAX_ASSET_PROPOSAL_FOCUS_CHARS} characters"
        )),
        Some(value) if value.chars().any(|ch| ch == '\0' || ch.is_control()) => {
            Err("focus contains control characters".to_owned())
        }
        Some(value) => Ok(Some(value.to_owned())),
    }
}

fn asset_action_result(
    action: &str,
    service: &MindSpaceService,
    asset: leveler_mindspace::Asset,
    message: &str,
) -> UiMindSpaceActionResult {
    let (_, available, _) = service.inspect_asset(&asset);
    let chunks = service
        .state()
        .count_asset_chunks(&service.space().space_id, &asset.asset_id)
        .unwrap_or(0);
    let parse_status = asset.parse_status;
    let ok = !matches!(
        parse_status,
        ParseStatus::Failed | ParseStatus::TextUnavailable
    );
    let text = if parse_status == ParseStatus::Failed {
        format!(
            "{message} Parsing failed: {}",
            asset.parse_error.clone().unwrap_or_default()
        )
    } else if parse_status == ParseStatus::TextUnavailable {
        format!(
            "{message} No extractable text: {}",
            asset.parse_error.clone().unwrap_or_default()
        )
    } else {
        format!("{message} Parse status {}.", parse_status.as_str())
    };
    UiMindSpaceActionResult {
        action: action.to_owned(),
        status: if ok { "applied" } else { "parse_failed" }.to_owned(),
        ok,
        message: text,
        asset_id: Some(asset.asset_id),
        asset_status: Some(asset.status.as_str().to_owned()),
        asset_parse_status: Some(parse_status.as_str().to_owned()),
        asset_available: Some(available),
        asset_chunks: Some(chunks as u64),
        content_hash: Some(asset.content_hash),
        ..UiMindSpaceActionResult::default()
    }
}

pub(crate) fn asset_proposal_result(
    query_id: Option<leveler_core::CommandId>,
    asset_id: &str,
    proposal_ids: &[String],
    error: Option<&str>,
) -> leveler_client_protocol::RuntimeEvent {
    let result = match error {
        Some(error) => {
            let mut failed = projection::action_failed("asset_proposal", error.to_owned());
            failed.asset_id = Some(asset_id.to_owned());
            failed
        }
        None if proposal_ids.is_empty() => UiMindSpaceActionResult {
            action: "asset_proposal".to_owned(),
            status: "unchanged".to_owned(),
            ok: true,
            message: "Organizer found no knowledge change to propose from the selected document evidence."
                .to_owned(),
            asset_id: Some(asset_id.to_owned()),
            ..UiMindSpaceActionResult::default()
        },
        None => UiMindSpaceActionResult {
            action: "asset_proposal".to_owned(),
            status: "applied".to_owned(),
            ok: true,
            message: format!(
                "Organizer created {} proposal(s) with document source lineage.",
                proposal_ids.len()
            ),
            asset_id: Some(asset_id.to_owned()),
            proposal_ids: proposal_ids.to_vec(),
            ..UiMindSpaceActionResult::default()
        },
    };
    leveler_client_protocol::RuntimeEvent::MindSpaceAssetProposalFinished {
        query_id,
        asset_id: asset_id.to_owned(),
        result: Box::new(result),
    }
}

struct PreparedAssetEvidence {
    claimed: Vec<ClaimedObservationInfo>,
    payload: String,
    language: Language,
}

fn select_asset_chunks(
    chunks: &[leveler_mindspace::AssetChunk],
    focus: Option<&str>,
) -> Vec<leveler_mindspace::AssetChunk> {
    if let Some(focus) = focus {
        let terms: Vec<String> = leveler_memory::tokenize_query(focus)
            .into_iter()
            .map(|term| term.to_lowercase())
            .collect();
        if !terms.is_empty() {
            let mut matched: Vec<&leveler_mindspace::AssetChunk> = chunks
                .iter()
                .filter(|chunk| {
                    let lower = chunk.text.to_lowercase();
                    terms.iter().any(|term| lower.contains(term))
                })
                .collect();
            if matched.is_empty() {
                matched = chunks.iter().collect();
            }
            return matched
                .into_iter()
                .take(MAX_ASSET_PROPOSAL_CHUNKS)
                .cloned()
                .collect();
        }
    }
    chunks
        .iter()
        .take(MAX_ASSET_PROPOSAL_CHUNKS)
        .cloned()
        .collect()
}

fn bounded_body_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn chunk_location_label(chunk: &leveler_mindspace::AssetChunk) -> String {
    if let Some(page) = chunk.page_number {
        return format!("page {page}");
    }
    if let Some(paragraph) = chunk.paragraph_index {
        return format!("paragraph {paragraph}");
    }
    if let Some(kind) = chunk
        .locator
        .get("kind")
        .and_then(serde_json::Value::as_str)
    {
        if kind == "docx_table_row" {
            let table = chunk
                .locator
                .get("table")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let row = chunk
                .locator
                .get("row")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            return format!("table {table} row {row}");
        }
        if kind == "text_lines" {
            let start = chunk
                .locator
                .get("line_start")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            let end = chunk
                .locator
                .get("line_end")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(start);
            return format!("lines {start}-{end}");
        }
    }
    format!("chunk {}", chunk.chunk_index)
}

pub(crate) async fn run_asset_proposal(
    app: Arc<Application>,
    session_id: SessionId,
    requested_space: Option<String>,
    asset_id: String,
    focus: Option<String>,
    operation_id: String,
) -> (Vec<String>, Option<String>) {
    match run_asset_proposal_inner(
        app,
        session_id,
        requested_space,
        asset_id,
        focus,
        operation_id,
    )
    .await
    {
        Ok(ids) => (ids, None),
        Err(error) => (Vec::new(), Some(error)),
    }
}

async fn run_asset_proposal_inner(
    app: Arc<Application>,
    session_id: SessionId,
    requested_space: Option<String>,
    asset_id: String,
    focus: Option<String>,
    operation_id: String,
) -> Result<Vec<String>, String> {
    let prepared = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let session_id = session_id.clone();
        let asset_id = asset_id.clone();
        let focus = focus.clone();
        let operation_id = operation_id.clone();
        tokio::task::spawn_blocking(move || -> Result<PreparedAssetEvidence, String> {
            let opened = app.mindspace().open_service_for_space(requested_space.as_deref())?;
            let service = &opened.service;
            let space_id = service.space().space_id.clone();
            let asset = service
                .get_asset(&asset_id)
                .map_err(|error| error.to_string())?;
            if !asset.is_active() {
                return Err(format!("asset {asset_id} was forgotten"));
            }
            let (_, available, detail) = service.inspect_asset(&asset);
            if !available {
                return Err(format!(
                    "asset original cannot be verified: {}",
                    detail.unwrap_or_else(|| asset.storage_state.clone())
                ));
            }
            let chunks = service
                .state()
                .list_asset_chunks(&space_id, &asset_id)
                .map_err(|error| error.to_string())?;
            let selected = select_asset_chunks(&chunks, focus.as_deref());
            if selected.is_empty() {
                return Err(format!(
                    "asset {asset_id} has no extracted text evidence (status {})",
                    asset.parse_status.as_str()
                ));
            }
            let language = Language::resolve(app.config_manager().snapshot().loaded.lang.as_deref());
            let now = now_utc_rfc3339();
            let mut claimed = Vec::with_capacity(selected.len());
            for chunk in selected {
                if let Err(error) = leveler_mindspace::secret::ensure_no_secret(&chunk.text) {
                    return Err(format!(
                        "selected document evidence contains credential-like content and cannot be sent to a model: {error}"
                    ));
                }
                let seed = format!(
                    "{}\0{}\0{}\0{}",
                    space_id, operation_id, asset_id, chunk.chunk_id
                );
                let observation_id = leveler_mindspace::ids::deterministic_id(
                    "obs",
                    "mkp-asset-observation-v1",
                    seed.as_bytes(),
                )
                .map_err(|error| error.to_string())?;
                let location = chunk_location_label(&chunk);
                let statement = format!(
                    "Document evidence from {} ({})",
                    asset.display_name, location
                );
                let body = bounded_body_bytes(&chunk.text, MAX_OBSERVATION_BODY_BYTES);
                let observation = if let Some(existing) = service
                    .state()
                    .get_observation(&space_id, &observation_id)
                    .map_err(|error| error.to_string())?
                {
                    existing
                } else {
                    let observation = Observation {
                        schema_version: 1,
                        observation_id: observation_id.clone(),
                        space_id: space_id.clone(),
                        source_id: Some(chunk.source_id.clone()),
                        kind: ObservationKind::Reference,
                        statement: statement.chars().take(300).collect(),
                        body: Some(body),
                        topic_hint: Some(
                            asset
                                .display_name
                                .chars()
                                .take(120)
                                .collect::<String>(),
                        ),
                        keywords: vec![
                            "asset".to_owned(),
                            asset.asset_kind.as_str().to_owned(),
                        ],
                        aliases: Vec::new(),
                        status: ObservationStatus::Pending,
                        content_hash: leveler_mindspace::exchange::hash_bytes(
                            format!(
                                "{}\0{}\0{}\0{}",
                                asset.content_hash, chunk.text_hash, chunk.chunk_id, operation_id
                            )
                            .as_bytes(),
                        ),
                        created_at: now.clone(),
                        consumed_by_operation: None,
                        origin: serde_json::json!({
                            "kind": "asset_evidence",
                            "asset_id": asset_id,
                            "chunk_id": chunk.chunk_id,
                            "source_id": chunk.source_id,
                            "page": chunk.page_number,
                            "paragraph": chunk.paragraph_index,
                            "chunk_origin": chunk.origin.as_str(),
                            "model_derived": matches!(
                                chunk.origin,
                                leveler_mindspace::asset::ChunkOrigin::Ocr
                                    | leveler_mindspace::asset::ChunkOrigin::ModelDescription
                            ),
                            "operation_id": operation_id,
                            "focus": focus,
                        }),
                    };
                    service
                        .state()
                        .insert_observation(&observation)
                        .map_err(|error| error.to_string())?;
                    observation
                };
                if matches!(
                    observation.status,
                    ObservationStatus::Forgotten | ObservationStatus::Rejected
                ) {
                    continue;
                }
                claimed.push(ClaimedObservationInfo {
                    relative_path: format!("asset/{asset_id}/{}", chunk.chunk_id),
                    observation,
                });
            }
            if claimed.is_empty() {
                return Err("asset evidence observations are unavailable".to_owned());
            }
            let payload = organizer::build_payload(service, &session_id, &claimed, language)?;
            Ok(PreparedAssetEvidence {
                claimed,
                payload,
                language,
            })
        })
        .await
        .map_err(|error| format!("asset proposal preparation task failed: {error}"))?
    }?;

    let db = app
        .open_database()
        .await
        .map_err(|error| format!("asset proposal database unavailable: {error}"))?;
    let model = app
        .mindspace()
        .default_model_for_scheduler(&db)
        .await
        .map_err(|error| format!("no model is available for asset proposal: {error}"))?;
    let registry = app.config_manager().snapshot().registry.clone();
    let cancel = tokio_util::sync::CancellationToken::new();
    let raw = dream::request_asset_plan(
        &registry,
        &model,
        &db,
        &session_id,
        &prepared.payload,
        &cancel,
    )
    .await?;
    let now = now_utc_rfc3339();
    let outcome = {
        let app = app.clone();
        let requested_space = requested_space.clone();
        let session_id = session_id.clone();
        let model = model.clone();
        let operation_id = operation_id.clone();
        let claimed = prepared.claimed.clone();
        let language = prepared.language;
        let now = now.clone();
        tokio::task::spawn_blocking(
            move || -> Result<(Vec<String>, serde_json::Value), String> {
                let opened = app
                    .mindspace()
                    .open_service_for_space(requested_space.as_deref())?;
                let service = &opened.service;
                let plan = organizer::normalize_plan(
                    service,
                    &operation_id,
                    &session_id,
                    &model,
                    raw,
                    &claimed,
                    language,
                    &now,
                )?;
                let applied = dream::apply_stored_plan_with_override(service, &plan, &now, false)?;
                let _ = dream::record_plan_issues(service, &plan, &now);
                let cited = dream::cited_ids(&plan);
                let assessment_cited = dream::assessment_cited_ids(&plan);
                dream::settle_observations(
                    service,
                    &claimed,
                    &cited,
                    &assessment_cited,
                    &operation_id,
                    applied.proposal_ids.is_empty(),
                )?;
                if service.auto_commit_low_auto_enabled().unwrap_or(false)
                    && let Err(error) = service.auto_commit_low_auto(16, &now)
                {
                    tracing::warn!(%error, "MindSpace asset proposal low_auto policy pass failed");
                }
                let summary = dream::plan_summary(&plan);
                let _ = service.state().record_audit(
                    Some(&service.space().space_id),
                    Some("organizer"),
                    "asset_proposal_generated",
                    Some("asset"),
                    Some(&operation_id),
                    Some(&serde_json::json!({
                        "operation_id": operation_id,
                        "proposal_ids": applied.proposal_ids,
                        "plan": summary,
                    })),
                    &now,
                );
                Ok((applied.proposal_ids, summary))
            },
        )
        .await
        .map_err(|error| format!("asset proposal apply task failed: {error}"))?
    }?;
    let _ = outcome.1;
    Ok(outcome.0)
}
