//! Document parsing adapters for MindSpace R4 assets.
//!
//! Parsing is a pure, bounded transformation from verified original bytes to
//! page/paragraph/table chunks. It never writes the Vault or state, never
//! follows document links/macros, and never supplies OCR or model guesses.
//! Unsupported or damaged documents return an explicit status instead of
//! fabricated text.

use std::io::{Cursor, Read as _};
use std::panic::AssertUnwindSafe;

use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::asset::{
    AssetKind, ChunkOrigin, MAX_ASSET_BYTES, ParseStatus, ParsedChunk, ParsedDocument,
};

pub const PARSER_VERSION: &str = "r4-parser-1";
pub const MAX_PDF_PAGES: usize = 2000;
pub const MAX_PDF_PAGE_DECOMPRESSED_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_DOCX_ENTRIES: usize = 2048;
pub const MAX_DOCX_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_DOCX_XML_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_TEXT_LINES: usize = 200_000;

/// Result of magic-byte and filename classification before any bytes are
/// copied into the Vault. Unsupported or mismatched inputs are refused here.
pub fn detect_kind(filename: &str, bytes: &[u8]) -> Result<(AssetKind, String), String> {
    let lower = filename.to_ascii_lowercase();
    let trimmed = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map(|start| &bytes[start..])
        .unwrap_or(bytes);
    let declared_pdf = lower.ends_with(".pdf");
    let declared_docx = lower.ends_with(".docx");
    let declared_txt = lower.ends_with(".txt");
    let declared_image = [".png", ".jpg", ".jpeg", ".webp"]
        .iter()
        .any(|ext| lower.ends_with(ext));

    if trimmed.starts_with(b"%PDF-") {
        return Ok((AssetKind::Pdf, "application/pdf".to_owned()));
    }
    if declared_pdf {
        return Err("declared .pdf file does not start with a PDF header".to_owned());
    }
    if let Some((kind, mime)) = detect_image_magic(bytes) {
        return Ok((kind, mime));
    }
    if declared_image {
        return Err("declared image file has an unrecognized or unsupported signature".to_owned());
    }
    if bytes.starts_with(b"PK\x03\x04") {
        if declared_docx || zip_contains_document(bytes) {
            return Ok((
                AssetKind::Docx,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                    .to_owned(),
            ));
        }
        return Err("zip container is not a DOCX document".to_owned());
    }
    if declared_docx {
        return Err("declared .docx file is not a valid ZIP/OOXML container".to_owned());
    }
    if declared_txt {
        return Ok((AssetKind::Text, "text/plain".to_owned()));
    }
    Err("unsupported file type: expected PDF, PNG/JPEG/WebP image, TXT or DOCX".to_owned())
}

fn detect_image_magic(bytes: &[u8]) -> Option<(AssetKind, String)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((AssetKind::Image, "image/png".to_owned()));
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some((AssetKind::Image, "image/jpeg".to_owned()));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some((AssetKind::Image, "image/webp".to_owned()));
    }
    None
}

fn zip_contains_document(bytes: &[u8]) -> bool {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return false;
    };
    archive.by_name("word/document.xml").is_ok()
}

/// Parse verified original bytes. Never panics out of this boundary; a parser
/// panic is converted to an explicit `Failed` result.
pub fn parse_document(kind: AssetKind, mime: &str, bytes: &[u8]) -> ParsedDocument {
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| match kind {
        AssetKind::Pdf => parse_pdf(mime, bytes),
        AssetKind::Docx => parse_docx(mime, bytes),
        AssetKind::Text => parse_text(mime, bytes),
        AssetKind::Image => parse_image(mime, bytes),
    }));
    match result {
        Ok(document) => document,
        Err(_) => failed(mime, "document parser panicked on malformed input"),
    }
}

fn failed(mime: &str, detail: &str) -> ParsedDocument {
    ParsedDocument {
        mime_type: mime.to_owned(),
        parse_status: ParseStatus::Failed,
        parser_name: "document-parser".to_owned(),
        parser_version: PARSER_VERSION.to_owned(),
        chunks: Vec::new(),
        metadata: json!({}),
        warnings: Vec::new(),
        error: Some(detail.to_owned()),
    }
}

