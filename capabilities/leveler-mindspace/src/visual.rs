//! MindSpace R4.1 model-native vision & OCR records.
//!
//! Vision/OCR output is *derived evidence*: the host renders or selects the
//! input image, binds asset/page identity and provenance, validates the
//! model's structured answer, and owns every source/chunk identifier. Model
//! text never becomes `verified` and never decides asset, page or source
//! identity. Parsing/storage here is pure; provider calls live in the product
//! composition root that reuses the shared Provider Runtime.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{MindSpaceError, MindSpaceResult};

pub const VISUAL_SCHEMA_VERSION: u32 = 1;
pub const VISUAL_PROMPT_VERSION_OCR: &str = "mindspace-visual-ocr-v1";
pub const VISUAL_PROMPT_VERSION_UNDERSTAND: &str = "mindspace-visual-understand-v1";
pub const VISUAL_RENDER_VERSION: &str = "media-pdf-render-v1";
pub const VISUAL_VALIDATION_MODEL_DERIVED: &str = "model_derived";

pub const MAX_VISUAL_QUESTION_CHARS: usize = 500;
pub const MAX_VISUAL_TEXT_CHARS: usize = 64_000;
pub const MAX_VISUAL_DESCRIPTION_CHARS: usize = 16_000;
pub const MAX_VISUAL_LIST_ITEMS: usize = 100;
pub const MAX_VISUAL_ITEM_CHARS: usize = 2_000;
pub const MAX_VISUAL_ELEMENTS: usize = 100;
pub const MAX_VISUAL_PAGE_NUMBER: u32 = 2000;
pub const MAX_VISUAL_RESULT_BYTES: usize = 256 * 1024;

pub const ERROR_MODEL_VISION_UNSUPPORTED: &str = "MODEL_VISION_UNSUPPORTED";
pub const ERROR_MODEL_VISION_TRANSPORT_UNAVAILABLE: &str = "MODEL_VISION_TRANSPORT_UNAVAILABLE";
pub const ERROR_VISUAL_OUTPUT_SCHEMA_INVALID: &str = "VISUAL_OUTPUT_SCHEMA_INVALID";
pub const ERROR_VISUAL_OUTPUT_INVALID: &str = "VISUAL_OUTPUT_INVALID";
pub const ERROR_VISUAL_ASSET_UNAVAILABLE: &str = "VISUAL_ASSET_UNAVAILABLE";
pub const ERROR_VISUAL_ASSET_STALE: &str = "VISUAL_ASSET_STALE";
pub const ERROR_VISUAL_UNKNOWN_REMOTE_REQUIRES_CONFIRMATION: &str =
    "VISUAL_UNKNOWN_REMOTE_RESULT_REQUIRES_CONFIRMATION";
pub const ERROR_VISUAL_BUDGET_EXCEEDED: &str = "VISUAL_BUDGET_EXCEEDED";
pub const ERROR_VISUAL_PDF_RENDER_FAILED: &str = "VISUAL_PDF_RENDER_FAILED";
pub const ERROR_VISUAL_IMAGE_PREP_FAILED: &str = "VISUAL_IMAGE_PREP_FAILED";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualAnalysisKind {
    Ocr,
    Understand,
}

impl VisualAnalysisKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ocr => "ocr",
            Self::Understand => "understand",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "ocr" => Ok(Self::Ocr),
            "understand" => Ok(Self::Understand),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown visual analysis kind: {other}"
            ))),
        }
    }

    pub fn prompt_version(self) -> &'static str {
        match self {
            Self::Ocr => VISUAL_PROMPT_VERSION_OCR,
            Self::Understand => VISUAL_PROMPT_VERSION_UNDERSTAND,
        }
    }

    pub fn chunk_origin(self) -> crate::asset::ChunkOrigin {
        match self {
            Self::Ocr => crate::asset::ChunkOrigin::Ocr,
            Self::Understand => crate::asset::ChunkOrigin::ModelDescription,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualAnalysisStatus {
    Pending,
    WaitingForConsent,
    Running,
    Completed,
    Failed,
    Cancelled,
    UnknownRemoteResult,
    Interrupted,
    SkippedTextLayer,
    Superseded,
}

impl VisualAnalysisStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::WaitingForConsent => "waiting_for_consent",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::UnknownRemoteResult => "unknown_remote_result",
            Self::Interrupted => "interrupted",
            Self::SkippedTextLayer => "skipped_text_layer",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "waiting_for_consent" => Ok(Self::WaitingForConsent),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "unknown_remote_result" => Ok(Self::UnknownRemoteResult),
            "interrupted" => Ok(Self::Interrupted),
            "skipped_text_layer" => Ok(Self::SkippedTextLayer),
            "superseded" => Ok(Self::Superseded),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown visual analysis status: {other}"
            ))),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Failed
                | Self::Cancelled
                | Self::UnknownRemoteResult
                | Self::SkippedTextLayer
                | Self::Superseded
        )
    }
}

/// One observed element described by the model. `kind` is a closed vocabulary
/// so structured output cannot smuggle arbitrary shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualElement {
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub detail: String,
}

