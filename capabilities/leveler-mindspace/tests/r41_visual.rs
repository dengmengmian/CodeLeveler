//! MindSpace R4.1 model-native vision/OCR persistence, lineage and lifecycle
//! tests (provider execution lives in the product layer).

mod common;

use leveler_mindspace::asset::AssetImportMode;
use leveler_mindspace::ids::deterministic_id;
use leveler_mindspace::model::{EvidenceLevel, now_utc_rfc3339};
use leveler_mindspace::visual::{
    VisualAnalysis, VisualAnalysisKind, VisualAnalysisStatus, VisualModelOutput, VisualUsage,
    build_visual_rows, parse_visual_output, validate_visual_output, visual_options_hash,
};
use leveler_mindspace::{ForgetReason, MindSpaceService};

fn now() -> String {
    now_utc_rfc3339()
}

fn fixture_usize() -> &'static str {
    "r41-visual-test"
}

fn build_analysis(
    service: &MindSpaceService,
    asset_id: &str,
    content_hash: &str,
    kind: VisualAnalysisKind,
    run_index: u32,
) -> VisualAnalysis {
    let space_id = &service.space().space_id;
    let options_hash = visual_options_hash(kind, None, 0, fixture_usize());
    let prompt_version = kind.prompt_version();
    let analysis_id = VisualAnalysis::deterministic_id(
        space_id,
        asset_id,
        content_hash,
        "image",
        kind,
        "test-provider",
        "vision-model",
        prompt_version,
        1,
        &options_hash,
        None,
        run_index,
    )
    .unwrap();
    let task_id = deterministic_id(
        "vst",
        "mkp-visual-task-v1",
        format!("{space_id}\0{asset_id}\0{content_hash}").as_bytes(),
    )
    .unwrap();
    VisualAnalysis {
        schema_version: 1,
        analysis_id,
        task_id,
        space_id: space_id.clone(),
        asset_id: asset_id.to_owned(),
        asset_content_hash: content_hash.to_owned(),
        page_number: None,
        page_identity: "image".to_owned(),
        kind,
        provider: "test-provider".to_owned(),
        model: "vision-model".to_owned(),
        prompt_version: prompt_version.to_owned(),
        result_schema_version: 1,
        options_hash,
        question: None,
        run_index,
        attempt: 0,
        status: VisualAnalysisStatus::WaitingForConsent,
        validation_status: "not_validated".to_owned(),
        consent_scope: None,
        consented_at: None,
        request_dispatched: false,
        cancel_requested: false,
        remote_result_unknown: false,
        input_sha256: None,
        input_bytes: None,
        input_meta: serde_json::json!({}),
        result: None,
        error_code: None,
        error_message: None,
        usage: VisualUsage::default(),
        index_state: "not_applicable".to_owned(),
        created_at: now(),
        updated_at: now(),
        completed_at: None,
    }
}

fn sample_output(text: &str) -> VisualModelOutput {
    VisualModelOutput {
        visible_text: text.to_owned(),
        has_readable_text: true,
        text_regions: vec![text.to_owned()],
        visual_description: "A diagram with a label.".to_owned(),
        elements: vec![leveler_mindspace::VisualElement {
            kind: "text".to_owned(),
            label: text.to_owned(),
            detail: String::new(),
        }],
        interpretations: Vec::new(),
        unknowns: Vec::new(),
        unreadable_regions: Vec::new(),
        answer: None,
    }
}