fn base(mime: &str, parser: &str) -> ParsedDocument {
    ParsedDocument {
        mime_type: mime.to_owned(),
        parse_status: ParseStatus::Parsed,
        parser_name: parser.to_owned(),
        parser_version: PARSER_VERSION.to_owned(),
        chunks: Vec::new(),
        metadata: json!({}),
        warnings: Vec::new(),
        error: None,
    }
}

/// Accumulates bounded chunks. Once the chunk or text budget is reached it
/// stops accepting content and records that extraction was truncated.
struct ChunkCollector {
    chunks: Vec<ParsedChunk>,
    total_chars: usize,
    truncated: bool,
}

impl ChunkCollector {
    fn new() -> Self {
        Self {
            chunks: Vec::new(),
            total_chars: 0,
            truncated: false,
        }
    }

    fn push(
        &mut self,
        text: &str,
        page_number: Option<u32>,
        paragraph_index: Option<u32>,
        mut locator: Value,
    ) {
        let trimmed = text.trim();
        if trimmed.is_empty() || self.truncated {
            return;
        }
        let mut offset = 0usize;
        let chars: Vec<char> = trimmed.chars().collect();
        let mut segments = 0u32;
        while offset < chars.len() {
            if self.chunks.len() >= crate::asset::MAX_EXTRACTED_CHUNKS
                || self.total_chars >= crate::asset::MAX_TOTAL_EXTRACTED_CHARS
            {
                self.truncated = true;
                return;
            }
            let remaining = chars.len() - offset;
            let mut take = remaining.min(crate::asset::MAX_CHUNK_CHARS);
            if remaining > take
                && let Some(boundary) = (offset..offset + take)
                    .rev()
                    .find(|index| matches!(chars[*index], '\n' | '。' | '.' | ' '))
                && boundary > offset + take / 3
            {
                take = boundary - offset + 1;
            }
            let segment: String = chars[offset..offset + take].iter().collect();
            let segment = segment.trim();
            if !segment.is_empty() {
                let char_start = offset as u32;
                let char_end = (offset + take) as u32;
                if let Value::Object(map) = &mut locator {
                    map.insert("segment".to_owned(), json!(segments));
                    map.insert("char_start".to_owned(), json!(char_start));
                    map.insert("char_end".to_owned(), json!(char_end));
                }
                let mut chunk_locator = locator.clone();
                if let Value::Object(map) = &mut chunk_locator {
                    map.insert("segment".to_owned(), json!(segments));
                }
                self.chunks.push(ParsedChunk {
                    page_number,
                    paragraph_index,
                    char_start: Some(char_start),
                    char_end: Some(char_end),
                    locator: chunk_locator,
                    text: segment.to_owned(),
                    origin: ChunkOrigin::ExtractedText,
                });
                self.total_chars += segment.chars().count();
                segments += 1;
            }
            offset += take;
        }
    }
}

