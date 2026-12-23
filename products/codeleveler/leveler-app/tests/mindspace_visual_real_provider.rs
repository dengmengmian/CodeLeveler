//! Real-provider R4.1 model-native vision/OCR acceptance (ignored by default;
//! spends DeepSeek tokens and requires network).
//!
//! Run:
//! `cargo test -p leveler-app --test mindspace_visual_real_provider -- --ignored --nocapture --test-threads=1`
//! The API key is resolved through the production `api_key_env` path and is
//! never printed.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use leveler_app::Application;
use leveler_app::mindspace_visual;
use leveler_mindspace::{
    AssetImportMode, MindSpaceConfig, MindSpaceService, SpaceKind, init_space,
};
use leveler_project::Layout;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/dev/mindspace-r4-1/fixtures")
        .join(name)
}

fn write_config(home: &Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "zh"
default_model = "deepseek/deepseek-flash"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
protocol = "openai_chat"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 65536
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
vision = true
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
pricing = { input_usd_per_mtok = 0.1389, output_usd_per_mtok = 0.2778 }
"#,
    )
    .unwrap();
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r41-real-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: spends DeepSeek tokens and requires network"]
async fn real_provider_vision_ocr_image_and_scanned_pdf() {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
        "DEEPSEEK_API_KEY is not set; real-provider visual gate is UNVERIFIED"
    );
    let home = tempfile::tempdir().unwrap();
    let root = fixture_root();
    write_config(home.path());
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    std::fs::create_dir_all(root.path().join("configs")).unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Real R4.1", SpaceKind::Personal).unwrap();
    let layout = Layout::from_parts(
        root.path().to_path_buf(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    let now = leveler_mindspace::model::now_utc_rfc3339();

    // 1. Real image OCR on a rendered page containing Chinese + ASCII tokens.
    let image_source = root.path().join("source/text-zh-p1.png");
    std::fs::create_dir_all(image_source.parent().unwrap()).unwrap();
    std::fs::copy(fixture("text-zh-p1.png"), &image_source).unwrap();
    let image = service
        .import_asset_file(&image_source, AssetImportMode::Managed, &now)
        .unwrap()
        .asset;
    println!("REAL_R41_IMAGE_ASSET={}", image.asset_id);
    let started = Instant::now();
    let plan = mindspace_visual::plan_explicit(
        app.as_ref(),
        ms_config.clone(),
        Some(space.space_id.clone()),
        mindspace_visual::VisualRequestInput {
            asset_id: image.asset_id.clone(),
            expected_content_hash: image.content_hash.clone(),
            kind: "ocr".to_owned(),
            pages: None,
            page_range: None,
            all_pages: false,
            model: Some("deepseek/deepseek-flash".to_owned()),
            question: None,
            consent: true,
            reanalyze: false,
            allow_unknown_remote_retry: false,
            operation_id: Some("real-r41-image-ocr".to_owned()),
        },
    );
    assert!(plan.result.ok, "image OCR plan failed: {:?}", plan.result);
    let task_id = plan.task_id.expect("task id");
    mindspace_visual::run_explicit(
        app.as_ref(),
        ms_config.clone(),
        Some(space.space_id.clone()),
        task_id,
    )
    .await
    .unwrap();
    let analyses = mindspace_visual::show_explicit(
        ms_config.clone(),
        Some(space.space_id.clone()),
        &image.asset_id,
    )
    .unwrap();
    let ocr = analyses.last().expect("image analysis row");
    println!(
        "REAL_R41_IMAGE_OCR elapsed_ms={} status={} model_derived={} usage={:?} text={:?}",
        started.elapsed().as_millis(),
        ocr.status,
        ocr.model_derived,
        ocr.usage,
        ocr.result
    );
    assert_eq!(
        ocr.status, "completed",
        "image OCR failed: {:?}",
        ocr.error_message
    );
    assert!(ocr.model_derived);
    assert!(ocr.usage.requests >= 1);
    assert!(ocr.usage.total_tokens > 0);
    let text = ocr
        .result
        .as_ref()
        .map(|result| result.visible_text.clone())
        .unwrap_or_default();
    assert!(
        text.contains("ALPHA_R4_PDF") || text.contains("部署窗口") || text.contains("部署手册"),
        "real OCR did not recognize the known page text: {text:?}"
    );
    let hits = service.search_assets("ALPHA_R4_PDF", 10, 0).unwrap();
    if !hits.results.is_empty() {
        assert_eq!(hits.results[0].origin.as_deref(), Some("ocr"));
    }

    // 2. Real scanned PDF page OCR (rendered locally to PNG, no text layer).
    let scan_source = root.path().join("source/scan-zh-p1.pdf");
    std::fs::create_dir_all(scan_source.parent().unwrap()).unwrap();
    std::fs::copy(fixture("scan-zh-p1.pdf"), &scan_source).unwrap();
    let scan = service
        .import_asset_file(&scan_source, AssetImportMode::Managed, &now)
        .unwrap()
        .asset;
    assert_eq!(scan.parse_status.as_str(), "text_unavailable");
    assert_eq!(scan.asset_kind.as_str(), "pdf");
    println!("REAL_R41_SCAN_ASSET={}", scan.asset_id);
    let started = Instant::now();
    let plan = mindspace_visual::plan_explicit(
        app.as_ref(),
        ms_config.clone(),
        Some(space.space_id.clone()),
        mindspace_visual::VisualRequestInput {
            asset_id: scan.asset_id.clone(),
            expected_content_hash: scan.content_hash.clone(),
            kind: "ocr".to_owned(),
            pages: Some(vec![1]),
            page_range: None,
            all_pages: false,
            model: Some("deepseek/deepseek-flash".to_owned()),
            question: None,
            consent: true,
            reanalyze: false,
            allow_unknown_remote_retry: false,
            operation_id: Some("real-r41-scan-ocr".to_owned()),
        },
    );
    assert!(plan.result.ok, "scan OCR plan failed: {:?}", plan.result);
    let task_id = plan.task_id.expect("task id");
    mindspace_visual::run_explicit(
        app.as_ref(),
        ms_config.clone(),
        Some(space.space_id.clone()),
        task_id,
    )
    .await
    .unwrap();
    let analyses = mindspace_visual::show_explicit(
        ms_config.clone(),
        Some(space.space_id.clone()),
        &scan.asset_id,
    )
    .unwrap();
    let scan_ocr = analyses.last().expect("scan analysis row");
    println!(
        "REAL_R41_SCAN_OCR elapsed_ms={} status={} page={:?} usage={:?} text={:?}",
        started.elapsed().as_millis(),
        scan_ocr.status,
        scan_ocr.page_number,
        scan_ocr.usage,
        scan_ocr
            .result
            .as_ref()
            .map(|result| result.visible_text.clone())
    );
    assert_eq!(
        scan_ocr.status, "completed",
        "scan OCR failed: {:?}",
        scan_ocr.error_message
    );
    assert_eq!(scan_ocr.page_number, Some(1));
    assert!(scan_ocr.model_derived);
    let scan_text = scan_ocr
        .result
        .as_ref()
        .map(|result| result.visible_text.clone())
        .unwrap_or_default();
    assert!(
        scan_text.contains("ALPHA_R4_PDF")
            || scan_text.contains("部署窗口")
            || scan_text.contains("部署手册"),
        "real scanned PDF OCR did not recognize the known page text: {scan_text:?}"
    );
    let chunks = service
        .state()
        .list_asset_chunks(&space.space_id, &scan.asset_id)
        .unwrap();
    let ocr_chunk = chunks
        .iter()
        .find(|chunk| chunk.origin.as_str() == "ocr")
        .expect("scan OCR chunk");
    assert_eq!(ocr_chunk.page_number, Some(1));
    assert_eq!(ocr_chunk.locator["page"], 1);
    assert_eq!(ocr_chunk.locator["model_derived"], true);
    assert_eq!(ocr_chunk.locator["provider"], "deepseek");

    // 3. Real image understanding with a user question.
    let plan = mindspace_visual::plan_explicit(
        app.as_ref(),
        ms_config.clone(),
        Some(space.space_id.clone()),
        mindspace_visual::VisualRequestInput {
            asset_id: image.asset_id.clone(),
            expected_content_hash: image.content_hash.clone(),
            kind: "understand".to_owned(),
            pages: None,
            page_range: None,
            all_pages: false,
            model: Some("deepseek/deepseek-flash".to_owned()),
            question: Some("这张页面图片主要写了什么？".to_owned()),
            consent: true,
            reanalyze: false,
            allow_unknown_remote_retry: false,
            operation_id: Some("real-r41-image-understand".to_owned()),
        },
    );
    assert!(plan.result.ok, "understand plan failed: {:?}", plan.result);
    let task_id = plan.task_id.expect("task id");
    mindspace_visual::run_explicit(
        app.as_ref(),
        ms_config.clone(),
        Some(space.space_id.clone()),
        task_id,
    )
    .await
    .unwrap();
    let analyses = mindspace_visual::show_explicit(
        ms_config.clone(),
        Some(space.space_id.clone()),
        &image.asset_id,
    )
    .unwrap();
    let understand = analyses
        .iter()
        .find(|row| row.kind == "understand")
        .expect("understand analysis row");
    println!(
        "REAL_R41_UNDERSTAND status={} usage={:?} visible_text={:?} description={:?} answer={:?}",
        understand.status,
        understand.usage,
        understand
            .result
            .as_ref()
            .map(|result| result.visible_text.clone()),
        understand
            .result
            .as_ref()
            .map(|result| result.visual_description.clone()),
        understand
            .result
            .as_ref()
            .and_then(|result| result.answer.clone())
    );
    assert_eq!(
        understand.status, "completed",
        "understand failed: {:?}",
        understand.error_message
    );
    let result = understand.result.as_ref().expect("understand result");
    assert!(
        !result.visual_description.is_empty()
            || !result.visible_text.is_empty()
            || result.answer.is_some(),
        "real image understanding returned no content"
    );
    assert!(understand.usage.total_tokens > 0);
}