#[test]
fn visual_output_validation_distinguishes_no_text_from_invalid_json() {
    let blank = VisualModelOutput {
        visible_text: String::new(),
        has_readable_text: false,
        text_regions: Vec::new(),
        visual_description: String::new(),
        elements: Vec::new(),
        interpretations: Vec::new(),
        unknowns: Vec::new(),
        unreadable_regions: Vec::new(),
        answer: None,
    };
    validate_visual_output(VisualAnalysisKind::Ocr, blank.clone()).unwrap();
    let inconsistent = VisualModelOutput {
        has_readable_text: true,
        ..blank.clone()
    };
    let error = validate_visual_output(VisualAnalysisKind::Ocr, inconsistent).unwrap_err();
    assert_eq!(error.code, "VISUAL_OUTPUT_INVALID");
    let blank_understand =
        validate_visual_output(VisualAnalysisKind::Understand, blank).unwrap_err();
    assert_eq!(blank_understand.code, "VISUAL_OUTPUT_INVALID");

    let valid = parse_visual_output(
        VisualAnalysisKind::Ocr,
        r#"{"visible_text":"HELLO","has_readable_text":true,"text_regions":["HELLO"]}"#,
    )
    .unwrap();
    assert_eq!(valid.visible_text, "HELLO");
    let unknown_field = parse_visual_output(
        VisualAnalysisKind::Ocr,
        r#"{"visible_text":"x","has_readable_text":true,"asset_id":"ast_fake"}"#,
    )
    .unwrap_err();
    assert_eq!(unknown_field.code, "VISUAL_OUTPUT_SCHEMA_INVALID");
    let bad_element = parse_visual_output(
        VisualAnalysisKind::Understand,
        r#"{"visible_text":"","has_readable_text":false,"elements":[{"kind":"made_up","label":"x"}]}"#,
    )
    .unwrap_err();
    assert_eq!(bad_element.code, "VISUAL_OUTPUT_INVALID");
}