fn parse_pdf(mime: &str, bytes: &[u8]) -> ParsedDocument {
    let mut document = base(mime, "lopdf-text-layer");
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        document.parse_status = ParseStatus::Failed;
        document.error = Some("PDF exceeds the maximum supported size".to_owned());
        return document;
    }
    let pdf = match lopdf::Document::load_mem(bytes) {
        Ok(pdf) => pdf,
        Err(error) => {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(format!("PDF is corrupt or unreadable: {error}"));
            document.metadata = json!({ "corrupt": true });
            return document;
        }
    };
    if pdf.is_encrypted() {
        document.parse_status = ParseStatus::Failed;
        document.error =
            Some("encrypted PDF is not supported without explicit credentials".to_owned());
        document.metadata = json!({ "encrypted": true });
        return document;
    }
    let pages = pdf.get_pages();
    let page_count = pages.len();
    let mut metadata = json!({
        "page_count": page_count,
        "encrypted": false,
        "extraction": "text_layer",
    });
    if page_count == 0 {
        document.parse_status = ParseStatus::Failed;
        document.error = Some("PDF contains no pages".to_owned());
        document.metadata = metadata;
        return document;
    }
    let mut collector = ChunkCollector::new();
    let mut empty_pages: Vec<u32> = Vec::new();
    let mut failed_pages: Vec<Value> = Vec::new();
    let mut truncated_pages = false;
    for page_number in pages.keys().copied().take(MAX_PDF_PAGES) {
        match pdf.extract_text_with_limit(&[page_number], MAX_PDF_PAGE_DECOMPRESSED_BYTES) {
            Ok(text) => {
                let normalized = normalize_pdf_text(&text);
                if normalized.trim().is_empty() {
                    empty_pages.push(page_number);
                    continue;
                }
                collector.push(
                    &normalized,
                    Some(page_number),
                    None,
                    json!({ "kind": "pdf_page", "page": page_number }),
                );
            }
            Err(error) => {
                failed_pages.push(json!({
                    "page": page_number,
                    "error": error.to_string(),
                }));
            }
        }
        if collector.truncated {
            truncated_pages = true;
            break;
        }
    }
    if page_count > MAX_PDF_PAGES {
        document.warnings.push(format!(
            "PDF page limit {MAX_PDF_PAGES} reached; remaining pages were not extracted"
        ));
        document.parse_status = ParseStatus::Partial;
    }
    if collector.truncated {
        document
            .warnings
            .push("extracted text exceeded the bounded chunk budget".to_owned());
        document.parse_status = ParseStatus::Partial;
    }
    if !failed_pages.is_empty() {
        document.warnings.push(format!(
            "{} page(s) could not be decoded",
            failed_pages.len()
        ));
        if document.parse_status == ParseStatus::Parsed {
            document.parse_status = ParseStatus::Partial;
        }
    }
    if collector.chunks.is_empty() {
        if !failed_pages.is_empty() && failed_pages.len() >= page_count.min(MAX_PDF_PAGES) {
            document.parse_status = ParseStatus::Failed;
            document.error = Some("no PDF page could be decoded".to_owned());
        } else {
            document.parse_status = ParseStatus::TextUnavailable;
            document.error = Some(
                "no extractable text layer; the PDF may be scanned or image-only (OCR is not enabled)"
                    .to_owned(),
            );
        }
        metadata["empty_pages"] = json!(empty_pages.len());
        metadata["failed_pages"] = json!(failed_pages);
        metadata["text_layer"] = json!(false);
        document.metadata = metadata;
        return document;
    }
    metadata["empty_pages"] = json!(empty_pages.len());
    metadata["failed_pages"] = json!(failed_pages);
    metadata["chunk_count"] = json!(collector.chunks.len());
    metadata["text_layer"] = json!(true);
    metadata["extraction_truncated"] = json!(collector.truncated || truncated_pages);
    if !empty_pages.is_empty() {
        document.warnings.push(format!(
            "{} page(s) have no extractable text layer",
            empty_pages.len()
        ));
    }
    document.metadata = metadata;
    document.chunks = collector.chunks;
    document
}

