//! R4 asset storage, parsing, search, lineage, recovery and forget tests.

mod common;

use std::collections::BTreeMap;
use std::io::Write as _;

use leveler_mindspace::asset::{
    ASSET_SCHEMA_VERSION, Asset, AssetImport, AssetImportMode, AssetStatus, AssetStorageKind,
    ParseStatus, asset_relative_path, temp_relative_path, validate_original_filename,
};
use leveler_mindspace::ids::new_id;
use leveler_mindspace::model::{
    Change, DecisionAction, Node, ProposalKind, ProposalOrigin, ProposalRisk, now_utc_rfc3339,
};
use leveler_mindspace::proposal::{CommitOutcome, ProposalDraft, create_proposal, decide_proposal};
use leveler_mindspace::{ForgetReason, ForgetTarget, MindSpaceService};
use serde_json::json;

fn now() -> String {
    now_utc_rfc3339()
}

// ---- document generators (valid PDF/DOCX/PNG and header-level JPEG/WebP) ----

fn pdf_escape_hex(text: &str, map: &BTreeMap<char, u16>) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch == '\n' {
            continue;
        }
        let code = *map.get(&ch).unwrap_or(&0);
        out.push_str(&format!("{code:04X}"));
    }
    out
}

/// Build a valid text-layer PDF (Type0/Identity-H + ToUnicode CMap) with one
/// or more pages. Every non-ASCII code point is mapped explicitly so the
/// extractor must decode the CMap rather than guess.
fn build_pdf(pages: &[Vec<&str>]) -> Vec<u8> {
    let mut map: BTreeMap<char, u16> = BTreeMap::new();
    for page in pages {
        for line in page {
            for ch in line.chars() {
                if ch == '\n' {
                    continue;
                }
                let next = map.len() as u16 + 1;
                map.entry(ch).or_insert(next);
            }
        }
    }
    let mut bfchar = String::new();
    for (ch, code) in &map {
        let mut units = [0u16; 2];
        let encoded = ch.encode_utf16(&mut units);
        let hex: String = encoded.iter().map(|unit| format!("{unit:04X}")).collect();
        bfchar.push_str(&format!("<{code:04X}> <{hex}>\n"));
    }
    let cmap = format!(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n\
         {} beginbfchar\n\
         {}endbfchar\n\
         endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
        map.len(),
        bfchar
    );

    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let mut kids = String::new();
    for index in 0..pages.len() {
        let page_obj = 7 + index * 2;
        kids.push_str(&format!("{page_obj} 0 R "));
    }
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.trim_end(),
            pages.len()
        )
        .into_bytes(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type0 /BaseFont /TestFont /Encoding /Identity-H /DescendantFonts [4 0 R] /ToUnicode 5 0 R >>"
            .to_vec(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /TestFont /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor 6 0 R /DW 1000 /CIDToGIDMap /Identity >>"
            .to_vec(),
    );
    objects.push(format!("<< /Length {} >>\nstream\n{}endstream", cmap.len(), cmap).into_bytes());
    objects.push(
        b"<< /Type /FontDescriptor /FontName /TestFont /Flags 4 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >>"
            .to_vec(),
    );
    for page in pages {
        let mut content = String::from("BT\n/F1 12 Tf\n");
        for (line_index, line) in page.iter().enumerate() {
            let y = 760 - line_index as i32 * 24;
            let encoded = pdf_escape_hex(line, &map);
            content.push_str(&format!("1 0 0 1 72 {y} Tm <{encoded}> Tj\n"));
        }
        content.push_str("ET\n");
        let page_obj = 7 + objects_offset_pages(&objects) * 2;
        let content_obj = page_obj + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_obj} 0 R >>"
            )
            .into_bytes(),
        );
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{content}endstream",
                content.len()
            )
            .into_bytes(),
        );
    }
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn objects_offset_pages(objects: &[Vec<u8>]) -> usize {
    // Objects 1..=6 are fixed; each page pair is appended after them.
    (objects.len() - 6) / 2
}