/// The versioned structured output a vision model may return for one image or
/// page. The host adds asset/page/source/provider provenance outside this
/// payload; the model never supplies identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualModelOutput {
    #[serde(default)]
    pub visible_text: String,
    pub has_readable_text: bool,
    #[serde(default)]
    pub text_regions: Vec<String>,
    #[serde(default)]
    pub visual_description: String,
    #[serde(default)]
    pub elements: Vec<VisualElement>,
    #[serde(default)]
    pub interpretations: Vec<String>,
    #[serde(default)]
    pub unknowns: Vec<String>,
    #[serde(default)]
    pub unreadable_regions: Vec<String>,
    #[serde(default)]
    pub answer: Option<String>,
}

/// Validation failure carries a stable error code and a bounded message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualOutputError {
    pub code: &'static str,
    pub message: String,
}

impl VisualOutputError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: ERROR_VISUAL_OUTPUT_INVALID,
            message: message.into(),
        }
    }

    fn schema(message: impl Into<String>) -> Self {
        Self {
            code: ERROR_VISUAL_OUTPUT_SCHEMA_INVALID,
            message: message.into(),
        }
    }
}

fn validate_text_value(
    field: &str,
    value: &str,
    max_chars: usize,
) -> Result<(), VisualOutputError> {
    if value.chars().count() > max_chars {
        return Err(VisualOutputError::schema(format!(
            "{field} exceeds {max_chars} characters"
        )));
    }
    if value
        .chars()
        .any(|ch| ch == '\0' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')))
    {
        return Err(VisualOutputError::invalid(format!(
            "{field} contains control characters"
        )));
    }
    Ok(())
}

fn validate_string_list(
    field: &str,
    values: &[String],
    max_items: usize,
    max_chars: usize,
) -> Result<(), VisualOutputError> {
    if values.len() > max_items {
        return Err(VisualOutputError::schema(format!(
            "{field} exceeds {max_items} items"
        )));
    }
    for value in values {
        validate_text_value(field, value, max_chars)?;
    }
    Ok(())
}

fn trim_string_list(values: &mut Vec<String>) {
    values.retain(|value| !value.trim().is_empty());
    for value in values {
        let trimmed = value.trim();
        if trimmed.len() != value.len() {
            *value = trimmed.to_owned();
        }
    }
}

/// Validate and normalize one model answer for the requested kind. An empty
/// OCR result with `has_readable_text = false` is a valid observation; an
/// inconsistent or blank understanding result is rejected instead of being
/// presented as content.
pub fn validate_visual_output(
    kind: VisualAnalysisKind,
    mut output: VisualModelOutput,
) -> Result<VisualModelOutput, VisualOutputError> {
    validate_text_value("visible_text", &output.visible_text, MAX_VISUAL_TEXT_CHARS)?;
    validate_text_value(
        "visual_description",
        &output.visual_description,
        MAX_VISUAL_DESCRIPTION_CHARS,
    )?;
    if let Some(answer) = &output.answer {
        validate_text_value("answer", answer, MAX_VISUAL_TEXT_CHARS)?;
    }
    validate_string_list(
        "text_regions",
        &output.text_regions,
        MAX_VISUAL_LIST_ITEMS,
        MAX_VISUAL_TEXT_CHARS,
    )?;
    validate_string_list(
        "interpretations",
        &output.interpretations,
        MAX_VISUAL_LIST_ITEMS,
        MAX_VISUAL_ITEM_CHARS,
    )?;
    validate_string_list(
        "unknowns",
        &output.unknowns,
        MAX_VISUAL_LIST_ITEMS,
        MAX_VISUAL_ITEM_CHARS,
    )?;
    validate_string_list(
        "unreadable_regions",
        &output.unreadable_regions,
        MAX_VISUAL_LIST_ITEMS,
        MAX_VISUAL_ITEM_CHARS,
    )?;
    if output.elements.len() > MAX_VISUAL_ELEMENTS {
        return Err(VisualOutputError::schema(format!(
            "elements exceeds {MAX_VISUAL_ELEMENTS} items"
        )));
    }
    for element in &mut output.elements {
        let kind_value = element.kind.trim().to_ascii_lowercase();
        if !matches!(
            kind_value.as_str(),
            "text"
                | "table"
                | "diagram_node"
                | "diagram_edge"
                | "chart"
                | "object"
                | "ui_control"
                | "screenshot"
                | "other"
        ) {
            return Err(VisualOutputError::invalid(format!(
                "element kind `{}` is not in the allowed vocabulary",
                element.kind
            )));
        }
        element.kind = kind_value;
        validate_text_value("element.label", &element.label, MAX_VISUAL_ITEM_CHARS)?;
        validate_text_value("element.detail", &element.detail, MAX_VISUAL_ITEM_CHARS)?;
        element.label = element.label.trim().to_owned();
        element.detail = element.detail.trim().to_owned();
    }

    output.visible_text = output.visible_text.trim().to_owned();
    output.visual_description = output.visual_description.trim().to_owned();
    output.answer = output
        .answer
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    trim_string_list(&mut output.text_regions);
    trim_string_list(&mut output.interpretations);
    trim_string_list(&mut output.unknowns);
    trim_string_list(&mut output.unreadable_regions);

    if output.has_readable_text && output.visible_text.is_empty() {
        return Err(VisualOutputError::invalid(
            "has_readable_text is true but visible_text is empty",
        ));
    }
    if !output.has_readable_text && !output.visible_text.is_empty() {
        return Err(VisualOutputError::invalid(
            "has_readable_text is false but visible_text is not empty",
        ));
    }
    match kind {
        VisualAnalysisKind::Ocr => {
            if !output.has_readable_text
                && output.visible_text.is_empty()
                && output.unreadable_regions.is_empty()
                && output.unknowns.is_empty()
            {
                // Legitimate: the model reports the image contains no readable
                // text. Provenance/status records this as model-derived.
            }
            // Some models fill every optional schema field even when no
            // question was asked; an unrequested OCR answer is not content we
            // present, so drop it rather than rejecting otherwise valid OCR.
            output.answer = None;
        }
        VisualAnalysisKind::Understand => {
            let any_content = !output.visible_text.is_empty()
                || !output.visual_description.is_empty()
                || !output.elements.is_empty()
                || !output.interpretations.is_empty()
                || !output.unknowns.is_empty()
                || output.answer.is_some();
            if !any_content {
                return Err(VisualOutputError::invalid(
                    "blank image-understanding output is not a valid result",
                ));
            }
            if output.visible_text.is_empty() && !output.has_readable_text {
                // fine: image may contain no text.
            } else if output.has_readable_text && output.visible_text.is_empty() {
                return Err(VisualOutputError::invalid(
                    "has_readable_text is true but visible_text is empty",
                ));
            }
        }
    }
    let encoded = serde_json::to_vec(&output).map_err(|error| {
        VisualOutputError::schema(format!("output is not serializable: {error}"))
    })?;
    if encoded.len() > MAX_VISUAL_RESULT_BYTES {
        return Err(VisualOutputError::schema(format!(
            "encoded output exceeds {MAX_VISUAL_RESULT_BYTES} bytes"
        )));
    }
    Ok(output)
}

/// Parse and validate a raw JSON model answer against the versioned schema.
pub fn parse_visual_output(
    kind: VisualAnalysisKind,
    raw: &str,
) -> Result<VisualModelOutput, VisualOutputError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| VisualOutputError::schema(format!("invalid JSON: {error}")))?;
    let output: VisualModelOutput = serde_json::from_value(value)
        .map_err(|error| VisualOutputError::schema(format!("invalid schema: {error}")))?;
    validate_visual_output(kind, output)
}