fn parse_docx(mime: &str, bytes: &[u8]) -> ParsedDocument {
    let mut document = base(mime, "docx-ooxml");
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        document.parse_status = ParseStatus::Failed;
        document.error = Some("DOCX exceeds the maximum supported size".to_owned());
        return document;
    }
    let mut archive = match zip::ZipArchive::new(Cursor::new(bytes)) {
        Ok(archive) => archive,
        Err(error) => {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(format!("DOCX is not a readable ZIP container: {error}"));
            return document;
        }
    };
    if archive.len() > MAX_DOCX_ENTRIES {
        document.parse_status = ParseStatus::Failed;
        document.error = Some(format!(
            "DOCX has too many archive entries ({} > {MAX_DOCX_ENTRIES})",
            archive.len()
        ));
        return document;
    }
    let mut declared_total = 0u64;
    for index in 0..archive.len() {
        let entry = match archive.by_index_raw(index) {
            Ok(entry) => entry,
            Err(error) => {
                document.parse_status = ParseStatus::Failed;
                document.error = Some(format!("DOCX archive entry is unreadable: {error}"));
                return document;
            }
        };
        let name = entry.name().to_owned();
        let normalized = name.replace('\\', "/");
        if normalized.starts_with('/')
            || normalized
                .split('/')
                .any(|segment| segment == ".." || segment.is_empty() && normalized.ends_with('/'))
            || normalized.contains('\0')
        {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(format!(
                "DOCX contains an unsafe archive entry path: {name}"
            ));
            return document;
        }
        if normalized.ends_with("vbaProject.bin") || normalized.contains("vbaProject.bin") {
            document.parse_status = ParseStatus::Failed;
            document.error = Some("macro-enabled DOCX content is refused".to_owned());
            return document;
        }
        declared_total = declared_total.saturating_add(entry.size());
        if declared_total > MAX_DOCX_UNCOMPRESSED_BYTES {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(format!(
                "DOCX declared uncompressed size exceeds {MAX_DOCX_UNCOMPRESSED_BYTES} bytes"
            ));
            return document;
        }
    }
    let xml = {
        let entry = match archive.by_name("word/document.xml") {
            Ok(entry) => entry,
            Err(_) => {
                document.parse_status = ParseStatus::Failed;
                document.error = Some("DOCX is missing word/document.xml".to_owned());
                return document;
            }
        };
        if entry.size() > MAX_DOCX_XML_BYTES {
            document.parse_status = ParseStatus::Failed;
            document.error = Some("word/document.xml exceeds the bounded XML size".to_owned());
            return document;
        }
        let mut buffer = Vec::new();
        if let Err(error) = entry.take(MAX_DOCX_XML_BYTES + 1).read_to_end(&mut buffer) {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(format!("word/document.xml is unreadable: {error}"));
            return document;
        }
        if buffer.len() as u64 > MAX_DOCX_XML_BYTES {
            document.parse_status = ParseStatus::Failed;
            document.error =
                Some("word/document.xml expanded beyond the bounded XML size".to_owned());
            return document;
        }
        buffer
    };
    let mut collector = ChunkCollector::new();
    let mut paragraph_index = 0u32;
    let mut table_index = 0u32;
    let mut table_row_index = 0u32;
    let mut tables = 0u32;
    let mut headings: Vec<Value> = Vec::new();
    let mut current_paragraph = String::new();
    let mut current_style: Option<String> = None;
    let mut in_paragraph = false;
    let mut in_text = false;
    let mut in_table = false;
    let mut table_cells: Vec<String> = Vec::new();
    let mut current_cell = String::new();
    let mut in_cell = false;

    let mut reader = Reader::from_reader(xml.as_slice());
    reader.config_mut().trim_text(false);
    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(error) => {
                document.parse_status = ParseStatus::Failed;
                document.error = Some(format!("DOCX XML is malformed: {error}"));
                return document;
            }
        };
        match event {
            Event::Start(element) => {
                let raw_name = element.name();
                let name = local_name(raw_name.as_ref());
                match name {
                    b"p" => {
                        in_paragraph = true;
                        current_paragraph.clear();
                        current_style = None;
                    }
                    b"tbl" => {
                        in_table = true;
                        table_index = tables;
                        tables += 1;
                        table_row_index = 0;
                    }
                    b"tr" if in_table => {
                        table_cells.clear();
                    }
                    b"tc" if in_table => {
                        in_cell = true;
                        current_cell.clear();
                    }
                    b"pStyle" => {
                        if let Some(value) = attribute_value(&element, b"val") {
                            current_style = Some(value);
                        }
                    }
                    b"t" => in_text = true,
                    b"tab" => {
                        if in_cell {
                            current_cell.push('\t');
                        } else if in_paragraph {
                            current_paragraph.push('\t');
                        }
                    }
                    b"br" | b"cr" => {
                        if in_cell {
                            current_cell.push('\n');
                        } else if in_paragraph {
                            current_paragraph.push('\n');
                        }
                    }
                    _ => {}
                }
            }
            Event::Empty(element) => {
                let raw_name = element.name();
                let name = local_name(raw_name.as_ref());
                match name {
                    b"tab" => {
                        if in_cell {
                            current_cell.push('\t');
                        } else if in_paragraph {
                            current_paragraph.push('\t');
                        }
                    }
                    b"br" | b"cr" => {
                        if in_cell {
                            current_cell.push('\n');
                        } else if in_paragraph {
                            current_paragraph.push('\n');
                        }
                    }
                    b"pStyle" => {
                        if let Some(value) = attribute_value(&element, b"val") {
                            current_style = Some(value);
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                if !in_text {
                    continue;
                }
                let decoded = text.decode().map(|value| value.into_owned()).ok();
                let content = decoded
                    .and_then(|value| {
                        quick_xml::escape::unescape(&value)
                            .ok()
                            .map(|v| v.into_owned())
                    })
                    .unwrap_or_default();
                if in_cell {
                    current_cell.push_str(&content);
                } else if in_paragraph {
                    current_paragraph.push_str(&content);
                }
            }
            Event::CData(text) => {
                if in_text && let Ok(decoded) = text.decode() {
                    let content = decoded.into_owned();
                    if in_cell {
                        current_cell.push_str(&content);
                    } else if in_paragraph {
                        current_paragraph.push_str(&content);
                    }
                }
            }
            Event::End(element) => {
                let raw_name = element.name();
                let name = local_name(raw_name.as_ref());
                match name {
                    b"t" => in_text = false,
                    b"p" => {
                        in_paragraph = false;
                        let text = current_paragraph.trim().to_owned();
                        if !text.is_empty() {
                            if in_cell && in_table {
                                if !current_cell.trim().is_empty() {
                                    current_cell.push(' ');
                                }
                                current_cell.push_str(&text);
                            } else if !in_table {
                                let index = paragraph_index;
                                paragraph_index += 1;
                                let style = current_style.clone();
                                if let Some(style_value) = &style {
                                    let lower = style_value.to_ascii_lowercase();
                                    if lower.starts_with("heading") || lower == "title" {
                                        if headings.len() < 64 {
                                            headings.push(json!({
                                                "paragraph": index,
                                                "style": style_value,
                                                "text": text.chars().take(200).collect::<String>(),
                                            }));
                                        }
                                        collector.push(
                                            &text,
                                            None,
                                            Some(index),
                                            json!({
                                                "kind": "docx_heading",
                                                "paragraph": index,
                                                "style": style_value,
                                            }),
                                        );
                                        current_style = None;
                                        continue;
                                    }
                                }
                                collector.push(
                                    &text,
                                    None,
                                    Some(index),
                                    json!({ "kind": "docx_paragraph", "paragraph": index }),
                                );
                            }
                        }
                    }
                    b"tc" if in_table => {
                        in_cell = false;
                        table_cells.push(current_cell.trim().to_owned());
                        current_cell.clear();
                    }
                    b"tr" if in_table => {
                        let cells = std::mem::take(&mut table_cells);
                        let nonempty: Vec<&str> = cells
                            .iter()
                            .map(String::as_str)
                            .filter(|cell| !cell.is_empty())
                            .collect();
                        if !nonempty.is_empty() {
                            let row = table_row_index;
                            table_row_index += 1;
                            let text = nonempty.join(" | ");
                            collector.push(
                                &text,
                                None,
                                None,
                                json!({
                                    "kind": "docx_table_row",
                                    "table": table_index,
                                    "row": row,
                                    "cells": nonempty.len(),
                                }),
                            );
                        }
                    }
                    b"tbl" => in_table = false,
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if collector.truncated {
            break;
        }
    }
    if collector.chunks.is_empty() {
        document.parse_status = ParseStatus::TextUnavailable;
        document.error = Some("DOCX contains no readable paragraph or table text".to_owned());
        document.metadata = json!({
            "paragraphs": paragraph_index,
            "tables": tables,
            "headings": headings,
            "text_layer": false,
        });
        return document;
    }
    if collector.truncated {
        document
            .warnings
            .push("DOCX extracted text exceeded the bounded chunk budget".to_owned());
        document.parse_status = ParseStatus::Partial;
    }
    document.metadata = json!({
        "paragraphs": paragraph_index,
        "tables": tables,
        "headings": headings,
        "chunk_count": collector.chunks.len(),
        "text_layer": true,
        "page_tree": false,
        "extraction_truncated": collector.truncated,
        "note": "DOCX has no fixed pages; locators are paragraph/table indices, not page numbers",
    });
    document.chunks = collector.chunks;
    document
}

fn attribute_value(element: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    for attribute in element.attributes().flatten() {
        if local_name(attribute.key.as_ref()) == key {
            return attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|value| value.into_owned());
        }
    }
    None
}

fn local_name(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|byte| *byte == b':') {
        Some(index) => &name[index + 1..],
        None => name,
    }
}

fn parse_text(mime: &str, bytes: &[u8]) -> ParsedDocument {
    let mut document = base(mime, "text-decoder");
    let (text, encoding) = match decode_text(bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(error);
            document.metadata = json!({ "encoding": "unsupported" });
            return document;
        }
    };
    let normalized = normalize_newlines(&text);
    let lines: Vec<&str> = normalized.lines().collect();
    let line_count = lines.len();
    if normalized.trim().is_empty() {
        document.parse_status = ParseStatus::TextUnavailable;
        document.error = Some("text file is empty".to_owned());
        document.metadata = json!({
            "encoding": encoding,
            "line_count": line_count,
            "text_layer": false,
        });
        return document;
    }
    let mut collector = ChunkCollector::new();
    let mut buffer = String::new();
    let mut buffer_line_start = 1usize;
    let mut buffer_line_end = 0usize;
    for (index, line) in lines.iter().enumerate().take(MAX_TEXT_LINES) {
        let line_number = index + 1;
        if buffer.is_empty() {
            buffer_line_start = line_number;
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(line);
        buffer_line_end = line_number;
        if buffer.chars().count() >= crate::asset::MAX_CHUNK_CHARS {
            collector.push(
                &buffer,
                None,
                None,
                json!({
                    "kind": "text_lines",
                    "line_start": buffer_line_start,
                    "line_end": buffer_line_end,
                }),
            );
            buffer.clear();
        }
    }
    if !buffer.is_empty() {
        collector.push(
            &buffer,
            None,
            None,
            json!({
                "kind": "text_lines",
                "line_start": buffer_line_start,
                "line_end": buffer_line_end,
            }),
        );
    }
    if lines.len() > MAX_TEXT_LINES {
        collector.truncated = true;
        document.warnings.push(format!(
            "text file line limit {MAX_TEXT_LINES} reached; remaining lines were not indexed"
        ));
    }
    if collector.truncated {
        document.parse_status = ParseStatus::Partial;
        document
            .warnings
            .push("text content exceeded the bounded chunk budget".to_owned());
    }
    document.metadata = json!({
        "encoding": encoding,
        "line_count": line_count,
        "normalized_chars": normalized.chars().count(),
        "chunk_count": collector.chunks.len(),
        "text_layer": true,
        "extraction_truncated": collector.truncated,
    });
    document.chunks = collector.chunks;
    document
}

fn decode_text(bytes: &[u8]) -> Result<(String, &'static str), String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let text = std::str::from_utf8(&bytes[3..])
            .map_err(|_| "text file declares UTF-8 BOM but contains invalid UTF-8".to_owned())?;
        return Ok((text.to_owned(), "utf-8"));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        let little = bytes.starts_with(&[0xFF, 0xFE]);
        let payload = &bytes[2..];
        if !payload.len().is_multiple_of(2) {
            return Err("UTF-16 text has an odd byte length".to_owned());
        }
        let units: Vec<u16> = payload
            .chunks_exact(2)
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        let text = String::from_utf16(&units)
            .map_err(|_| "text file contains invalid UTF-16 code units".to_owned())?;
        return Ok((text, if little { "utf-16le" } else { "utf-16be" }));
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok((text.to_owned(), "utf-8")),
        Err(error) => Err(format!(
            "text file is not valid UTF-8 (unsupported encoding at byte {}); original bytes were preserved",
            error.valid_up_to()
        )),
    }
}

fn parse_image(mime: &str, bytes: &[u8]) -> ParsedDocument {
    let mut document = base(mime, "image-header");
    match image_dimensions(bytes, mime) {
        Ok((format, width, height)) => {
            document.parse_status = ParseStatus::MetadataOnly;
            document.metadata = json!({
                "format": format,
                "width": width,
                "height": height,
                "preview_supported": true,
                "understanding": "not_performed",
                "ocr": "not_performed",
            });
        }
        Err(error) => {
            document.parse_status = ParseStatus::Failed;
            document.error = Some(error.to_owned());
            document.metadata = json!({ "preview_supported": false });
        }
    }
    document
}

fn image_dimensions(bytes: &[u8], mime: &str) -> Result<(&'static str, u32, u32), &'static str> {
    match mime {
        "image/png" => {
            if bytes.len() < 24 {
                return Err("PNG is truncated before IHDR dimensions");
            }
            if &bytes[12..16] != b"IHDR" {
                return Err("PNG is missing its IHDR chunk");
            }
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            if width == 0 || height == 0 || width > 100_000 || height > 100_000 {
                return Err("PNG dimensions are invalid");
            }
            Ok(("png", width, height))
        }
        "image/jpeg" => {
            let mut index = 2usize;
            while index + 3 < bytes.len() {
                if bytes[index] != 0xFF {
                    index += 1;
                    continue;
                }
                let marker = bytes[index + 1];
                if marker == 0xD8 || marker == 0xD9 || (0xD0..=0xD7).contains(&marker) {
                    index += 2;
                    continue;
                }
                if index + 3 >= bytes.len() {
                    break;
                }
                let length = usize::from(u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]));
                if length < 2 || index + 2 + length > bytes.len() {
                    return Err("JPEG segment length is invalid or truncated");
                }
                if matches!(
                    marker,
                    0xC0 | 0xC1
                        | 0xC2
                        | 0xC3
                        | 0xC5
                        | 0xC6
                        | 0xC7
                        | 0xC9
                        | 0xCA
                        | 0xCB
                        | 0xCD
                        | 0xCE
                        | 0xCF
                ) {
                    if length < 7 {
                        return Err("JPEG SOF segment is too short");
                    }
                    let height =
                        u32::from(u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]));
                    let width = u32::from(u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]));
                    if width == 0 || height == 0 {
                        return Err("JPEG dimensions are invalid");
                    }
                    return Ok(("jpeg", width, height));
                }
                index += 2 + length;
            }
            Err("JPEG contains no readable SOF dimension segment")
        }
        "image/webp" => {
            if bytes.len() < 30 {
                return Err("WebP is truncated before its image header");
            }
            let chunk = &bytes[12..16];
            match chunk {
                b"VP8X" => {
                    if bytes.len() < 30 {
                        return Err("WebP VP8X header is truncated");
                    }
                    let width = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
                    let height = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
                    Ok(("webp", width, height))
                }
                b"VP8 " => {
                    if bytes.len() < 30 || &bytes[23..26] != b"\x9d\x01\x2a" {
                        return Err("WebP VP8 frame header is invalid");
                    }
                    let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                    let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                    Ok(("webp", width.max(1), height.max(1)))
                }
                b"VP8L" => {
                    if bytes.len() < 25 || bytes[20] != 0x2F {
                        return Err("WebP VP8L header is invalid");
                    }
                    let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                    let width = (bits & 0x3FFF) + 1;
                    let height = ((bits >> 14) & 0x3FFF) + 1;
                    Ok(("webp", width, height))
                }
                _ => Err("WebP chunk type is unsupported"),
            }
        }
        _ => Err("unsupported image type"),
    }
}