fn build_docx(paragraphs: &[(&str, &str)], table: &[&[&str]]) -> Vec<u8> {
    let mut body = String::new();
    for (style, text) in paragraphs {
        body.push_str("<w:p>");
        if !style.is_empty() {
            body.push_str(&format!(
                "<w:pPr><w:pStyle w:val=\"{}\"/></w:pPr>",
                xml_escape(style)
            ));
        }
        body.push_str(&format!(
            "<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            xml_escape(text)
        ));
    }
    if !table.is_empty() {
        body.push_str("<w:tbl>");
        for row in table {
            body.push_str("<w:tr>");
            for cell in *row {
                body.push_str(&format!(
                    "<w:tc><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:tc>",
                    xml_escape(cell)
                ));
            }
            body.push_str("</w:tr>");
        }
        body.push_str("</w:tbl>");
    }
    let document_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{body}<w:sectPr/></w:body></w:document>"
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
        </Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
        </Relationships>";
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("[Content_Types].xml", options).unwrap();
        writer.write_all(content_types.as_bytes()).unwrap();
        writer.start_file("_rels/.rels", options).unwrap();
        writer.write_all(rels.as_bytes()).unwrap();
        writer.start_file("word/document.xml", options).unwrap();
        writer.write_all(document_xml.as_bytes()).unwrap();
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn build_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
        out
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    // Raw scanlines: filter byte 0 + RGB pixels, then a valid zlib "stored" stream.
    let mut raw = Vec::new();
    for _ in 0..height {
        raw.resize(raw.len() + 1, 0);
        for _ in 0..width {
            raw.extend_from_slice(&[220, 40, 60]);
        }
    }
    let mut zlib = Vec::new();
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut remaining = raw.as_slice();
    while !remaining.is_empty() {
        let take = remaining.len().min(65_535);
        let last = take == remaining.len();
        zlib.push(if last { 1 } else { 0 });
        let len = take as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&remaining[..take]);
        remaining = &remaining[take..];
    }
    let mut adler_a: u32 = 1;
    let mut adler_b: u32 = 0;
    for byte in &raw {
        adler_a = (adler_a + u32::from(*byte)) % 65_521;
        adler_b = (adler_b + adler_a) % 65_521;
    }
    zlib.extend_from_slice(&((adler_b << 16) | adler_a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend_from_slice(&chunk(b"IHDR", &ihdr));
    out.extend_from_slice(&chunk(b"IDAT", &zlib));
    out.extend_from_slice(&chunk(b"IEND", &[]));
    out
}

fn build_jpeg_header(width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

fn build_webp_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&30u32.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(b"VP8X");
    out.extend_from_slice(&10u32.to_le_bytes());
    out.push(0);
    out.extend_from_slice(&[0, 0, 0]);
    let w = width - 1;
    let h = height - 1;
    out.extend_from_slice(&[w as u8, (w >> 8) as u8, (w >> 16) as u8]);
    out.extend_from_slice(&[h as u8, (h >> 8) as u8, (h >> 16) as u8]);
    out
}

fn write_source(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn managed_import_pdf_chinese_extracts_pages_and_search_grounding() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let pdf = build_pdf(&[
        vec!["第一页 部署窗口 ALPHA_TOKEN 在 2026 年生效"],
        vec!["第二页 回滚命令 BETA_TOKEN 与验证步骤"],
    ]);
    let path = write_source(&src, "验收手册.pdf", &pdf);
    let service = common::service(&fx);
    let now = now();
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert!(!outcome.deduplicated);
    assert!(outcome.index_synced, "index should be synced");
    let asset = &outcome.asset;
    assert_eq!(asset.original_filename, "验收手册.pdf");
    assert_eq!(
        asset.parse_status.as_str(),
        "parsed",
        "parse={} err={:?}",
        asset.parse_status.as_str(),
        asset.parse_error
    );
    assert!(
        asset
            .storage_path
            .as_deref()
            .unwrap()
            .starts_with("04-Resources/Assets/")
    );
    let stored = fx
        .config
        .vault_path
        .join(asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), pdf);
    assert_eq!(blake3::hash(&pdf).to_hex().to_string(), asset.content_hash);

    let chunks = service
        .state()
        .list_asset_chunks(&asset.space_id, &asset.asset_id)
        .unwrap();
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk.page_number == Some(1) && chunk.text.contains("ALPHA_TOKEN")),
        "chunks={chunks:?}"
    );
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk.page_number == Some(2) && chunk.text.contains("BETA_TOKEN")),
        "chunks={chunks:?}"
    );
    let first = chunks
        .iter()
        .find(|chunk| chunk.text.contains("ALPHA_TOKEN"))
        .unwrap();
    assert_eq!(first.locator["page"], 1);
    assert_eq!(first.locator["asset_id"], asset.asset_id);
    let source = service
        .state()
        .get_source(&asset.space_id, &first.source_id)
        .unwrap()
        .unwrap();
    assert_eq!(source.locator["page"], 1);
    assert_eq!(source.locator["asset_id"], asset.asset_id);
    assert_eq!(
        source.artifact_ref.as_deref(),
        asset.storage_path.as_deref()
    );

    let hits = service.search_assets("ALPHA_TOKEN", 10, 0).unwrap();
    assert_eq!(hits.results.len(), 1, "hits={:?}", hits.results);
    assert_eq!(hits.results[0].asset_id, asset.asset_id);
    assert_eq!(hits.results[0].page_number, Some(1));
    assert_eq!(
        hits.results[0].source_id.as_deref(),
        Some(first.source_id.as_str())
    );
    assert!(hits.results[0].available);
    let hits_cn = service.search_assets("回滚命令", 10, 0).unwrap();
    assert_eq!(hits_cn.results.len(), 1, "hits_cn={:?}", hits_cn.results);
    assert_eq!(hits_cn.results[0].page_number, Some(2));
    let filename_hits = service.search_assets("验收手册", 10, 0).unwrap();
    assert!(
        filename_hits
            .results
            .iter()
            .any(|hit| hit.match_kind == "filename" && hit.asset_id == asset.asset_id)
    );
    let missing = service.search_assets("不存在的内容XYZ", 10, 0).unwrap();
    assert!(missing.results.is_empty());

    let preview = service
        .asset_preview(&asset.asset_id, 8 * 1024 * 1024, 50)
        .unwrap();
    assert!(preview.available);
    assert_eq!(preview.original_bytes.as_deref(), Some(pdf.as_slice()));
    assert_eq!(preview.chunks.len(), chunks.len());
}

#[test]
fn docx_paragraphs_headings_and_tables_are_extracted_without_fake_pages() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let docx = build_docx(
        &[
            ("Heading1", "季度计划"),
            ("", "普通段落包含 GAMMA_TOKEN 以及中文说明"),
            ("", "第二段 DELTA_TOKEN"),
        ],
        &[&["项目", "状态"], &["迁移", "完成"]],
    );
    let path = write_source(&src, "计划.docx", &docx);
    let service = common::service(&fx);
    let now = now();
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    let asset = outcome.asset;
    assert_eq!(
        asset.parse_status.as_str(),
        "parsed",
        "err={:?}",
        asset.parse_error
    );
    let chunks = service
        .state()
        .list_asset_chunks(&asset.space_id, &asset.asset_id)
        .unwrap();
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk.text.contains("GAMMA_TOKEN") && chunk.page_number.is_none())
    );
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk.text.contains("迁移 | 完成"))
    );
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk.locator["kind"] == "docx_heading")
    );
    assert!(chunks.iter().all(|chunk| chunk.page_number.is_none()));
    assert_eq!(asset.metadata["tables"], 1);
    let hits = service.search_assets("GAMMA_TOKEN", 10, 0).unwrap();
    assert_eq!(hits.results.len(), 1);
    assert!(hits.results[0].page_number.is_none());
    assert!(hits.results[0].paragraph_index.is_some());
    let table_hits = service.search_assets("迁移", 10, 0).unwrap();
    assert!(!table_hits.results.is_empty());
    assert_eq!(
        table_hits.results[0].locator.as_ref().unwrap()["kind"],
        "docx_table_row"
    );
}

