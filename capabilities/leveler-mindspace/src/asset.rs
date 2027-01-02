//! MindSpace R4 resource/asset model: original document storage identity,
//! verified byte hashes, extracted chunks and source lineage.
//!
//! The Vault stores the original bytes under `<Resources>/Assets/<asset_id>/`
//! so the user's filename is preserved and moving/renaming the Vault does not
//! change the stable `ast_` identity. `state.sqlite` owns asset metadata and
//! extracted chunks; `index.sqlite` is only a rebuildable projection.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::layout::{VaultLayout, VaultSystemDir};
use crate::model::{EvidenceLevel, SourceKind, is_hex64};

pub const ASSET_SCHEMA_VERSION: u32 = 1;
pub const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_ASSET_FILENAME_BYTES: usize = 200;
pub const MAX_ASSET_DISPLAY_CHARS: usize = 200;
pub const MAX_CHUNK_CHARS: usize = 2000;
pub const MAX_EXTRACTED_CHUNKS: usize = 512;
pub const MAX_TOTAL_EXTRACTED_CHARS: usize = 4_000_000;
pub const MAX_ASSET_PAGE_ITEMS: usize = 200;
pub const MAX_ASSET_PREVIEW_BYTES: usize = 8 * 1024 * 1024;
pub const ASSETS_SUBDIR: &str = "Assets";
pub const ASSET_TMP_SUBDIR: &str = ".mindspace/tmp";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Pdf,
    Image,
    Text,
    Docx,
}