fn is_cjk_ideograph(ch: char) -> bool {
    matches!(ch as u32,
        0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0x20000..=0x2FA1F)
}

/// Map CJK radical-block compatibility characters that NFKC leaves as
/// radicals (e.g. U+2EDA -> 页) onto their unified ideograph.
fn map_cjk_radical(ch: char) -> char {
    match ch {
        '⻚' => '页',
        '⻓' => '长',
        '⻋' => '车',
        '⻅' => '见',
        '⻔' => '门',
        '⻢' => '马',
        '⻥' => '鱼',
        '⻦' => '鸟',
        '⻩' => '黄',
        '⻬' => '齐',
        '⻮' => '齿',
        '⻰' => '龙',
        '⻳' => '龟',
        '⻨' => '麦',
        '⻟' | '⻝' | '⻞' => '食',
        '⻤' => '鬼',
        '⻣' => '骨',
        '⻘' => '青',
        '⻙' => '韦',
        '⻗' => '雨',
        '⻛' => '风',
        '⻜' => '飞',
        '⺮' => '竹',
        '⺩' => '玉',
        '⺼' => '肉',
        '⺾' => '艹',
        '⻄' => '西',
        '⻆' => '角',
        '⻉' => '贝',
        '⻊' => '足',
        other => other,
    }
}