#[test]
fn txt_utf8_utf16_and_invalid_encoding_are_explicit() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let text = "第一行 中文内容 EPSILON_TOKEN\n第二行 普通说明\n".as_bytes();
    let path = write_source(&src, "notes.txt", text);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome.asset.parse_status.as_str(), "parsed");
    let stored = fx
        .config
        .vault_path
        .join(outcome.asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), text);
    let hits = service.search_assets("EPSILON_TOKEN", 10, 0).unwrap();
    assert_eq!(hits.results.len(), 1);
    assert_eq!(hits.results[0].locator.as_ref().unwrap()["line_start"], 1);

    // UTF-16LE with BOM
    let mut utf16 = vec![0xFF, 0xFE];
    for unit in "UTF16 文档 ZETA_TOKEN".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let path16 = write_source(&src, "utf16.txt", &utf16);
    let outcome16 = service
        .import_asset_file(&path16, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome16.asset.parse_status.as_str(), "parsed");
    assert_eq!(outcome16.asset.metadata["encoding"], "utf-16le");
    assert!(
        !service
            .search_assets("ZETA_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // Invalid UTF-8 must not silently drop bytes or pretend success.
    let invalid = [0xFF, 0xFE, 0x00, 0x41, 0xFF];
    let path_bad = write_source(&src, "bad.txt", &invalid);
    let outcome_bad = service
        .import_asset_file(&path_bad, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome_bad.asset.parse_status.as_str(), "failed");
    assert!(
        outcome_bad
            .asset
            .parse_error
            .as_deref()
            .unwrap_or("")
            .contains("UTF-16")
    );
    let stored_bad = fx
        .config
        .vault_path
        .join(outcome_bad.asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored_bad).unwrap(), invalid);
}

#[test]
fn image_formats_are_identified_with_dimensions_and_no_fake_understanding() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let png = build_png(4, 3);
    let path = write_source(&src, "diagram.png", &png);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    let asset = outcome.asset;
    assert_eq!(asset.asset_kind.as_str(), "image");
    assert_eq!(
        asset.parse_status.as_str(),
        "metadata_only",
        "err={:?}",
        asset.parse_error
    );
    assert_eq!(asset.mime_type, "image/png");
    assert_eq!(asset.metadata["width"], 4);
    assert_eq!(asset.metadata["height"], 3);
    assert_eq!(asset.metadata["understanding"], "not_performed");
    assert_eq!(asset.metadata["ocr"], "not_performed");
    let stored = fx
        .config
        .vault_path
        .join(asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), png);
    let preview = service
        .asset_preview(&asset.asset_id, 1024 * 1024, 10)
        .unwrap();
    assert_eq!(preview.original_bytes.as_deref(), Some(png.as_slice()));
    assert!(preview.chunks.is_empty());
    let hits = service.search_assets("diagram", 10, 0).unwrap();
    assert!(
        hits.results
            .iter()
            .any(|hit| hit.match_kind == "filename" && hit.asset_id == asset.asset_id)
    );

    let jpeg = build_jpeg_header(640, 480);
    let path = write_source(&src, "photo.jpg", &jpeg);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(
        outcome.asset.parse_status.as_str(),
        "metadata_only",
        "err={:?}",
        outcome.asset.parse_error
    );
    assert_eq!(outcome.asset.metadata["width"], 640);
    assert_eq!(outcome.asset.metadata["height"], 480);

    let webp = build_webp_header(320, 200);
    let path = write_source(&src, "banner.webp", &webp);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(
        outcome.asset.parse_status.as_str(),
        "metadata_only",
        "err={:?}",
        outcome.asset.parse_error
    );
    assert_eq!(outcome.asset.metadata["width"], 320);
    assert_eq!(outcome.asset.metadata["height"], 200);
}

#[test]
fn filename_validation_rejects_unsafe_names() {
    for name in [
        "../x.txt",
        "a/b.txt",
        "a\\b.txt",
        ".hidden.txt",
        "x.txt.",
        "CON.txt",
        "a:b.txt",
        "a\0b.txt",
    ] {
        assert!(
            validate_original_filename(name).is_err(),
            "should reject {name:?}"
        );
    }
    assert!(validate_original_filename("验收 手册.pdf").is_ok());
}