/// Model-reported token usage and latency for one visual analysis record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualUsage {
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    /// Only set when the provider reported usage and the route declares a
    /// price; never inferred from an estimate.
    #[serde(default)]
    pub estimated_cost_usd_micros: Option<u64>,
    #[serde(default)]
    pub latency_ms: u64,
}

impl VisualUsage {
    pub fn add_call(
        &mut self,
        input_tokens: u64,
        output_tokens: u64,
        cached_input_tokens: u64,
        cache_creation_input_tokens: u64,
        latency_ms: u64,
        cost_usd_micros: Option<u64>,
    ) {
        let first_call = self.requests == 0;
        self.requests = self.requests.saturating_add(1);
        self.input_tokens = self.input_tokens.saturating_add(input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
        self.cached_input_tokens = self.cached_input_tokens.saturating_add(cached_input_tokens);
        self.cache_creation_input_tokens = self
            .cache_creation_input_tokens
            .saturating_add(cache_creation_input_tokens);
        self.total_tokens = self
            .total_tokens
            .saturating_add(input_tokens + output_tokens);
        self.latency_ms = self.latency_ms.saturating_add(latency_ms);
        self.estimated_cost_usd_micros = if first_call {
            cost_usd_micros
        } else {
            match (self.estimated_cost_usd_micros, cost_usd_micros) {
                (Some(total), Some(cost)) => Some(total.saturating_add(cost)),
                (None, _) | (_, None) => None,
            }
        };
    }
}

/// Durable per-page/per-kind visual analysis journal row. One row is one
/// config-keyed run; `analysis_id` is deterministic so repeated requests
/// collapse onto the same row instead of creating a second task engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualAnalysis {
    pub schema_version: u32,
    pub analysis_id: String,
    pub task_id: String,
    pub space_id: String,
    pub asset_id: String,
    pub asset_content_hash: String,
    pub page_number: Option<u32>,
    pub page_identity: String,
    pub kind: VisualAnalysisKind,
    pub provider: String,
    pub model: String,
    pub prompt_version: String,
    pub result_schema_version: u32,
    pub options_hash: String,
    pub question: Option<String>,
    pub run_index: u32,
    pub attempt: u32,
    pub status: VisualAnalysisStatus,
    pub validation_status: String,
    pub consent_scope: Option<String>,
    pub consented_at: Option<String>,
    pub request_dispatched: bool,
    pub cancel_requested: bool,
    pub remote_result_unknown: bool,
    pub input_sha256: Option<String>,
    pub input_bytes: Option<u64>,
    pub input_meta: Value,
    pub result: Option<VisualModelOutput>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub usage: VisualUsage,
    pub index_state: String,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
}