/// PDF text layers from embedded subset fonts often emit one glyph/fragment per
/// line and map some CJK glyphs to compatibility radicals. Normalize the
/// searchable projection while the original bytes remain untouched.
fn normalize_pdf_text(raw: &str) -> String {
    let base: String = raw.nfkc().map(map_cjk_radical).collect();
    let mut out = String::new();
    let mut previous_cjk = false;
    for line in base.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
                out.push(' ');
            }
            previous_cjk = false;
            continue;
        }
        let cjk_only = trimmed.chars().all(is_cjk_ideograph);
        if cjk_only && previous_cjk {
            out.push_str(trimmed);
        } else {
            if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                out.push('\n');
            }
            out.push_str(trimmed);
        }
        previous_cjk = cjk_only;
    }
    out.trim().to_owned()
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Per-page text-layer outline used to route scanned pages to model vision
/// while keeping reliable text-layer pages on the local parser path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfPageTextInfo {
    pub page_number: u32,
    pub text_chars: usize,
    #[serde(default)]
    pub error: Option<String>,
}

impl PdfPageTextInfo {
    pub fn has_reliable_text(&self) -> bool {
        self.error.is_none() && self.text_chars > 0
    }
}

/// Inspect each PDF page's normalized text layer without writing or indexing
/// anything. Corrupt/encrypted/password-protected PDFs fail explicitly; page
/// identity is the PDF's 1-based page order (`lopdf::Document::get_pages`).
pub fn pdf_page_outline(bytes: &[u8]) -> Result<Vec<PdfPageTextInfo>, String> {
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err("PDF exceeds the maximum supported size".to_owned());
    }
    let pdf = lopdf::Document::load_mem(bytes)
        .map_err(|error| format!("PDF is corrupt or unreadable: {error}"))?;
    if pdf.is_encrypted() {
        return Err("encrypted PDF is not supported without explicit credentials".to_owned());
    }
    let pages = pdf.get_pages();
    if pages.is_empty() {
        return Err("PDF contains no pages".to_owned());
    }
    if pages.len() > MAX_PDF_PAGES {
        return Err(format!(
            "PDF has {} pages, exceeding the {MAX_PDF_PAGES} page limit",
            pages.len()
        ));
    }
    let mut outline = Vec::with_capacity(pages.len());
    for page_number in pages.keys().copied() {
        match pdf.extract_text_with_limit(&[page_number], MAX_PDF_PAGE_DECOMPRESSED_BYTES) {
            Ok(text) => {
                let normalized = normalize_pdf_text(&text);
                outline.push(PdfPageTextInfo {
                    page_number,
                    text_chars: normalized.trim().chars().count(),
                    error: None,
                });
            }
            Err(error) => outline.push(PdfPageTextInfo {
                page_number,
                text_chars: 0,
                error: Some(error.to_string()),
            }),
        }
    }
    Ok(outline)
}