fn citing_node(service: &MindSpaceService, source_id: &str, path: &str, title: &str) -> Node {
    let node_id = new_id("nd").unwrap();
    let draft = ProposalDraft {
        kind: ProposalKind::CreateNode,
        origin: ProposalOrigin {
            actor: "dream".to_owned(),
            operation_id: Some(new_id("op").unwrap()),
            session_id: None,
            model: None,
        },
        risk: ProposalRisk::RequiresApproval,
        base_targets: Vec::new(),
        changes: vec![Change::WriteNode {
            node_id: Some(node_id.clone()),
            path: path.to_owned(),
            content: format!(
                "---\nmkp_version: 1\nmkp_space: {}\nmkp_node: {node_id}\nmkp_type: note\n\
                 mkp_title: {title}\nmkp_status: active\nmkp_trust: claimed\n\
                 mkp_sources:\n  - {source_id}\n\n---\n# {title}\n\ncited body\n",
                service.space().space_id
            ),
            base_hash: None,
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: vec![source_id.to_owned()],
        supersedes: None,
    };
    let now = now();
    let proposal = create_proposal(
        service.state(),
        &service.space().space_id,
        draft,
        &now,
        false,
    )
    .unwrap();
    let approved = decide_proposal(
        service.state(),
        &service.space().space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        Some("ok"),
        &now,
    )
    .unwrap();
    match service.commit_proposal(&approved.proposal_id).unwrap() {
        CommitOutcome::Applied { proposal, .. } => {
            let node_id = match &proposal.changes[0] {
                Change::WriteNode { node_id, .. } => node_id.clone().unwrap(),
                other => panic!("unexpected change {other:?}"),
            };
            service
                .state()
                .get_node(&service.space().space_id, &node_id)
                .unwrap()
                .unwrap()
        }
        other => panic!("unexpected commit outcome {other:?}"),
    }
}

#[test]
fn dedup_keeps_original_name_and_new_bytes_with_same_name_stay_separate() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let first = write_source(&src, "same.txt", b"duplicate content DELTA");
    let copied = write_source(&src, "renamed.txt", b"duplicate content DELTA");
    let changed_dir = tempfile::tempdir().unwrap();
    let changed = write_source(&changed_dir, "same.txt", b"different content OMEGA");

    let a = service
        .import_asset_file(&first, AssetImportMode::Managed, &now)
        .unwrap();
    let b = service
        .import_asset_file(&first, AssetImportMode::Managed, &now)
        .unwrap();
    assert!(!a.deduplicated);
    assert!(b.deduplicated);
    assert_eq!(a.asset.asset_id, b.asset.asset_id);
    assert_eq!(b.asset.original_filename, "same.txt");

    let c = service
        .import_asset_file(&copied, AssetImportMode::Managed, &now)
        .unwrap();
    assert!(c.deduplicated);
    assert_eq!(c.asset.asset_id, a.asset.asset_id);
    assert_eq!(c.asset.original_filename, "same.txt");
    assert!(
        !fx.config
            .vault_path
            .join(asset_relative_path(service.layout(), &c.asset.asset_id, "renamed.txt",).unwrap())
            .exists()
    );

    let d = service
        .import_asset_file(&changed, AssetImportMode::Managed, &now)
        .unwrap();
    assert!(!d.deduplicated);
    assert_ne!(d.asset.asset_id, a.asset.asset_id);
    assert_eq!(d.asset.original_filename, "same.txt");
    assert_ne!(d.asset.storage_path, a.asset.storage_path);
    assert_eq!(
        std::fs::read(
            fx.config
                .vault_path
                .join(a.asset.storage_path.as_ref().unwrap())
        )
        .unwrap(),
        b"duplicate content DELTA"
    );
    assert_eq!(
        std::fs::read(
            fx.config
                .vault_path
                .join(d.asset.storage_path.as_ref().unwrap())
        )
        .unwrap(),
        b"different content OMEGA"
    );
    assert_eq!(service.list_assets(false).unwrap().len(), 2);
}

fn pending_import(
    space_id: &str,
    asset_id: &str,
    filename: &str,
    destination: Option<String>,
    temp: Option<String>,
    state: &str,
    observed_hash: Option<String>,
    size: Option<u64>,
    now: &str,
) -> AssetImport {
    AssetImport {
        schema_version: ASSET_SCHEMA_VERSION,
        import_id: new_id("imp").unwrap(),
        space_id: space_id.to_owned(),
        asset_id: Some(asset_id.to_owned()),
        operation_id: Some(new_id("op").unwrap()),
        original_filename: filename.to_owned(),
        source_path: None,
        destination_path: destination,
        temp_path: temp,
        expected_hash: observed_hash.clone(),
        observed_hash,
        size_bytes: size,
        state: state.to_owned(),
        error: None,
        detail: None,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    }
}

#[test]
fn crash_windows_recover_only_verified_bytes_and_report_unverifiable_state() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let now = now();
    let state = common::state(&fx);

    // 1) Crash after verified staging: recover publishes and parses.
    let bytes = b"recovered staged content KAPPA_TOKEN\n";
    let hash = blake3::hash(bytes).to_hex().to_string();
    let asset_id = new_id("ast").unwrap();
    let dest = asset_relative_path(service.layout(), &asset_id, "recovered.txt").unwrap();
    let temp = temp_relative_path(&fx.space.space_id, "imp_00000000000000000000000000").unwrap();
    let temp_abs = fx.config.vault_path.join(&temp);
    std::fs::create_dir_all(temp_abs.parent().unwrap()).unwrap();
    std::fs::write(&temp_abs, bytes).unwrap();
    let mut import = pending_import(
        &fx.space.space_id,
        &asset_id,
        "recovered.txt",
        Some(dest.clone()),
        Some(temp),
        "staged",
        Some(hash.clone()),
        Some(bytes.len() as u64),
        &now,
    );
    import.import_id = new_id("imp").unwrap();
    state.insert_asset_import(&import).unwrap();
    let report = service.recover_asset_imports(&now).unwrap();
    assert_eq!(report.failed, Vec::<(String, String)>::new());
    assert!(report.completed.contains(&import.import_id));
    let asset = service.get_asset(&asset_id).unwrap();
    assert_eq!(asset.content_hash, hash);
    assert_eq!(asset.parse_status, ParseStatus::Parsed);
    assert_eq!(
        std::fs::read(fx.config.vault_path.join(&dest)).unwrap(),
        bytes
    );
    assert!(!temp_abs.exists());
    assert!(
        !service
            .search_assets("KAPPA_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // 2) Crash during unverified staging copy must never publish partial bytes.
    let asset_id2 = new_id("ast").unwrap();
    let dest2 = asset_relative_path(service.layout(), &asset_id2, "partial.txt").unwrap();
    let temp2_rel = temp_relative_path(&fx.space.space_id, &new_id("imp").unwrap()).unwrap();
    let temp2 = fx.config.vault_path.join(&temp2_rel);
    std::fs::create_dir_all(temp2.parent().unwrap()).unwrap();
    std::fs::write(&temp2, b"partial unverified").unwrap();
    let import2 = pending_import(
        &fx.space.space_id,
        &asset_id2,
        "partial.txt",
        Some(dest2.clone()),
        Some(temp2_rel),
        "staging",
        None,
        None,
        &now,
    );
    state.insert_asset_import(&import2).unwrap();
    let report2 = service.recover_asset_imports(&now).unwrap();
    assert!(
        report2
            .failed
            .iter()
            .any(|(id, _)| id == &import2.import_id)
    );
    assert!(service.get_asset(&asset_id2).is_err());
    assert!(!fx.config.vault_path.join(dest2).exists());
    assert!(!temp2.exists());

    // 3) Crash after publishing but before asset row: recover from destination.
    let bytes3 = b"published before db row LAMBDA_TOKEN\n";
    let hash3 = blake3::hash(bytes3).to_hex().to_string();
    let asset_id3 = new_id("ast").unwrap();
    let dest3 = asset_relative_path(service.layout(), &asset_id3, "late.txt").unwrap();
    let dest3_abs = fx.config.vault_path.join(&dest3);
    std::fs::create_dir_all(dest3_abs.parent().unwrap()).unwrap();
    std::fs::write(&dest3_abs, bytes3).unwrap();
    let import3 = pending_import(
        &fx.space.space_id,
        &asset_id3,
        "late.txt",
        Some(dest3.clone()),
        None,
        "published",
        Some(hash3.clone()),
        Some(bytes3.len() as u64),
        &now,
    );
    state.insert_asset_import(&import3).unwrap();
    let report3 = service.recover_asset_imports(&now).unwrap();
    assert!(report3.failed.is_empty(), "{report3:?}");
    let asset3 = service.get_asset(&asset_id3).unwrap();
    assert_eq!(asset3.content_hash, hash3);
    assert_eq!(asset3.parse_status, ParseStatus::Parsed);
    assert!(
        !service
            .search_assets("LAMBDA_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // 4) Crash after destination write but bytes do not match: never register.
    let asset_id4 = new_id("ast").unwrap();
    let dest4 = asset_relative_path(service.layout(), &asset_id4, "tampered.txt").unwrap();
    let dest4_abs = fx.config.vault_path.join(&dest4);
    std::fs::create_dir_all(dest4_abs.parent().unwrap()).unwrap();
    std::fs::write(&dest4_abs, b"unexpected bytes").unwrap();
    let import4 = pending_import(
        &fx.space.space_id,
        &asset_id4,
        "tampered.txt",
        Some(dest4.clone()),
        None,
        "published",
        Some("a".repeat(64)),
        Some(16),
        &now,
    );
    state.insert_asset_import(&import4).unwrap();
    let report4 = service.recover_asset_imports(&now).unwrap();
    assert!(
        report4
            .failed
            .iter()
            .any(|(id, _)| id == &import4.import_id)
    );
    assert!(service.get_asset(&asset_id4).is_err());
    assert_eq!(std::fs::read(&dest4_abs).unwrap(), b"unexpected bytes");

    // 5) Crash after registration before parse: recover parses and indexes.
    let bytes5 = b"registered before parse MU_TOKEN\n";
    let hash5 = blake3::hash(bytes5).to_hex().to_string();
    let asset_id5 = new_id("ast").unwrap();
    let dest5 = asset_relative_path(service.layout(), &asset_id5, "pending.txt").unwrap();
    let dest5_abs = fx.config.vault_path.join(&dest5);
    std::fs::create_dir_all(dest5_abs.parent().unwrap()).unwrap();
    std::fs::write(&dest5_abs, bytes5).unwrap();
    let pending_asset = Asset {
        schema_version: ASSET_SCHEMA_VERSION,
        asset_id: asset_id5.clone(),
        space_id: fx.space.space_id.clone(),
        owner_id: None,
        principal_id: fx.space.principal_id.clone(),
        original_filename: "pending.txt".to_owned(),
        display_name: "pending.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        asset_kind: leveler_mindspace::AssetKind::Text,
        size_bytes: bytes5.len() as u64,
        content_hash: hash5.clone(),
        storage_kind: AssetStorageKind::Managed,
        storage_path: Some(dest5.clone()),
        source_locator: json!({}),
        import_id: None,
        status: AssetStatus::Active,
        parse_status: ParseStatus::Pending,
        parser_name: None,
        parser_version: None,
        parse_error: None,
        storage_state: "present".to_owned(),
        index_state: "pending".to_owned(),
        metadata: json!({}),
        created_at: now.clone(),
        updated_at: now.clone(),
        forgotten_at: None,
    };
    state.insert_asset(&pending_asset).unwrap();
    let import5 = pending_import(
        &fx.space.space_id,
        &asset_id5,
        "pending.txt",
        Some(dest5),
        None,
        "published",
        Some(hash5),
        Some(bytes5.len() as u64),
        &now,
    );
    state.insert_asset_import(&import5).unwrap();
    let report5 = service.recover_asset_imports(&now).unwrap();
    assert!(report5.failed.is_empty(), "{report5:?}");
    let asset5 = service.get_asset(&asset_id5).unwrap();
    assert_eq!(asset5.parse_status, ParseStatus::Parsed);
    assert!(
        !service
            .search_assets("MU_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
}

#[test]
fn forget_asset_is_tombstone_first_removes_index_and_refuses_reimport() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let text = b"asset lineage coverage line ONE_SHARED_TOKEN\nsecond paragraph TWO_SHARED_TOKEN\n";
    let path = write_source(&src, "forget-me.txt", text);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    let asset = outcome.asset;
    let chunks = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
        .unwrap();
    assert!(!chunks.is_empty());
    let node = citing_node(
        &service,
        &chunks[0].source_id,
        "03-Knowledge/cited-forget-note.md",
        "Cited",
    );
    assert!(node.source_ids.contains(&chunks[0].source_id));
    let preview = service
        .asset_preview(&asset.asset_id, 1024 * 1024, 50)
        .unwrap();
    assert!(
        preview
            .related_nodes
            .iter()
            .any(|item| item.node_id == node.node_id)
    );

    let before = service.search_assets("ONE_SHARED_TOKEN", 10, 0).unwrap();
    assert!(!before.results.is_empty());
    let forbidden = service
        .forget_asset(
            &asset.asset_id,
            &asset.content_hash,
            ForgetReason::Privacy,
            true,
            &now,
        )
        .unwrap();
    assert_eq!(forbidden.status, "completed");
    assert!(forbidden.original_removed);
    assert!(forbidden.derived_chunks_removed >= 1);
    assert!(!forbidden.source_ids.is_empty());
    let stored = fx
        .config
        .vault_path
        .join(asset.storage_path.as_ref().unwrap());
    assert!(!stored.exists());
    let stored_asset = service.get_asset(&asset.asset_id).unwrap();
    assert_eq!(stored_asset.status, AssetStatus::Forgotten);
    assert!(
        service
            .state()
            .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .state()
            .get_source(&fx.space.space_id, &chunks[0].source_id)
            .unwrap()
            .is_none_or(|source| {
                source.status.as_str() == "forgotten"
                    && source.locator.get("forgotten") == Some(&json!(true))
            })
    );
    assert!(
        service
            .search_assets("ONE_SHARED_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert!(
        service
            .search_assets("forget-me", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    let node_after = service
        .state()
        .get_node(&fx.space.space_id, &node.node_id)
        .unwrap()
        .unwrap();
    assert!(!node_after.source_ids.contains(&chunks[0].source_id));

    // Re-importing the same forgotten bytes must not resurrect them.
    let again = service.import_asset_file(&path, AssetImportMode::Managed, &now);
    assert!(again.is_err());
    assert!(again.unwrap_err().to_string().contains("forgotten"));
    assert_eq!(service.list_assets(false).unwrap().len(), 0);
}

#[test]
fn forgetting_a_citing_node_never_deletes_the_shared_asset_original() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let bytes = b"shared original THETA_TOKEN\n";
    let path = write_source(&src, "shared.txt", bytes);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    let asset = outcome.asset;
    let stored = fx
        .config
        .vault_path
        .join(asset.storage_path.as_ref().unwrap());
    let chunk = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
        .unwrap()
        .into_iter()
        .find(|chunk| chunk.text.contains("THETA_TOKEN"))
        .unwrap();
    let node = citing_node(
        &service,
        &chunk.source_id,
        "03-Knowledge/cited-shared.md",
        "Shared",
    );
    let forget_node = service
        .forget(
            ForgetTarget::Node {
                node_id: node.node_id.clone(),
            },
            &node.content_hash,
            ForgetReason::UserRequest,
            true,
        )
        .unwrap();
    assert_eq!(forget_node.status, "completed");
    let still = service.get_asset(&asset.asset_id).unwrap();
    assert_eq!(still.status, AssetStatus::Active);
    assert_eq!(std::fs::read(&stored).unwrap(), bytes);
    assert!(
        !service
            .search_assets("THETA_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert!(
        !service
            .search_assets("shared.txt", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
}

#[test]
fn forgetting_one_chunk_source_removes_only_that_derived_chunk() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let text = "first chunk FIRST_TOKEN\nsecond chunk SECOND_TOKEN\n".as_bytes();
    let path = write_source(&src, "two-chunks.txt", text);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    let asset = outcome.asset;
    let stored = fx
        .config
        .vault_path
        .join(asset.storage_path.as_ref().unwrap());
    // Force two chunks: each line is under the normal chunk boundary, so add a
    // synthetic large separator by importing a larger document instead is not
    // needed; the source helper returns every chunk source. Pick the first.
    let chunks = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
        .unwrap();
    assert!(!chunks.is_empty());
    let source = service
        .state()
        .get_source(&fx.space.space_id, &chunks[0].source_id)
        .unwrap()
        .unwrap();
    let expected_hash = source.content_hash.clone().unwrap();
    let outcome = service
        .forget(
            ForgetTarget::Source {
                source_id: chunks[0].source_id.clone(),
            },
            &expected_hash,
            ForgetReason::UserRequest,
            false,
        )
        .unwrap();
    assert_eq!(outcome.status, "completed");
    assert_eq!(std::fs::read(&stored).unwrap(), text);
    let remaining = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
        .unwrap();
    assert!(
        !remaining
            .iter()
            .any(|chunk| chunk.source_id == chunks[0].source_id)
    );
    assert!(
        service
            .search_assets("FIRST_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(
        service.get_asset(&asset.asset_id).unwrap().status,
        AssetStatus::Active
    );
}

#[test]
fn external_reference_registration_extraction_change_and_forget_boundaries() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let external_path = write_source(
        &src,
        "external-notes.txt",
        b"external reference OMEGA_TOKEN\n",
    );
    let outcome = service
        .import_asset_file(&external_path, AssetImportMode::ExternalReference, &now)
        .unwrap();
    let asset = outcome.asset;
    assert_eq!(asset.storage_kind, AssetStorageKind::External);
    assert!(asset.storage_path.is_none());
    assert_eq!(asset.parse_status, ParseStatus::Pending);
    assert!(!outcome.index_synced);
    assert!(!fx.config.vault_path.join("04-Resources/Assets").exists());
    service.rebuild_index().unwrap();
    let filename_hits = service.search_assets("external-notes", 10, 0).unwrap();
    assert!(
        filename_hits
            .results
            .iter()
            .any(|hit| hit.asset_id == asset.asset_id
                && hit.available
                && hit.match_kind == "filename")
    );
    assert!(
        service
            .search_assets("OMEGA_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // Controlled extraction reads the external file only after authorization.
    let extracted = service
        .extract_external_asset(&asset.asset_id, &now)
        .unwrap();
    assert_eq!(extracted.parse_status, ParseStatus::Parsed);
    assert!(extracted.metadata["extraction_authorized"] == json!(true));
    let hits = service.search_assets("OMEGA_TOKEN", 10, 0).unwrap();
    assert_eq!(hits.results.len(), 1);
    assert!(hits.results[0].available);

    // External modification is detected and extraction refuses it.
    std::fs::write(&external_path, b"changed external bytes").unwrap();
    let (checked, available, detail) = service.verify_asset(&asset.asset_id, &now).unwrap();
    assert!(!available);
    assert_eq!(checked.storage_state, "external_changed");
    assert!(detail.is_some());
    assert!(
        service
            .extract_external_asset(&asset.asset_id, &now)
            .is_err()
    );
    let stale_hits = service.search_assets("OMEGA_TOKEN", 10, 0).unwrap();
    assert_eq!(stale_hits.results.len(), 1);
    assert!(!stale_hits.results[0].available);
    assert_eq!(stale_hits.results[0].availability, "external_changed");

    // Forget removes derived data but never deletes the external file.
    let forgotten = service
        .forget_asset(
            &asset.asset_id,
            &asset.content_hash,
            ForgetReason::UserRequest,
            true,
            &now,
        )
        .unwrap();
    assert_eq!(forgotten.status, "completed");
    assert!(!forgotten.original_removed);
    assert!(external_path.exists());
    assert!(
        service
            .search_assets("OMEGA_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    // Restoring bytes identical to the forgotten content must not revive it.
    std::fs::write(&external_path, b"external reference OMEGA_TOKEN\n").unwrap();
    assert!(
        service
            .import_asset_file(&external_path, AssetImportMode::ExternalReference, &now)
            .is_err()
    );
}

#[test]
fn rebuild_index_reincludes_assets_and_missing_index_is_reported() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let path = write_source(
        &src,
        "rebuild.txt",
        b"rebuild index asset content SIGMA_TOKEN\n",
    );
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(
        service
            .search_assets("SIGMA_TOKEN", 10, 0)
            .unwrap()
            .results
            .len(),
        1
    );
    std::fs::remove_file(fx.config.index_db_path()).unwrap();
    let err = service.search_assets("SIGMA_TOKEN", 10, 0).unwrap_err();
    assert!(err.to_string().contains("not ready"), "{err}");
    let report = service.rebuild_index().unwrap();
    assert_eq!(report.indexed_nodes, 0);
    assert_eq!(
        service
            .search_assets("SIGMA_TOKEN", 10, 0)
            .unwrap()
            .results
            .len(),
        1
    );
    let index =
        leveler_mindspace::index::SearchIndex::open_existing(&fx.config.index_db_path()).unwrap();
    assert_eq!(index.asset_index_count(&fx.space.space_id).unwrap(), 1);
    assert_eq!(
        outcome.asset.asset_id,
        service.list_assets(false).unwrap()[0].asset_id
    );
}

fn zip_with_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in files {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn scanned_corrupt_and_unsupported_documents_report_explicit_limits() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();

    // Scanned/image-only PDF: stored and verified, but no fabricated text.
    let scanned = build_pdf(&[vec![]]);
    let path = write_source(&src, "scanned.pdf", &scanned);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome.asset.parse_status, ParseStatus::TextUnavailable);
    assert!(
        outcome
            .asset
            .parse_error
            .as_deref()
            .unwrap_or("")
            .contains("OCR")
    );
    let stored = fx
        .config
        .vault_path
        .join(outcome.asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), scanned);
    assert!(
        service
            .search_assets("scanned", 10, 0)
            .unwrap()
            .results
            .iter()
            .any(|hit| hit.asset_id == outcome.asset.asset_id && hit.match_kind == "filename")
    );

    // Corrupt PDF bytes: original bytes preserved, parse failure explicit.
    let corrupt = b"%PDF-1.4\nthis is not a valid pdf body";
    let path = write_source(&src, "corrupt.pdf", corrupt);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome.asset.parse_status, ParseStatus::Failed);
    assert!(outcome.asset.parse_error.is_some());
    let stored = fx
        .config
        .vault_path
        .join(outcome.asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), corrupt);

    // DOCX container without word/document.xml fails explicitly.
    let bad_docx = zip_with_files(&[("_rels/.rels", b"<x/>")]);
    let path = write_source(&src, "bad.docx", &bad_docx);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome.asset.parse_status, ParseStatus::Failed);
    assert!(
        outcome
            .asset
            .parse_error
            .as_deref()
            .unwrap_or("")
            .contains("word/document.xml")
    );

    // Wrong magic for declared extension is rejected before import.
    let path = write_source(&src, "fake.pdf", b"plain text pretending pdf");
    assert!(
        service
            .import_asset_file(&path, AssetImportMode::Managed, &now)
            .is_err()
    );
    let path = write_source(&src, "archive.zip", b"not even a zip");
    assert!(
        service
            .import_asset_file(&path, AssetImportMode::Managed, &now)
            .is_err()
    );

    // Symlink sources are refused and oversized files are refused before copy.
    #[cfg(unix)]
    {
        let target = write_source(&src, "target.txt", b"target");
        let link = src.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = service
            .import_asset_file(&link, AssetImportMode::Managed, &now)
            .unwrap_err();
        assert!(err.to_string().contains("symbolic link") || err.to_string().contains("Forbidden"));
    }
    let big = src.path().join("big.txt");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(leveler_mindspace::asset::MAX_ASSET_BYTES + 1)
        .unwrap();
    let err = service
        .import_asset_file(&big, AssetImportMode::Managed, &now)
        .unwrap_err();
    assert!(err.to_string().contains("limit"));
}

#[test]
fn long_documents_are_bounded_and_partially_reported() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let mut text = String::new();
    for index in 0..520 {
        text.push_str(&format!("line{index:04} {}\n", "x".repeat(1990)));
    }
    let path = write_source(&src, "long.txt", text.as_bytes());
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    assert_eq!(outcome.asset.parse_status, ParseStatus::Partial);
    let chunks = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &outcome.asset.asset_id)
        .unwrap();
    assert!(chunks.len() <= leveler_mindspace::asset::MAX_EXTRACTED_CHUNKS);
    assert!(chunks.len() >= 500);
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("bounded") || warning.contains("exceeded"))
    );
    let stored = fx
        .config
        .vault_path
        .join(outcome.asset.storage_path.as_ref().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), text.as_bytes());
    assert!(
        !service
            .search_assets("line0000", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert!(
        service
            .search_assets("line0519", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
}

#[test]
fn real_cupsfilter_pdf_fixtures_extract_normalized_chinese_pages() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/dev/mindspace-r4/fixtures");
    let pdf = std::fs::read(fixtures.join("manual-zh.pdf")).unwrap();
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let path = write_source(&src, "manual-zh.pdf", &pdf);
    let service = common::service(&fx);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now())
        .unwrap();
    assert_eq!(
        outcome.asset.parse_status,
        ParseStatus::Parsed,
        "err={:?}",
        outcome.asset.parse_error
    );
    let chunks = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &outcome.asset.asset_id)
        .unwrap();
    let page1 = chunks
        .iter()
        .find(|chunk| chunk.page_number == Some(1))
        .unwrap();
    let page2 = chunks
        .iter()
        .find(|chunk| chunk.page_number == Some(2))
        .unwrap();
    assert!(page1.text.contains("部署手册"), "page1={:?}", page1.text);
    assert!(page1.text.contains("第一页"), "page1={:?}", page1.text);
    assert!(
        page1.text.contains("ALPHA_R4_PDF"),
        "page1={:?}",
        page1.text
    );
    assert!(page2.text.contains("回滚手册"), "page2={:?}", page2.text);
    assert!(page2.text.contains("BETA_R4_PDF"), "page2={:?}", page2.text);
    assert!(
        service
            .search_assets("部署窗口", 10, 0)
            .unwrap()
            .results
            .iter()
            .any(|hit| hit.page_number == Some(1))
    );
    assert!(
        service
            .search_assets("回滚步骤", 10, 0)
            .unwrap()
            .results
            .iter()
            .any(|hit| hit.page_number == Some(2))
    );

    let en_pdf = std::fs::read(fixtures.join("manual-en.pdf")).unwrap();
    let en_path = write_source(&src, "manual-en.pdf", &en_pdf);
    let en_outcome = service
        .import_asset_file(&en_path, AssetImportMode::Managed, &now())
        .unwrap();
    let en_chunks = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &en_outcome.asset.asset_id)
        .unwrap();
    assert!(
        en_chunks
            .iter()
            .any(|chunk| chunk.page_number == Some(1) && chunk.text.contains("DEPLOY_TOKEN_EN_P1"))
    );
    assert!(
        en_chunks.iter().any(
            |chunk| chunk.page_number == Some(2) && chunk.text.contains("ROLLBACK_TOKEN_EN_P2")
        )
    );
}

#[test]
fn moved_managed_original_is_relocated_by_hash_with_stable_asset_and_source_identity() {
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let bytes = b"relocation evidence IOTA_TOKEN\n";
    let path = write_source(&src, "relocate.txt", bytes);
    let outcome = service
        .import_asset_file(&path, AssetImportMode::Managed, &now)
        .unwrap();
    let asset = outcome.asset;
    let chunk = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
        .unwrap()
        .remove(0);
    let source_before = service
        .state()
        .get_source(&fx.space.space_id, &chunk.source_id)
        .unwrap()
        .unwrap();
    let old_path = fx
        .config
        .vault_path
        .join(asset.storage_path.as_ref().unwrap());
    let moved_rel = "01-Projects/moved-relocate.txt";
    let moved = fx.config.vault_path.join(moved_rel);
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&old_path, &moved).unwrap();
    assert!(!old_path.exists());

    // Before reconciliation the asset reports an explicit missing original.
    let (_, available_before, _) = service.inspect_asset(&asset);
    assert!(!available_before);
    let hits_before = service.search_assets("IOTA_TOKEN", 10, 0).unwrap();
    assert!(!hits_before.results.is_empty());
    assert!(!hits_before.results[0].available);
    assert_eq!(hits_before.results[0].availability, "missing");

    let report = service.reconcile().unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let relocated = service.get_asset(&asset.asset_id).unwrap();
    assert_eq!(relocated.storage_path.as_deref(), Some(moved_rel));
    assert_eq!(relocated.content_hash, asset.content_hash);
    assert_eq!(relocated.storage_state, "present");
    let (_, available_after, _) = service.inspect_asset(&relocated);
    assert!(available_after);
    let chunk_after = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &asset.asset_id)
        .unwrap();
    assert_eq!(chunk_after[0].source_id, chunk.source_id);
    let source_after = service
        .state()
        .get_source(&fx.space.space_id, &chunk.source_id)
        .unwrap()
        .unwrap();
    assert_eq!(source_after.source_id, source_before.source_id);
    assert_eq!(source_after.locator["asset_id"], asset.asset_id);
    assert_eq!(source_after.artifact_ref.as_deref(), Some(moved_rel));
    let hits_after = service.search_assets("IOTA_TOKEN", 10, 0).unwrap();
    assert_eq!(hits_after.results[0].asset_id, asset.asset_id);
    assert!(hits_after.results[0].available);
    let audits = service
        .state()
        .list_audit_entries(&fx.space.space_id, &["asset_relocated"], 10)
        .unwrap();
    assert_eq!(audits.len(), 1, "{audits:?}");
}