#[test]
fn visual_completion_builds_model_derived_lineage_search_and_forget() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let png = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/dev/mindspace-r4/fixtures/diagram.png"),
    )
    .unwrap();
    let source_path = fx.dir.path().join("diagram.png");
    std::fs::write(&source_path, &png).unwrap();
    let imported = service
        .import_asset_file(&source_path, AssetImportMode::Managed, &now())
        .unwrap();
    let asset = imported.asset;
    assert_eq!(asset.asset_kind.as_str(), "image");

    let mut analysis = build_analysis(
        &service,
        &asset.asset_id,
        &asset.content_hash,
        VisualAnalysisKind::Ocr,
        1,
    );
    service.insert_visual_analysis(&analysis).unwrap();
    assert_eq!(service.visual_analyses(&asset.asset_id).unwrap().len(), 1);

    analysis.status = VisualAnalysisStatus::Pending;
    analysis.consent_scope = Some(format!("asset:{}:ocr", asset.asset_id));
    analysis.consented_at = Some(now());
    service.update_visual_analysis(&analysis).unwrap();
    let claimed = service
        .claim_visual_analysis(&analysis.analysis_id, &now())
        .unwrap()
        .unwrap();
    assert_eq!(claimed.status, VisualAnalysisStatus::Running);
    assert_eq!(claimed.attempt, 1);

    let mut dispatched = claimed;
    dispatched.request_dispatched = true;
    dispatched.input_sha256 = Some("a".repeat(64));
    dispatched.input_bytes = Some(png.len() as u64);
    dispatched.usage.add_call(120, 30, 0, 0, 44, Some(10));
    service.update_visual_analysis(&dispatched).unwrap();

    let outcome = service
        .complete_visual_analysis(
            dispatched,
            sample_output("R41_MODEL_OCR_TOKEN 中文识别文本"),
            &now(),
        )
        .unwrap();
    assert!(outcome.index_synced);
    assert_eq!(outcome.analysis.status, VisualAnalysisStatus::Completed);
    assert_eq!(outcome.analysis.validation_status, "model_derived");
    assert_eq!(outcome.analysis.usage.total_tokens, 150);
    assert_eq!(outcome.analysis.usage.requests, 1);
    assert!(
        outcome
            .chunks
            .iter()
            .all(|chunk| chunk.origin.as_str() == "ocr")
    );
    let locator = &outcome.chunks[0].locator;
    assert_eq!(locator["analysis_id"], outcome.analysis.analysis_id);
    assert_eq!(locator["visual_kind"], "ocr");
    assert_eq!(locator["visual_page"], "image");
    assert_eq!(locator["model_derived"], true);
    assert!(outcome.sources[0].evidence_level == EvidenceLevel::Claimed);
    assert!(
        outcome.sources[0]
            .verification_note
            .as_deref()
            .unwrap()
            .contains("not manually verified")
    );

    let hits = service.search_assets("R41_MODEL_OCR_TOKEN", 10, 0).unwrap();
    assert_eq!(hits.results.len(), 1);
    assert_eq!(hits.results[0].asset_id, asset.asset_id);
    assert_eq!(hits.results[0].origin.as_deref(), Some("ocr"));
    assert!(hits.results[0].source_id.is_some());

    // A second run replaces the previous derived chunks/source and marks the
    // prior run superseded; old text is no longer searchable.
    let mut second = build_analysis(
        &service,
        &asset.asset_id,
        &asset.content_hash,
        VisualAnalysisKind::Ocr,
        2,
    );
    second.status = VisualAnalysisStatus::Pending;
    service.insert_visual_analysis(&second).unwrap();
    let claimed = service
        .claim_visual_analysis(&second.analysis_id, &now())
        .unwrap()
        .unwrap();
    let outcome2 = service
        .complete_visual_analysis(claimed, sample_output("R41_SECOND_OCR_TOKEN"), &now())
        .unwrap();
    assert_eq!(outcome2.analysis.status, VisualAnalysisStatus::Completed);
    let all = service.visual_analyses(&asset.asset_id).unwrap();
    assert_eq!(
        all.iter()
            .filter(|item| item.status == VisualAnalysisStatus::Superseded)
            .count(),
        1
    );
    assert!(
        service
            .search_assets("R41_MODEL_OCR_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    let hits = service
        .search_assets("R41_SECOND_OCR_TOKEN", 10, 0)
        .unwrap();
    assert_eq!(hits.results.len(), 1);

    // Forget removes visual analyses, derived chunks, sources and index hits;
    // rebuilding the index cannot resurrect them.
    let forgotten = service
        .forget_asset(
            &asset.asset_id,
            &asset.content_hash,
            ForgetReason::UserRequest,
            true,
            &now(),
        )
        .unwrap();
    assert!(forgotten.derived_chunks_removed >= 1);
    assert!(service.visual_analyses(&asset.asset_id).unwrap().is_empty());
    service.rebuild_index().unwrap();
    assert!(
        service
            .search_assets("R41_SECOND_OCR_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    let source = service
        .state()
        .get_source(&service.space().space_id, &outcome2.sources[0].source_id)
        .unwrap()
        .unwrap();
    assert_eq!(source.status.as_str(), "forgotten");
}

#[test]
fn visual_recovery_never_replays_dispatched_unknown_remote_work() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let png = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/dev/mindspace-r4/fixtures/diagram.png"),
    )
    .unwrap();
    let source_path = fx.dir.path().join("diagram.png");
    std::fs::write(&source_path, &png).unwrap();
    let imported = service
        .import_asset_file(&source_path, AssetImportMode::Managed, &now())
        .unwrap();
    let asset = imported.asset;

    let make_running = |kind, run_index, dispatched: bool| {
        let mut analysis = build_analysis(
            &service,
            &asset.asset_id,
            &asset.content_hash,
            kind,
            run_index,
        );
        analysis.status = VisualAnalysisStatus::Running;
        analysis.consent_scope = Some("asset:ocr".to_owned());
        analysis.consented_at = Some(now());
        analysis.request_dispatched = dispatched;
        service.insert_visual_analysis(&analysis).unwrap();
        analysis
    };
    let unknown = make_running(VisualAnalysisKind::Ocr, 1, true);
    let interrupted = make_running(VisualAnalysisKind::Understand, 1, false);

    let report = service.recover_visual_analyses(&now()).unwrap();
    assert_eq!(report.unknown_remote, vec![unknown.analysis_id.clone()]);
    assert_eq!(report.interrupted, vec![interrupted.analysis_id.clone()]);
    let unknown_after = service
        .visual_analysis(&unknown.analysis_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        unknown_after.status,
        VisualAnalysisStatus::UnknownRemoteResult
    );
    assert!(unknown_after.remote_result_unknown);
    assert_eq!(
        unknown_after.error_code.as_deref(),
        Some("VISUAL_REMOTE_RESULT_UNKNOWN")
    );
    let interrupted_after = service
        .visual_analysis(&interrupted.analysis_id)
        .unwrap()
        .unwrap();
    assert_eq!(interrupted_after.status, VisualAnalysisStatus::Interrupted);

    let resumed = service.resume_interrupted_visual_analyses(&now()).unwrap();
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].analysis_id, interrupted.analysis_id);
    assert_eq!(resumed[0].status, VisualAnalysisStatus::Pending);
    let unknown_still = service
        .visual_analysis(&unknown.analysis_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        unknown_still.status,
        VisualAnalysisStatus::UnknownRemoteResult
    );

    // Cancel settles queued work immediately and flags running work without
    // fabricating a provider result.
    let running = {
        let mut analysis = build_analysis(
            &service,
            &asset.asset_id,
            &asset.content_hash,
            VisualAnalysisKind::Ocr,
            2,
        );
        analysis.status = VisualAnalysisStatus::Running;
        analysis.consent_scope = Some("asset:ocr".to_owned());
        service.insert_visual_analysis(&analysis).unwrap();
        analysis
    };
    let cancelled = service
        .cancel_visual_analyses(&asset.asset_id, None, &now())
        .unwrap();
    let pending_row = cancelled
        .iter()
        .find(|item| item.analysis_id == interrupted.analysis_id)
        .unwrap();
    assert_eq!(pending_row.status, VisualAnalysisStatus::Cancelled);
    let running_row = cancelled
        .iter()
        .find(|item| item.analysis_id == running.analysis_id)
        .unwrap();
    assert_eq!(running_row.status, VisualAnalysisStatus::Running);
    assert!(running_row.cancel_requested);
}