impl VisualAnalysis {
    pub fn validate(&self) -> MindSpaceResult<()> {
        if self.schema_version != VISUAL_SCHEMA_VERSION {
            return Err(MindSpaceError::InvalidModel(format!(
                "unsupported visual analysis schema_version: {}",
                self.schema_version
            )));
        }
        crate::ids::validate_id("vsa", &self.analysis_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("analysis_id: {error}")))?;
        crate::ids::validate_id("vst", &self.task_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("task_id: {error}")))?;
        crate::ids::validate_id("sp", &self.space_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("space_id: {error}")))?;
        crate::ids::validate_id("ast", &self.asset_id)
            .map_err(|error| MindSpaceError::InvalidModel(format!("asset_id: {error}")))?;
        if !is_hex64(&self.asset_content_hash) {
            return Err(MindSpaceError::InvalidModel(
                "asset_content_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if self.page_identity.trim().is_empty() || self.page_identity.len() > 64 {
            return Err(MindSpaceError::InvalidModel(
                "page_identity must be a bounded non-empty string".to_owned(),
            ));
        }
        if let Some(page) = self.page_number
            && (page == 0 || page > MAX_VISUAL_PAGE_NUMBER)
        {
            return Err(MindSpaceError::InvalidModel(format!(
                "page_number must be in 1..={MAX_VISUAL_PAGE_NUMBER}"
            )));
        }
        for (field, value) in [
            ("provider", &self.provider),
            ("model", &self.model),
            ("prompt_version", &self.prompt_version),
            ("validation_status", &self.validation_status),
            ("index_state", &self.index_state),
        ] {
            if value.trim().is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
                return Err(MindSpaceError::InvalidModel(format!(
                    "{field} must be a bounded non-empty string"
                )));
            }
        }
        if self.result_schema_version != VISUAL_SCHEMA_VERSION {
            return Err(MindSpaceError::InvalidModel(
                "result_schema_version must match the visual schema version".to_owned(),
            ));
        }
        if !is_hex64(&self.options_hash) {
            return Err(MindSpaceError::InvalidModel(
                "options_hash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if let Some(question) = &self.question
            && (question.chars().count() > MAX_VISUAL_QUESTION_CHARS
                || question.chars().any(char::is_control))
        {
            return Err(MindSpaceError::InvalidModel(
                "question is too long or contains control characters".to_owned(),
            ));
        }
        if self.run_index == 0 {
            return Err(MindSpaceError::InvalidModel(
                "run_index must be >= 1".to_owned(),
            ));
        }
        if let Some(hash) = &self.input_sha256
            && !is_hex64(hash)
        {
            return Err(MindSpaceError::InvalidModel(
                "input_sha256 must be 64 lowercase hex characters".to_owned(),
            ));
        }
        if let Some(code) = &self.error_code
            && (code.trim().is_empty() || code.len() > 128 || code.chars().any(char::is_control))
        {
            return Err(MindSpaceError::InvalidModel(
                "error_code must be a bounded non-empty string".to_owned(),
            ));
        }
        if let Some(message) = &self.error_message
            && (message.len() > 4096 || message.chars().any(|ch| ch == '\0'))
        {
            return Err(MindSpaceError::InvalidModel(
                "error_message exceeds the bounded size".to_owned(),
            ));
        }
        if matches!(
            self.status,
            VisualAnalysisStatus::Completed | VisualAnalysisStatus::Superseded
        ) && self.result.is_none()
        {
            return Err(MindSpaceError::InvalidModel(
                "completed visual analysis requires a result".to_owned(),
            ));
        }
        if let Some(result) = &self.result {
            validate_visual_output(self.kind, result.clone()).map_err(|error| {
                MindSpaceError::InvalidModel(format!(
                    "visual analysis result is invalid ({}): {}",
                    error.code, error.message
                ))
            })?;
        }
        Ok(())
    }

    /// Canonical human-readable provenance label for sources/chunks.
    pub fn provenance_note(&self) -> String {
        format!(
            "model-derived ({}) by {}/{} using {} v{}; not manually verified",
            self.kind.as_str(),
            self.provider,
            self.model,
            self.prompt_version,
            self.result_schema_version
        )
    }

    /// Deterministic key used for deduplication of identical configuration.
    #[allow(clippy::too_many_arguments)]
    pub fn config_key(
        space_id: &str,
        asset_id: &str,
        asset_content_hash: &str,
        page_identity: &str,
        kind: VisualAnalysisKind,
        provider: &str,
        model: &str,
        prompt_version: &str,
        result_schema_version: u32,
        options_hash: &str,
        question: Option<&str>,
        run_index: u32,
    ) -> String {
        let question = question.map(str::trim).filter(|value| !value.is_empty());
        format!(
            "{space_id}\0{asset_id}\0{asset_content_hash}\0{page_identity}\0{}\0{provider}\0{model}\0{prompt_version}\0{result_schema_version}\0{options_hash}\0{}\0{run_index}",
            kind.as_str(),
            question.unwrap_or("")
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn deterministic_id(
        space_id: &str,
        asset_id: &str,
        asset_content_hash: &str,
        page_identity: &str,
        kind: VisualAnalysisKind,
        provider: &str,
        model: &str,
        prompt_version: &str,
        result_schema_version: u32,
        options_hash: &str,
        question: Option<&str>,
        run_index: u32,
    ) -> MindSpaceResult<String> {
        let key = Self::config_key(
            space_id,
            asset_id,
            asset_content_hash,
            page_identity,
            kind,
            provider,
            model,
            prompt_version,
            result_schema_version,
            options_hash,
            question,
            run_index,
        );
        crate::ids::deterministic_id("vsa", "mkp-visual-analysis-v1", key.as_bytes())
            .map_err(MindSpaceError::from)
    }

    /// Whether two records describe the same configured analysis target/model
    /// (ignoring run index/attempt/status).
    pub fn same_config(&self, other: &VisualAnalysis) -> bool {
        self.space_id == other.space_id
            && self.asset_id == other.asset_id
            && self.asset_content_hash == other.asset_content_hash
            && self.page_identity == other.page_identity
            && self.kind == other.kind
            && self.provider == other.provider
            && self.model == other.model
            && self.prompt_version == other.prompt_version
            && self.result_schema_version == other.result_schema_version
            && self.options_hash == other.options_hash
            && self.question.as_deref().map(str::trim) == other.question.as_deref().map(str::trim)
    }
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Normalize and hash user options that affect the model request. The render
/// version is included so a renderer change is an explicit new cache key.
pub fn visual_options_hash(
    kind: VisualAnalysisKind,
    question: Option<&str>,
    render_scale: u32,
    processing_version: &str,
) -> String {
    let question = question.map(str::trim).filter(|value| !value.is_empty());
    let input = format!(
        "{}\0{}\0{}\0{}\0{}",
        kind.as_str(),
        kind.prompt_version(),
        question.unwrap_or(""),
        render_scale,
        processing_version
    );
    crate::exchange::hash_bytes(input.as_bytes())
}

/// Build the scoreable/searchable text for one completed result.
pub fn visual_result_text(kind: VisualAnalysisKind, output: &VisualModelOutput) -> String {
    match kind {
        VisualAnalysisKind::Ocr => output.visible_text.clone(),
        VisualAnalysisKind::Understand => {
            let mut sections: Vec<String> = Vec::new();
            if !output.visible_text.is_empty() {
                sections.push(format!("可见文字:\n{}", output.visible_text));
            }
            if !output.visual_description.is_empty() {
                sections.push(format!("视觉描述:\n{}", output.visual_description));
            }
            if !output.elements.is_empty() {
                let mut lines = Vec::new();
                for element in &output.elements {
                    if element.detail.is_empty() {
                        lines.push(format!("- {}: {}", element.kind, element.label));
                    } else {
                        lines.push(format!(
                            "- {}: {} — {}",
                            element.kind, element.label, element.detail
                        ));
                    }
                }
                sections.push(format!("视觉元素:\n{}", lines.join("\n")));
            }
            if !output.interpretations.is_empty() {
                sections.push(format!(
                    "模型解释（未经确认）:\n- {}",
                    output.interpretations.join("\n- ")
                ));
            }
            if !output.unknowns.is_empty() {
                sections.push(format!("无法确认:\n- {}", output.unknowns.join("\n- ")));
            }
            if !output.unreadable_regions.is_empty() {
                sections.push(format!(
                    "无法辨认区域:\n- {}",
                    output.unreadable_regions.join("\n- ")
                ));
            }
            if let Some(answer) = &output.answer {
                sections.push(format!("对问题的回答（模型生成）:\n{answer}"));
            }
            sections.join("\n\n")
        }
    }
}

/// Split text into bounded chunks on paragraph/sentence boundaries. Mirrors the
/// R4 parser shaping so search/index limits stay consistent.
fn split_visual_text(text: &str) -> Vec<(String, u32, u32)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < chars.len() {
        if out.len() >= crate::asset::MAX_EXTRACTED_CHUNKS {
            break;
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
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            out.push((trimmed.to_owned(), offset as u32, (offset + take) as u32));
        }
        offset += take;
    }
    out
}

/// Whether a stored asset chunk is a derived visual chunk for the given page
/// and kind (used when replacing an earlier run's searchable text).
pub fn chunk_is_visual_for(
    chunk: &crate::asset::AssetChunk,
    kind: VisualAnalysisKind,
    page_identity: &str,
) -> bool {
    let locator = &chunk.locator;
    locator.get("origin_kind").and_then(Value::as_str) == Some("visual")
        && locator.get("visual_kind").and_then(Value::as_str) == Some(kind.as_str())
        && locator.get("visual_page").and_then(Value::as_str) == Some(page_identity)
}

/// Build host-owned chunk/source rows for a validated visual result. All IDs
/// are deterministic and derived by the host; the model supplied none.
pub fn build_visual_rows(
    asset: &crate::asset::Asset,
    analysis: &VisualAnalysis,
    output: &VisualModelOutput,
    now: &str,
    base_chunk_index: u32,
) -> MindSpaceResult<(
    Vec<crate::asset::AssetChunk>,
    Vec<crate::model::Source>,
    Vec<crate::asset::AssetSourceLink>,
)> {
    let text = visual_result_text(analysis.kind, output);
    let mut chunks = Vec::new();
    let mut sources = Vec::new();
    let mut links = Vec::new();
    if text.trim().is_empty() {
        return Ok((chunks, sources, links));
    }
    let segments = split_visual_text(&text);
    for (segment_index, (segment_text, char_start, char_end)) in segments.into_iter().enumerate() {
        let text_hash = crate::exchange::hash_bytes(segment_text.as_bytes());
        let chunk_index = base_chunk_index.saturating_add(segment_index as u32);
        let chunk_id = crate::ids::deterministic_id(
            "chk",
            "mkp-visual-chunk-v1",
            format!(
                "{}\0{}\0{}\0{}\0{}",
                asset.space_id, asset.asset_id, analysis.analysis_id, segment_index, text_hash
            )
            .as_bytes(),
        )
        .map_err(MindSpaceError::from)?;
        let source_id = crate::ids::deterministic_id(
            "src",
            "mkp-visual-chunk-source-v1",
            format!(
                "{}\0{}\0{}\0{}",
                asset.space_id, asset.asset_id, analysis.analysis_id, chunk_id
            )
            .as_bytes(),
        )
        .map_err(MindSpaceError::from)?;
        let quote: String = segment_text.chars().take(512).collect();
        let mut locator = json!({
            "kind": if analysis.kind == VisualAnalysisKind::Ocr { "visual_ocr" } else { "visual_description" },
            "origin_kind": "visual",
            "visual_kind": analysis.kind.as_str(),
            "visual_page": analysis.page_identity,
            "analysis_id": analysis.analysis_id,
            "task_id": analysis.task_id,
            "run_index": analysis.run_index,
            "provider": analysis.provider,
            "model": analysis.model,
            "prompt_version": analysis.prompt_version,
            "result_schema_version": analysis.result_schema_version,
            "validation_status": analysis.validation_status,
            "model_derived": true,
            "asset_id": asset.asset_id,
            "chunk_id": chunk_id,
            "chunk_index": chunk_index,
            "filename": asset.original_filename,
            "text_hash": text_hash,
            "origin": analysis.kind.chunk_origin().as_str(),
            "quote": quote,
            "segment": segment_index,
            "char_start": char_start,
            "char_end": char_end,
        });
        if let Some(page) = analysis.page_number {
            locator["page"] = json!(page);
        }
        if let Some(file_sha) = &analysis.input_sha256 {
            locator["input_sha256"] = json!(file_sha);
        }
        let chunk_locator = locator.clone();
        sources.push(crate::model::Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: asset.space_id.clone(),
            kind: crate::asset::source_kind_for_chunk(asset),
            locator,
            content_hash: Some(asset.content_hash.clone()),
            artifact_ref: asset.storage_path.clone(),
            captured_at: now.to_owned(),
            evidence_level: crate::model::EvidenceLevel::Claimed,
            verification_note: Some(format!(
                "{}; original asset hash {}; page identity {}",
                analysis.provenance_note(),
                asset.content_hash,
                analysis.page_identity
            )),
            status: crate::model::SourceStatus::Active,
        });
        links.push(crate::asset::AssetSourceLink {
            space_id: asset.space_id.clone(),
            asset_id: asset.asset_id.clone(),
            source_id: source_id.clone(),
            chunk_id: Some(chunk_id.clone()),
            role: "visual_chunk".to_owned(),
        });
        chunks.push(crate::asset::AssetChunk {
            schema_version: crate::asset::ASSET_SCHEMA_VERSION,
            chunk_id,
            asset_id: asset.asset_id.clone(),
            space_id: asset.space_id.clone(),
            chunk_index,
            page_number: analysis.page_number,
            paragraph_index: None,
            char_start: Some(char_start),
            char_end: Some(char_end),
            locator: chunk_locator,
            text: segment_text,
            text_hash,
            origin: analysis.kind.chunk_origin(),
            source_id,
            created_at: now.to_owned(),
        });
    }
    Ok((chunks, sources, links))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualCompleteOutcome {
    pub analysis: VisualAnalysis,
    pub chunks: Vec<crate::asset::AssetChunk>,
    pub sources: Vec<crate::model::Source>,
    pub index_synced: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualRecoveryReport {
    pub unknown_remote: Vec<String>,
    pub interrupted: Vec<String>,
    pub index_resynced: Vec<String>,
    pub failed: Vec<(String, String)>,
}

impl crate::service::MindSpaceService {
    pub fn visual_analyses(&self, asset_id: &str) -> MindSpaceResult<Vec<VisualAnalysis>> {
        let space_id = self.space().space_id.clone();
        self.state()
            .list_visual_analyses_for_asset(&space_id, asset_id)
    }

    pub fn visual_analysis(&self, analysis_id: &str) -> MindSpaceResult<Option<VisualAnalysis>> {
        let space_id = self.space().space_id.clone();
        self.state().get_visual_analysis(&space_id, analysis_id)
    }

    pub fn insert_visual_analysis(&self, analysis: &VisualAnalysis) -> MindSpaceResult<()> {
        let space_id = self.space().space_id.clone();
        if analysis.space_id != space_id {
            return Err(MindSpaceError::Forbidden(format!(
                "visual analysis {} belongs to another space",
                analysis.analysis_id
            )));
        }
        let asset = self.get_asset(&analysis.asset_id)?;
        if !asset.is_active() || asset.content_hash != analysis.asset_content_hash {
            return Err(MindSpaceError::InvalidModel(
                "asset is inactive or its content hash changed; refusing visual analysis"
                    .to_owned(),
            ));
        }
        self.state().insert_visual_analysis(analysis)
    }

    pub fn update_visual_analysis(&self, analysis: &VisualAnalysis) -> MindSpaceResult<()> {
        let space_id = self.space().space_id.clone();
        if analysis.space_id != space_id {
            return Err(MindSpaceError::Forbidden(format!(
                "visual analysis {} belongs to another space",
                analysis.analysis_id
            )));
        }
        let asset = self.get_asset(&analysis.asset_id)?;
        if !asset.is_active() || asset.content_hash != analysis.asset_content_hash {
            return Err(MindSpaceError::InvalidModel(
                "asset is inactive or its content hash changed; refusing visual analysis update"
                    .to_owned(),
            ));
        }
        self.state().update_visual_analysis(analysis)
    }

    pub fn claim_visual_analysis(
        &self,
        analysis_id: &str,
        now: &str,
    ) -> MindSpaceResult<Option<VisualAnalysis>> {
        let space_id = self.space().space_id.clone();
        self.state()
            .claim_visual_analysis(&space_id, analysis_id, now)
    }

    /// Complete one visual analysis: validate model output, replace derived
    /// chunks for the same page/kind, supersede earlier active results, and
    /// resync the rebuildable search index. Source/chunk identities are all
    /// host-built; the model supplied none.
    pub fn complete_visual_analysis(
        &self,
        mut analysis: VisualAnalysis,
        output: VisualModelOutput,
        now: &str,
    ) -> MindSpaceResult<VisualCompleteOutcome> {
        let space_id = self.space().space_id.clone();
        if analysis.space_id != space_id {
            return Err(MindSpaceError::Forbidden(format!(
                "visual analysis {} belongs to another space",
                analysis.analysis_id
            )));
        }
        let asset = self.get_asset(&analysis.asset_id)?;
        if !asset.is_active() || asset.content_hash != analysis.asset_content_hash {
            return Err(MindSpaceError::InvalidModel(
                "asset is inactive or its content hash changed; refusing visual result".to_owned(),
            ));
        }
        let output = validate_visual_output(analysis.kind, output).map_err(|error| {
            MindSpaceError::InvalidModel(format!(
                "visual result rejected ({}): {}",
                error.code, error.message
            ))
        })?;
        analysis.status = VisualAnalysisStatus::Completed;
        analysis.result = Some(output.clone());
        analysis.validation_status = VISUAL_VALIDATION_MODEL_DERIVED.to_owned();
        analysis.error_code = None;
        analysis.error_message = None;
        analysis.remote_result_unknown = false;
        analysis.completed_at = Some(now.to_owned());
        analysis.updated_at = now.to_owned();
        analysis.index_state = "pending".to_owned();

        let existing_chunks = self.state().list_asset_chunks(&space_id, &asset.asset_id)?;
        let mut replace_chunk_ids = Vec::new();
        let mut replace_source_ids = Vec::new();
        let mut kept_max_index: Option<u32> = None;
        for chunk in &existing_chunks {
            if chunk_is_visual_for(chunk, analysis.kind, &analysis.page_identity) {
                replace_chunk_ids.push(chunk.chunk_id.clone());
                if !replace_source_ids.contains(&chunk.source_id) {
                    replace_source_ids.push(chunk.source_id.clone());
                }
            } else {
                kept_max_index = Some(
                    kept_max_index
                        .map(|current| current.max(chunk.chunk_index))
                        .unwrap_or(chunk.chunk_index),
                );
            }
        }
        let base_chunk_index = kept_max_index.map_or(0, |index| index.saturating_add(1));
        let (chunks, sources, links) =
            build_visual_rows(&asset, &analysis, &output, now, base_chunk_index)?;
        self.state().apply_visual_analysis_rows(
            &asset,
            &analysis,
            &replace_chunk_ids,
            &replace_source_ids,
            &chunks,
            &sources,
            &links,
        )?;
        for mut other in self
            .state()
            .list_visual_analyses_for_asset(&space_id, &asset.asset_id)?
        {
            if other.analysis_id == analysis.analysis_id {
                continue;
            }
            if other.status == VisualAnalysisStatus::Completed
                && other.kind == analysis.kind
                && other.page_identity == analysis.page_identity
            {
                other.status = VisualAnalysisStatus::Superseded;
                // Historical runs keep their result but must not count as the
                // active searchable result for this page/kind.
                other.updated_at = now.to_owned();
                self.state().update_visual_analysis(&other)?;
            }
        }
        let index_synced = self.resync_visual_asset_index(&asset.asset_id, now)?;
        let analysis = self
            .state()
            .get_visual_analysis(&space_id, &analysis.analysis_id)?
            .ok_or_else(|| {
                MindSpaceError::NotFound(format!("visual analysis {}", analysis.analysis_id))
            })?;
        Ok(VisualCompleteOutcome {
            analysis,
            chunks,
            sources,
            index_synced,
        })
    }

    pub fn resync_visual_asset_index(&self, asset_id: &str, now: &str) -> MindSpaceResult<bool> {
        let space_id = self.space().space_id.clone();
        let asset = self.get_asset(asset_id)?;
        if !asset.is_active() {
            return Err(MindSpaceError::NotFound(format!(
                "active asset {asset_id} not found"
            )));
        }
        let chunks = self.state().list_asset_chunks(&space_id, asset_id)?;
        let index_path = self.config().index_db_path();
        let synced = match crate::index::SearchIndex::open_existing(&index_path) {
            Ok(index) => match index.sync_asset(&asset, &chunks, now) {
                Ok(()) => true,
                Err(error) => {
                    let _ = self.state().set_index_health(
                        &space_id,
                        true,
                        Some(&error.to_string()),
                        now,
                    );
                    false
                }
            },
            Err(_) => match self.rebuild_index() {
                Ok(_) => true,
                Err(error) => {
                    let _ = self.state().set_index_health(
                        &space_id,
                        true,
                        Some(&error.to_string()),
                        now,
                    );
                    false
                }
            },
        };
        let mut updated_asset = asset.clone();
        updated_asset.index_state = if synced { "indexed" } else { "failed" }.to_owned();
        updated_asset.updated_at = now.to_owned();
        self.state().update_asset(&updated_asset)?;
        for mut analysis in self
            .state()
            .list_visual_analyses_for_asset(&space_id, asset_id)?
        {
            if analysis.status == VisualAnalysisStatus::Completed
                && analysis.index_state != if synced { "indexed" } else { "failed" }
            {
                analysis.index_state = if synced { "indexed" } else { "failed" }.to_owned();
                analysis.updated_at = now.to_owned();
                self.state().update_visual_analysis(&analysis)?;
            }
        }
        Ok(synced)
    }

    /// Recover durable visual jobs after a crash/restart. A request dispatched
    /// without a saved result is marked `unknown_remote_result` and is never
    /// replayed automatically (it may have been billed). Work that had not
    /// dispatched becomes `interrupted`. Completed results with pending/failed
    /// index state are reindexed.
    pub fn recover_visual_analyses(&self, now: &str) -> MindSpaceResult<VisualRecoveryReport> {
        let space_id = self.space().space_id.clone();
        let mut report = VisualRecoveryReport::default();
        let mut assets_to_reindex: Vec<String> = Vec::new();
        for mut analysis in self.state().list_all_visual_analyses(&space_id)? {
            if analysis.status == VisualAnalysisStatus::Running {
                if analysis.request_dispatched {
                    analysis.status = VisualAnalysisStatus::UnknownRemoteResult;
                    analysis.remote_result_unknown = true;
                    analysis.error_code = Some("VISUAL_REMOTE_RESULT_UNKNOWN".to_owned());
                    analysis.error_message = Some(
                        "worker stopped after dispatching the provider request; the remote result and billing are unknown"
                            .to_owned(),
                    );
                    report.unknown_remote.push(analysis.analysis_id.clone());
                } else {
                    analysis.status = VisualAnalysisStatus::Interrupted;
                    analysis.error_code = Some("VISUAL_WORKER_INTERRUPTED".to_owned());
                    analysis.error_message =
                        Some("worker stopped before dispatching the provider request".to_owned());
                    report.interrupted.push(analysis.analysis_id.clone());
                }
                analysis.updated_at = now.to_owned();
                analysis.completed_at = Some(now.to_owned());
                self.state().update_visual_analysis(&analysis)?;
            } else if analysis.status == VisualAnalysisStatus::Completed
                && analysis.index_state != "indexed"
                && !assets_to_reindex.contains(&analysis.asset_id)
            {
                assets_to_reindex.push(analysis.asset_id.clone());
            }
        }
        for asset_id in assets_to_reindex {
            match self.resync_visual_asset_index(&asset_id, now) {
                Ok(true) => report.index_resynced.push(asset_id),
                Ok(false) => report
                    .failed
                    .push((asset_id, "visual index resync failed".to_owned())),
                Err(error) => report.failed.push((asset_id, error.to_string())),
            }
        }
        Ok(report)
    }

    /// Resume interrupted jobs that already carry explicit consent. Any job
    /// whose remote request may have been sent stays `unknown_remote_result`
    /// until the user confirms a possibly duplicate-charge retry.
    pub fn resume_interrupted_visual_analyses(
        &self,
        now: &str,
    ) -> MindSpaceResult<Vec<VisualAnalysis>> {
        let space_id = self.space().space_id.clone();
        let mut resumed = Vec::new();
        for mut analysis in self.state().list_all_visual_analyses(&space_id)? {
            if analysis.status == VisualAnalysisStatus::Interrupted
                && analysis.consent_scope.is_some()
            {
                analysis.status = VisualAnalysisStatus::Pending;
                analysis.cancel_requested = false;
                analysis.error_code = None;
                analysis.error_message = None;
                analysis.completed_at = None;
                analysis.updated_at = now.to_owned();
                self.state().update_visual_analysis(&analysis)?;
                resumed.push(analysis);
            }
        }
        Ok(resumed)
    }

    pub fn cancel_visual_analyses(
        &self,
        asset_id: &str,
        task_id: Option<&str>,
        now: &str,
    ) -> MindSpaceResult<Vec<VisualAnalysis>> {
        let space_id = self.space().space_id.clone();
        let asset = self.get_asset(asset_id)?;
        if !asset.is_active() {
            return Err(MindSpaceError::NotFound(format!(
                "active asset {asset_id} not found"
            )));
        }
        self.state()
            .request_cancel_visual_analyses(&space_id, asset_id, task_id, now)
    }
}