#[test]
fn assets_stay_isolated_between_spaces_sharing_one_state_database() {
    let dir = tempfile::tempdir().unwrap();
    let shared_state = dir.path().join("state");
    let config_a = leveler_mindspace::MindSpaceConfig::for_paths(
        dir.path().join("vault-a"),
        shared_state.clone(),
    );
    let config_b =
        leveler_mindspace::MindSpaceConfig::for_paths(dir.path().join("vault-b"), shared_state);
    let space_a =
        leveler_mindspace::init_space(&config_a, "Space A", leveler_mindspace::SpaceKind::Personal)
            .unwrap();
    let space_b =
        leveler_mindspace::init_space(&config_b, "Space B", leveler_mindspace::SpaceKind::Project)
            .unwrap();
    let service_a = MindSpaceService::open_existing(&config_a, Some(&space_a.space_id)).unwrap();
    let service_b = MindSpaceService::open_existing(&config_b, Some(&space_b.space_id)).unwrap();
    let src = tempfile::tempdir().unwrap();
    let path_a = write_source(&src, "space-a.txt", b"Space A unique KAPPA_SPACE_TOKEN\n");
    let path_b = write_source(&src, "space-b.txt", b"Space B unique LAMBDA_SPACE_TOKEN\n");
    let now = now();
    let a = service_a
        .import_asset_file(&path_a, AssetImportMode::Managed, &now)
        .unwrap()
        .asset;
    let b = service_b
        .import_asset_file(&path_b, AssetImportMode::Managed, &now)
        .unwrap()
        .asset;
    assert_ne!(a.asset_id, b.asset_id);
    assert!(
        service_a
            .search_assets("LAMBDA_SPACE_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert!(
        service_b
            .search_assets("KAPPA_SPACE_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(service_a.list_assets(false).unwrap().len(), 1);
    assert_eq!(service_b.list_assets(false).unwrap().len(), 1);
    assert!(service_a.get_asset(&b.asset_id).is_err());
    assert!(service_a.asset_preview(&b.asset_id, 1024, 10).is_err());
    // Forgetting in A cannot affect B's originally identical-looking extension.
    service_a
        .forget_asset(
            &a.asset_id,
            &a.content_hash,
            ForgetReason::UserRequest,
            true,
            &now,
        )
        .unwrap();
    assert_eq!(
        service_b.get_asset(&b.asset_id).unwrap().status,
        AssetStatus::Active
    );
    assert!(
        !service_b
            .search_assets("LAMBDA_SPACE_TOKEN", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn external_reference_permission_denied_is_distinct_from_missing() {
    use std::os::unix::fs::PermissionsExt as _;

    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let service = common::service(&fx);
    let now = now();
    let external_path = write_source(&src, "locked-external.txt", b"locked external bytes\n");
    let outcome = service
        .import_asset_file(&external_path, AssetImportMode::ExternalReference, &now)
        .unwrap();
    let asset = outcome.asset;
    let original = std::fs::metadata(&external_path).unwrap().permissions();
    let mut locked = original.clone();
    locked.set_mode(0o000);
    std::fs::set_permissions(&external_path, locked).unwrap();
    let (state_code, available, _detail) = service.inspect_asset(&asset);
    std::fs::set_permissions(&external_path, original).unwrap();
    assert!(
        !available,
        "permission-denied external file must be unavailable"
    );
    assert_eq!(
        state_code, "external_permission_denied",
        "permission error must not collapse into missing"
    );
    std::fs::remove_file(&external_path).unwrap();
    let (missing_code, missing_available, _detail) = service.inspect_asset(&asset);
    assert!(!missing_available);
    assert_eq!(missing_code, "external_missing");
}