#[test]
fn pdf_outline_identifies_text_pages_and_blank_scanned_pages() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/dev/mindspace-r4/fixtures");
    let pdf = std::fs::read(fixtures.join("manual-zh.pdf")).unwrap();
    let outline = leveler_mindspace::parse::pdf_page_outline(&pdf).unwrap();
    assert_eq!(outline.len(), 2);
    assert!(outline[0].has_reliable_text());
    assert!(outline[1].has_reliable_text());
    assert_eq!(outline[0].page_number, 1);

    let outline_err = leveler_mindspace::parse::pdf_page_outline(b"not a pdf").unwrap_err();
    assert!(outline_err.contains("corrupt") || outline_err.contains("unreadable"));
}

#[test]
fn visual_rows_are_bounded_and_deterministic() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let png = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/dev/mindspace-r4/fixtures/diagram.png"),
    )
    .unwrap();
    let source_path = fx.dir.path().join("diagram.png");
    std::fs::write(&source_path, &png).unwrap();
    let imported = service
        .import_asset_file(&source_path, AssetImportMode::Managed, &now())
        .unwrap();
    let analysis = build_analysis(
        &service,
        &imported.asset.asset_id,
        &imported.asset.content_hash,
        VisualAnalysisKind::Understand,
        1,
    );
    let output = VisualModelOutput {
        visible_text: "VISIBLE".to_owned(),
        has_readable_text: true,
        text_regions: vec!["VISIBLE".to_owned()],
        visual_description: "描述".to_owned(),
        elements: Vec::new(),
        interpretations: vec!["解释".to_owned()],
        unknowns: vec!["未知".to_owned()],
        unreadable_regions: Vec::new(),
        answer: Some("回答".to_owned()),
    };
    let first = build_visual_rows(&imported.asset, &analysis, &output, &now(), 10).unwrap();
    let second = build_visual_rows(&imported.asset, &analysis, &output, &now(), 10).unwrap();
    assert!(!first.0.is_empty());
    assert_eq!(first.0[0].chunk_id, second.0[0].chunk_id);
    assert_eq!(first.0[0].origin.as_str(), "model_description");
    assert!(first.0[0].text.contains("模型解释"));
    assert_eq!(first.0[0].chunk_index, 10);
}