impl AssetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Image => "image",
            Self::Text => "text",
            Self::Docx => "docx",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "pdf" => Ok(Self::Pdf),
            "image" => Ok(Self::Image),
            "text" => Ok(Self::Text),
            "docx" => Ok(Self::Docx),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown asset kind: {other}"
            ))),
        }
    }

    pub fn source_kind(self) -> SourceKind {
        match self {
            Self::Pdf => SourceKind::PdfPage,
            Self::Image => SourceKind::Image,
            Self::Text | Self::Docx => SourceKind::Document,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetStorageKind {
    Managed,
    External,
}

impl AssetStorageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::External => "external",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "managed" => Ok(Self::Managed),
            "external" => Ok(Self::External),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown asset storage kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetStatus {
    Active,
    Forgotten,
}

impl AssetStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Forgotten => "forgotten",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "active" => Ok(Self::Active),
            "forgotten" => Ok(Self::Forgotten),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown asset status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParseStatus {
    Pending,
    Parsed,
    MetadataOnly,
    TextUnavailable,
    Partial,
    Failed,
}

impl ParseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Parsed => "parsed",
            Self::MetadataOnly => "metadata_only",
            Self::TextUnavailable => "text_unavailable",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "parsed" => Ok(Self::Parsed),
            "metadata_only" => Ok(Self::MetadataOnly),
            "text_unavailable" => Ok(Self::TextUnavailable),
            "partial" => Ok(Self::Partial),
            "failed" => Ok(Self::Failed),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown parse status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkOrigin {
    ExtractedText,
    Ocr,
    ModelDescription,
    UserNote,
}

impl ChunkOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExtractedText => "extracted_text",
            Self::Ocr => "ocr",
            Self::ModelDescription => "model_description",
            Self::UserNote => "user_note",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "extracted_text" => Ok(Self::ExtractedText),
            "ocr" => Ok(Self::Ocr),
            "model_description" => Ok(Self::ModelDescription),
            "user_note" => Ok(Self::UserNote),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown chunk origin: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub schema_version: u32,
    pub asset_id: String,
    pub space_id: String,
    pub owner_id: Option<String>,
    pub principal_id: String,
    pub original_filename: String,
    pub display_name: String,
    pub mime_type: String,
    pub asset_kind: AssetKind,
    pub size_bytes: u64,
    pub content_hash: String,
    pub storage_kind: AssetStorageKind,
    pub storage_path: Option<String>,
    pub source_locator: Value,
    pub import_id: Option<String>,
    pub status: AssetStatus,
    pub parse_status: ParseStatus,
    pub parser_name: Option<String>,
    pub parser_version: Option<String>,
    pub parse_error: Option<String>,
    pub storage_state: String,
    pub index_state: String,
    pub metadata: Value,
    pub created_at: String,
    pub updated_at: String,
    pub forgotten_at: Option<String>,
}

impl Asset {
    pub fn validate(&self) -> MindSpaceResult<()> {
        if self.schema_version != ASSET_SCHEMA_VERSION {
            return Err(MindSpaceError::InvalidModel(format!(
                "unsupported asset schema_version: {}",
                self.schema_version
            )));
        }
        crate::ids::validate_id("ast", &self.asset_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("asset_id: {error}")))?;
        crate::ids::validate_id("sp", &self.space_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("space_id: {error}")))?;
        validate_original_filename(&self.original_filename)?;
        if self.display_name.trim().is_empty()
            || self.display_name.chars().count() > MAX_ASSET_DISPLAY_CHARS
            || self.display_name.chars().any(char::is_control)
        {
            return Err(MindSpaceError::InvalidModel(
                "asset display_name must be bounded and non-empty".to_owned(),
            ));
        }
        if self.mime_type.trim().is_empty() || self.mime_type.len() > 128 {
            return Err(MindSpaceError::InvalidModel(
                "asset mime_type must be bounded and non-empty".to_owned(),
            ));
        }
        if !is_hex64(&self.content_hash) {
            return Err(MindSpaceError::InvalidModel(
                "asset content_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if self.size_bytes > MAX_ASSET_BYTES {
            return Err(MindSpaceError::InvalidModel(
                "asset exceeds the maximum supported size".to_owned(),
            ));
        }
        if self.storage_kind == AssetStorageKind::Managed {
            let Some(path) = self.storage_path.as_deref() else {
                return Err(MindSpaceError::InvalidModel(
                    "managed asset requires a Vault storage_path".to_owned(),
                ));
            };
            if validate_asset_relative_path(path).is_err() {
                return Err(MindSpaceError::InvalidModel(format!(
                    "managed asset storage_path is outside the managed asset area: {path}"
                )));
            }
        }
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        self.status == AssetStatus::Active
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetImport {
    pub schema_version: u32,
    pub import_id: String,
    pub space_id: String,
    pub asset_id: Option<String>,
    pub operation_id: Option<String>,
    pub original_filename: String,
    pub source_path: Option<String>,
    pub destination_path: Option<String>,
    pub temp_path: Option<String>,
    pub expected_hash: Option<String>,
    pub observed_hash: Option<String>,
    pub size_bytes: Option<u64>,
    pub state: String,
    pub error: Option<String>,
    pub detail: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
}

impl AssetImport {
    pub fn validate(&self) -> MindSpaceResult<()> {
        if self.schema_version != ASSET_SCHEMA_VERSION {
            return Err(MindSpaceError::InvalidModel(
                "unsupported asset import schema_version".to_owned(),
            ));
        }
        crate::ids::validate_id("imp", &self.import_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("import_id: {error}")))?;
        crate::ids::validate_id("sp", &self.space_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("space_id: {error}")))?;
        validate_original_filename(&self.original_filename)?;
        if let Some(hash) = &self.expected_hash
            && !is_hex64(hash)
        {
            return Err(MindSpaceError::InvalidModel(
                "expected_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if let Some(hash) = &self.observed_hash
            && !is_hex64(hash)
        {
            return Err(MindSpaceError::InvalidModel(
                "observed_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if self.state.trim().is_empty() || self.state.len() > 64 {
            return Err(MindSpaceError::InvalidModel(
                "asset import state must be a bounded non-empty string".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetChunk {
    pub schema_version: u32,
    pub chunk_id: String,
    pub asset_id: String,
    pub space_id: String,
    pub chunk_index: u32,
    pub page_number: Option<u32>,
    pub paragraph_index: Option<u32>,
    pub char_start: Option<u32>,
    pub char_end: Option<u32>,
    pub locator: Value,
    pub text: String,
    pub text_hash: String,
    pub origin: ChunkOrigin,
    pub source_id: String,
    pub created_at: String,
}

impl AssetChunk {
    pub fn validate(&self) -> MindSpaceResult<()> {
        if self.schema_version != ASSET_SCHEMA_VERSION {
            return Err(MindSpaceError::InvalidModel(
                "unsupported asset chunk schema_version".to_owned(),
            ));
        }
        crate::ids::validate_id("chk", &self.chunk_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("chunk_id: {error}")))?;
        crate::ids::validate_id("ast", &self.asset_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("asset_id: {error}")))?;
        crate::ids::validate_id("src", &self.source_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("source_id: {error}")))?;
        if !is_hex64(&self.text_hash) {
            return Err(MindSpaceError::InvalidModel(
                "chunk text_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if self.text.trim().is_empty() {
            return Err(MindSpaceError::InvalidModel(
                "asset chunk text must not be empty".to_owned(),
            ));
        }
        if self.text.chars().count() > MAX_CHUNK_CHARS * 2 {
            return Err(MindSpaceError::InvalidModel(
                "asset chunk exceeds the bounded size".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetSourceLink {
    pub space_id: String,
    pub asset_id: String,
    pub source_id: String,
    pub chunk_id: Option<String>,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedChunk {
    pub page_number: Option<u32>,
    pub paragraph_index: Option<u32>,
    pub char_start: Option<u32>,
    pub char_end: Option<u32>,
    pub locator: Value,
    pub text: String,
    pub origin: ChunkOrigin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedDocument {
    pub mime_type: String,
    pub parse_status: ParseStatus,
    pub parser_name: String,
    pub parser_version: String,
    pub chunks: Vec<ParsedChunk>,
    pub metadata: Value,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetImportMode {
    Managed,
    ExternalReference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetImportOutcome {
    pub asset: Asset,
    pub import: AssetImport,
    pub deduplicated: bool,
    pub index_synced: bool,
    pub chunk_count: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetSearchHit {
    pub asset_id: String,
    pub original_filename: String,
    pub display_name: String,
    pub asset_kind: String,
    pub mime_type: String,
    pub content_hash: String,
    pub parse_status: String,
    pub chunk_id: Option<String>,
    pub chunk_index: Option<u32>,
    pub page_number: Option<u32>,
    pub paragraph_index: Option<u32>,
    pub source_id: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub match_kind: String,
    pub origin: Option<String>,
    pub locator: Option<Value>,
    pub available: bool,
    pub availability: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetSearchResponse {
    pub space_id: String,
    pub query: String,
    pub results: Vec<AssetSearchHit>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetPreview {
    pub asset: Asset,
    pub available: bool,
    pub availability: String,
    pub original_bytes: Option<Vec<u8>>,
    pub original_truncated: bool,
    pub chunks: Vec<AssetChunk>,
    pub chunks_truncated: bool,
    pub related_nodes: Vec<crate::model::Node>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetForgetOutcome {
    pub asset_id: String,
    pub content_hash: String,
    pub tombstone_id: String,
    pub status: String,
    pub already_forgotten: bool,
    pub original_removed: bool,
    pub derived_chunks_removed: usize,
    pub source_ids: Vec<String>,
    pub quarantined: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetRecoveryReport {
    pub examined: usize,
    pub completed: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// Validate and normalize a user-supplied original filename. The original
/// name is preserved (not translated), but path separators, hidden names and
/// control characters are refused so it is a single safe path component.
pub fn validate_original_filename(name: &str) -> MindSpaceResult<String> {
    if name.is_empty() || name.trim() != name {
        return Err(MindSpaceError::InvalidModel(
            "asset filename must be non-empty without leading/trailing whitespace".to_owned(),
        ));
    }
    if name.len() > MAX_ASSET_FILENAME_BYTES {
        return Err(MindSpaceError::InvalidModel(format!(
            "asset filename exceeds {MAX_ASSET_FILENAME_BYTES} bytes"
        )));
    }
    if name == "." || name == ".." || name.starts_with('.') || name.ends_with('.') {
        return Err(MindSpaceError::InvalidModel(
            "asset filename must not be hidden or a dot path".to_owned(),
        ));
    }
    if name
        .chars()
        .any(|ch| ch == '/' || ch == '\\' || ch == '\0' || ch.is_control())
    {
        return Err(MindSpaceError::InvalidModel(
            "asset filename must not contain path separators or control characters".to_owned(),
        ));
    }
    if name
        .chars()
        .any(|ch| matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(MindSpaceError::InvalidModel(
            "asset filename contains characters unsafe across platforms".to_owned(),
        ));
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return Err(MindSpaceError::InvalidModel(
            "asset filename uses a reserved device name".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

pub fn display_name_for(filename: &str) -> String {
    let trimmed = filename.trim();
    let short: String = trimmed.chars().take(MAX_ASSET_DISPLAY_CHARS).collect();
    if short.is_empty() {
        filename.to_owned()
    } else {
        short
    }
}

/// `<Resources>/Assets/<asset_id>/<original_filename>` relative to the Vault.
pub fn asset_relative_path(
    layout: VaultLayout,
    asset_id: &str,
    filename: &str,
) -> MindSpaceResult<String> {
    crate::ids::validate_id("ast", asset_id)
        .map_err(|error| MindSpaceError::InvalidModel(format!("asset_id: {error}")))?;
    validate_original_filename(filename)?;
    Ok(format!(
        "{}/{}/{}/{}",
        VaultSystemDir::Resources.dir_name(layout),
        ASSETS_SUBDIR,
        asset_id,
        filename
    ))
}

/// Check that a relative path is an original stored in the managed asset area
/// and extract its asset directory id.
pub fn asset_id_from_managed_path(rel: &str) -> Option<String> {
    let normalized = rel.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').collect();
    if segments.len() != 4 || segments[1] != ASSETS_SUBDIR {
        return None;
    }
    if VaultSystemDir::from_relative_top(segments[0]) != Some(VaultSystemDir::Resources) {
        return None;
    }
    let asset_id = segments[2];
    crate::ids::validate_id("ast", asset_id).ok()?;
    Some(asset_id.to_owned())
}

pub fn validate_asset_relative_path(path: &str) -> MindSpaceResult<()> {
    let normalized = path.replace('\\', "/");
    if normalized.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "managed asset path must not be empty".to_owned(),
        ));
    }
    if normalized.starts_with(".mindspace/") {
        return Ok(());
    }
    let validated = crate::memory_engine::path_safety::validate_relative_path(&normalized)
        .map_err(MindSpaceError::from)?;
    let text = validated.to_string_lossy().replace('\\', "/");
    if text.is_empty()
        || text
            .split('/')
            .any(|segment| segment.starts_with('.') || segment.is_empty())
    {
        return Err(MindSpaceError::InvalidModel(
            "managed asset path is not a safe Vault-relative path".to_owned(),
        ));
    }
    Ok(())
}

pub fn temp_relative_path(space_id: &str, import_id: &str) -> MindSpaceResult<String> {
    crate::ids::validate_id("imp", import_id)
        .map_err(|error| MindSpaceError::InvalidModel(format!("import_id: {error}")))?;
    crate::ids::validate_id("sp", space_id)
        .map_err(|error| MindSpaceError::InvalidModel(format!("space_id: {error}")))?;
    Ok(format!("{ASSET_TMP_SUBDIR}/{space_id}/{import_id}.part"))
}

pub fn source_kind_for_chunk(asset: &Asset) -> SourceKind {
    asset.asset_kind.source_kind()
}

pub fn locator_asset_id(locator: &Value) -> Option<&str> {
    locator.get("asset_id").and_then(Value::as_str)
}

pub fn locator_page(locator: &Value) -> Option<u64> {
    locator.get("page").and_then(Value::as_u64)
}

pub fn asset_kind_from_metadata(metadata: &Value) -> Option<&str> {
    metadata.get("format").and_then(Value::as_str)
}

/// Deterministic source identity for an asset-level (metadata) source.
pub fn asset_metadata_source_id(space_id: &str, asset_id: &str) -> MindSpaceResult<String> {
    crate::ids::deterministic_id(
        "src",
        "mkp-asset-metadata-source-v1",
        format!("{space_id}\0{asset_id}").as_bytes(),
    )
    .map_err(MindSpaceError::from)
}

/// Build the parsed-chunk rows and Source rows for one asset parse result.
#[allow(clippy::too_many_arguments)]
pub fn build_parse_rows(
    asset: &Asset,
    parsed: &ParsedDocument,
    now: &str,
) -> MindSpaceResult<(
    Vec<AssetChunk>,
    Vec<crate::model::Source>,
    Vec<AssetSourceLink>,
)> {
    let mut chunks = Vec::new();
    let mut sources = Vec::new();
    let mut links = Vec::new();

    // An asset-level Source always exists so image/scanned files retain a
    // traceable provenance row even when no text chunk can be extracted.
    let metadata_source_id = asset_metadata_source_id(&asset.space_id, &asset.asset_id)?;
    let metadata_locator = serde_json::json!({
        "asset_id": asset.asset_id,
        "kind": "asset_metadata",
        "filename": asset.original_filename,
        "mime_type": asset.mime_type,
        "asset_kind": asset.asset_kind.as_str(),
        "storage_kind": asset.storage_kind.as_str(),
        "size_bytes": asset.size_bytes,
        "content_hash": asset.content_hash,
        "parse_status": parsed.parse_status.as_str(),
        "parser": parsed.parser_name,
        "parser_version": parsed.parser_version,
    });
    sources.push(crate::model::Source {
        schema_version: 1,
        source_id: metadata_source_id.clone(),
        space_id: asset.space_id.clone(),
        kind: asset.asset_kind.source_kind(),
        locator: metadata_locator,
        content_hash: Some(asset.content_hash.clone()),
        artifact_ref: asset.storage_path.clone(),
        captured_at: now.to_owned(),
        evidence_level: EvidenceLevel::Observed,
        verification_note: Some(format!(
            "original bytes verified at import (BLAKE3 {}); {}",
            asset.content_hash, parsed.parser_name
        )),
        status: crate::model::SourceStatus::Active,
    });
    links.push(AssetSourceLink {
        space_id: asset.space_id.clone(),
        asset_id: asset.asset_id.clone(),
        source_id: metadata_source_id,
        chunk_id: None,
        role: "asset".to_owned(),
    });

    for (index, chunk) in parsed.chunks.iter().enumerate() {
        if index >= MAX_EXTRACTED_CHUNKS {
            break;
        }
        let text = chunk.text.trim();
        if text.is_empty() {
            continue;
        }
        let text_hash = crate::exchange::hash_bytes(text.as_bytes());
        let chunk_index = index as u32;
        let chunk_id = crate::ids::deterministic_id(
            "chk",
            "mkp-asset-chunk-v1",
            format!(
                "{}\0{}\0{}\0{}",
                asset.space_id, asset.asset_id, chunk_index, text_hash
            )
            .as_bytes(),
        )
        .map_err(MindSpaceError::from)?;
        let source_id = crate::ids::deterministic_id(
            "src",
            "mkp-asset-chunk-source-v1",
            format!("{}\0{}\0{}", asset.space_id, asset.asset_id, chunk_id).as_bytes(),
        )
        .map_err(MindSpaceError::from)?;
        let quote: String = text.chars().take(512).collect();
        let mut locator = chunk.locator.clone();
        if let Value::Object(map) = &mut locator {
            map.insert("asset_id".to_owned(), Value::String(asset.asset_id.clone()));
            map.insert("chunk_id".to_owned(), Value::String(chunk_id.clone()));
            map.insert("chunk_index".to_owned(), Value::from(chunk_index));
            map.insert(
                "filename".to_owned(),
                Value::String(asset.original_filename.clone()),
            );
            map.insert("text_hash".to_owned(), Value::String(text_hash.clone()));
            map.insert(
                "origin".to_owned(),
                Value::String(chunk.origin.as_str().to_owned()),
            );
            map.insert("quote".to_owned(), Value::String(quote));
        }
        let chunk_locator = locator.clone();
        sources.push(crate::model::Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: asset.space_id.clone(),
            kind: asset.asset_kind.source_kind(),
            locator,
            content_hash: Some(asset.content_hash.clone()),
            artifact_ref: asset.storage_path.clone(),
            captured_at: now.to_owned(),
            evidence_level: EvidenceLevel::Observed,
            verification_note: Some(format!(
                "text extracted from verified original bytes by {} v{}",
                parsed.parser_name, parsed.parser_version
            )),
            status: crate::model::SourceStatus::Active,
        });
        links.push(AssetSourceLink {
            space_id: asset.space_id.clone(),
            asset_id: asset.asset_id.clone(),
            source_id: source_id.clone(),
            chunk_id: Some(chunk_id.clone()),
            role: "chunk".to_owned(),
        });
        chunks.push(AssetChunk {
            schema_version: ASSET_SCHEMA_VERSION,
            chunk_id,
            asset_id: asset.asset_id.clone(),
            space_id: asset.space_id.clone(),
            chunk_index,
            page_number: chunk.page_number,
            paragraph_index: chunk.paragraph_index,
            char_start: chunk.char_start,
            char_end: chunk.char_end,
            locator: chunk_locator,
            text: text.to_owned(),
            text_hash,
            origin: chunk.origin,
            source_id,
            created_at: now.to_owned(),
        });
    }
    Ok((chunks, sources, links))
}

/// Collect the unique source ids associated with asset chunks.
pub fn unique_source_ids(chunks: &[AssetChunk]) -> HashSet<String> {
    chunks.iter().map(|chunk| chunk.source_id.clone()).collect()
}

/// Structured reason a referenced source file cannot be opened or hashed.
/// Keeping the I/O kind here lets callers distinguish permission failures from
/// missing files without parsing the OS diagnostic text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceFileErrorKind {
    NotFound,
    PermissionDenied,
    Symlink,
    NotRegular,
    TooLarge,
    Unreadable,
}

#[derive(Debug)]
struct SourceFileError {
    kind: SourceFileErrorKind,
    message: String,
}

impl SourceFileError {
    fn io(context: &str, error: std::io::Error) -> Self {
        let kind = match error.kind() {
            std::io::ErrorKind::NotFound => SourceFileErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied => SourceFileErrorKind::PermissionDenied,
            _ => SourceFileErrorKind::Unreadable,
        };
        Self {
            kind,
            message: format!("{context}: {error}"),
        }
    }
}

fn open_source_for_streaming_classified(path: &Path) -> Result<std::fs::File, SourceFileError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| SourceFileError::io("source file is unreadable", error))?;
    if metadata.file_type().is_symlink() {
        return Err(SourceFileError {
            kind: SourceFileErrorKind::Symlink,
            message: "source path is a symbolic link; refusing to follow it".to_owned(),
        });
    }
    if !metadata.is_file() {
        return Err(SourceFileError {
            kind: SourceFileErrorKind::NotRegular,
            message: "source path is not a regular file".to_owned(),
        });
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .map_err(|error| SourceFileError::io("source file cannot be opened", error))?;
    let opened = file
        .metadata()
        .map_err(|error| SourceFileError::io("source metadata is unreadable", error))?;
    if !opened.is_file() {
        return Err(SourceFileError {
            kind: SourceFileErrorKind::NotRegular,
            message: "source path is not a regular file".to_owned(),
        });
    }
    Ok(file)
}

/// Detect a regular source file without following symlinks (platform-aware).
pub fn open_source_for_streaming(path: &Path) -> Result<std::fs::File, String> {
    open_source_for_streaming_classified(path).map_err(|error| error.message)
}

/// Read a bounded prefix of a regular file without following symlinks.
pub fn read_prefix(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut file = open_source_for_streaming(path)?;
    let mut buffer = vec![0u8; max_bytes];
    let mut filled = 0usize;
    while filled < max_bytes {
        let read = std::io::Read::read(&mut file, &mut buffer[filled..])
            .map_err(|error| format!("source file is unreadable: {error}"))?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buffer.truncate(filled);
    Ok(buffer)
}

/// Hash a regular file with a strict byte bound, never following symlinks.
pub fn hash_file_bounded(path: &Path, max_bytes: u64) -> Result<(String, u64), String> {
    hash_file_bounded_classified(path, max_bytes).map_err(|error| error.message)
}

fn hash_file_bounded_classified(
    path: &Path,
    max_bytes: u64,
) -> Result<(String, u64), SourceFileError> {
    let mut file = open_source_for_streaming_classified(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer)
            .map_err(|error| SourceFileError::io("source file is unreadable", error))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Err(SourceFileError {
                kind: SourceFileErrorKind::TooLarge,
                message: format!("file exceeds the {max_bytes} byte limit"),
            });
        }
        hasher.update(&buffer[..read]);
    }
    Ok((hasher.finalize().to_hex().to_string(), total))
}

/// Copy a regular file into a freshly created temporary path while hashing,
/// bounded by `max_bytes`. Returns `(hash, size)`.
pub fn copy_to_temp_bounded(
    source: &Path,
    temp: &Path,
    max_bytes: u64,
) -> Result<(String, u64), String> {
    let mut input = open_source_for_streaming(source)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|error| format!("temporary import file cannot be created: {error}"))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    let result: Result<u64, String> = (|| {
        loop {
            let read = std::io::Read::read(&mut input, &mut buffer)
                .map_err(|error| format!("source file is unreadable: {error}"))?;
            if read == 0 {
                break;
            }
            total = total.saturating_add(read as u64);
            if total > max_bytes {
                return Err(format!("file exceeds the {max_bytes} byte limit"));
            }
            hasher.update(&buffer[..read]);
            std::io::Write::write_all(&mut output, &buffer[..read])
                .map_err(|error| format!("temporary import file write failed: {error}"))?;
        }
        output
            .sync_all()
            .map_err(|error| format!("temporary import file sync failed: {error}"))?;
        Ok(total)
    })();
    match result {
        Ok(total) => Ok((hasher.finalize().to_hex().to_string(), total)),
        Err(error) => {
            drop(output);
            let _ = std::fs::remove_file(temp);
            Err(error)
        }
    }
}

/// Verify the on-disk storage state for one asset without modifying state.
/// Returns `(state_code, available, detail)`.
pub fn inspect_asset_storage(
    asset: &Asset,
    vault: &crate::vault::Vault,
) -> (String, bool, Option<String>) {
    match asset.storage_kind {
        AssetStorageKind::Managed => {
            let Some(path) = asset.storage_path.as_deref() else {
                return (
                    "mismatch".to_owned(),
                    false,
                    Some("managed asset has no storage_path".to_owned()),
                );
            };
            let absolute = match vault.absolute_for_relative(path) {
                Ok(path) => path,
                Err(error) => {
                    return ("mismatch".to_owned(), false, Some(error.to_string()));
                }
            };
            match crate::memory_engine::path_safety::read_regular_nofollow(
                &absolute,
                MAX_ASSET_BYTES,
            ) {
                Ok(bytes) => {
                    let actual = crate::exchange::hash_bytes(&bytes);
                    if actual == asset.content_hash && bytes.len() as u64 == asset.size_bytes {
                        ("present".to_owned(), true, None)
                    } else {
                        (
                            "mismatch".to_owned(),
                            false,
                            Some(format!(
                                "original bytes do not match the recorded hash (actual {actual})"
                            )),
                        )
                    }
                }
                Err(error) => {
                    let unavailable_kind = matches!(
                        &error,
                        crate::memory_engine::path_safety::PathSafetyError::Inspect { source, .. }
                            | crate::memory_engine::path_safety::PathSafetyError::Io { source, .. }
                            if source.kind() == std::io::ErrorKind::PermissionDenied
                    );
                    let missing = matches!(
                        &error,
                        crate::memory_engine::path_safety::PathSafetyError::Inspect { source, .. }
                            | crate::memory_engine::path_safety::PathSafetyError::Io { source, .. }
                            if source.kind() == std::io::ErrorKind::NotFound
                    );
                    if missing {
                        (
                            "missing".to_owned(),
                            false,
                            Some("original file is missing from the Vault".to_owned()),
                        )
                    } else if unavailable_kind {
                        (
                            "permission_denied".to_owned(),
                            false,
                            Some(format!("original file is unreadable: {error}")),
                        )
                    } else {
                        (
                            "unreadable".to_owned(),
                            false,
                            Some(format!("original file is unreadable: {error}")),
                        )
                    }
                }
            }
        }
        AssetStorageKind::External => {
            let Some(path) = asset.source_locator.get("path").and_then(Value::as_str) else {
                return (
                    "external_missing".to_owned(),
                    false,
                    Some("external reference has no recorded path".to_owned()),
                );
            };
            let path = Path::new(path);
            match hash_file_bounded_classified(path, MAX_ASSET_BYTES) {
                Ok((actual, size)) if actual == asset.content_hash && size == asset.size_bytes => {
                    ("external_present".to_owned(), true, None)
                }
                Ok((actual, _)) => (
                    "external_changed".to_owned(),
                    false,
                    Some(format!(
                        "external file changed since reference (current hash {actual})"
                    )),
                ),
                Err(error) => {
                    let state_code = match error.kind {
                        SourceFileErrorKind::Symlink | SourceFileErrorKind::NotRegular => {
                            "external_changed"
                        }
                        SourceFileErrorKind::NotFound => "external_missing",
                        SourceFileErrorKind::PermissionDenied => "external_permission_denied",
                        SourceFileErrorKind::TooLarge | SourceFileErrorKind::Unreadable => {
                            "external_unreadable"
                        }
                    };
                    (
                        state_code.to_owned(),
                        false,
                        Some(format!("external file is unavailable: {}", error.message)),
                    )
                }
            }
        }
    }
}
