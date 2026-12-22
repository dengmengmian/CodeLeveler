//! Obsidian-compatible Markdown, YAML frontmatter and Wikilink handling.
//!
//! The user owns the body and arbitrary frontmatter. System-managed `mkp_*`
//! fields are read/validated here; unknown fields stay in the YAML mapping.
//! Adoption inserts missing minimal fields without rewriting existing bytes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};

use crate::error::MindSpaceError;
use crate::ids::validate_id;
use crate::model::{MKP_VERSION, NodeStatus, NodeTrust, RelationStatus, RelationType};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownError {
    UnclosedFrontmatter,
    InvalidYaml(String),
    NotMapping,
    UnsupportedVersion(u32),
    Metadata(String),
}

impl std::fmt::Display for MarkdownError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnclosedFrontmatter => write!(f, "frontmatter is missing a closing `---` line"),
            Self::InvalidYaml(detail) => write!(f, "invalid YAML frontmatter: {detail}"),
            Self::NotMapping => write!(f, "frontmatter must be a YAML mapping"),
            Self::UnsupportedVersion(version) => write!(
                f,
                "mkp_version {version} is newer than supported version {MKP_VERSION}"
            ),
            Self::Metadata(detail) => write!(f, "invalid MKP metadata: {detail}"),
        }
    }
}

impl std::error::Error for MarkdownError {}

impl From<MarkdownError> for MindSpaceError {
    fn from(error: MarkdownError) -> Self {
        Self::Markdown(error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wikilink {
    pub raw: String,
    pub target: String,
    pub section: Option<String>,
    pub alias: Option<String>,
    pub embed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterRelation {
    pub id: String,
    pub relation_type: RelationType,
    pub target: String,
    pub target_space_id: Option<String>,
    pub status: RelationStatus,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMkp {
    pub version: u32,
    pub space_id: Option<String>,
    pub node_id: Option<String>,
    pub node_type: String,
    pub title: Option<String>,
    pub status: NodeStatus,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub trust: NodeTrust,
    pub source_ids: Vec<String>,
    pub relations: Vec<FrontmatterRelation>,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub raw: String,
    pub mapping: Mapping,
    pub has_frontmatter: bool,
    pub frontmatter_raw: Option<String>,
    pub body: String,
    /// Byte offset in `raw` where the body starts.
    pub body_start: usize,
    /// Byte offset after the opening `---` line (present when frontmatter exists).
    pub open_line_end: usize,
}

struct Split<'a> {
    yaml: &'a str,
    open_line_end: usize,
    body_start: usize,
}

fn split_frontmatter(content: &str) -> Result<Option<Split<'_>>, MarkdownError> {
    let Some(first_newline) = content.find('\n') else {
        if content.trim_end_matches('\r') == "---" {
            return Err(MarkdownError::UnclosedFrontmatter);
        }
        return Ok(None);
    };
    let first_line = content[..first_newline].trim_end_matches('\r');
    if first_line != "---" {
        return Ok(None);
    }
    let open_line_end = first_newline + 1;
    let mut cursor = open_line_end;
    while cursor <= content.len() {
        let line_end = content[cursor..]
            .find('\n')
            .map(|offset| cursor + offset + 1)
            .unwrap_or(content.len());
        let line = content[cursor..line_end].trim_end_matches(['\r', '\n']);
        if line == "---" {
            return Ok(Some(Split {
                yaml: &content[open_line_end..cursor],
                open_line_end,
                body_start: line_end,
            }));
        }
        if line_end == content.len() {
            break;
        }
        cursor = line_end;
    }
    Err(MarkdownError::UnclosedFrontmatter)
}

pub fn parse_document(content: &str) -> Result<Document, MarkdownError> {
    match split_frontmatter(content)? {
        Some(split) => {
            let mapping = if split.yaml.trim().is_empty() {
                Mapping::new()
            } else {
                let value: Value = serde_yaml::from_str(split.yaml)
                    .map_err(|error| MarkdownError::InvalidYaml(error.to_string()))?;
                match value {
                    Value::Null => Mapping::new(),
                    Value::Mapping(mapping) => mapping,
                    _ => return Err(MarkdownError::NotMapping),
                }
            };
            Ok(Document {
                raw: content.to_owned(),
                mapping,
                has_frontmatter: true,
                frontmatter_raw: Some(split.yaml.to_owned()),
                body: content[split.body_start..].to_owned(),
                body_start: split.body_start,
                open_line_end: split.open_line_end,
            })
        }
        None => Ok(Document {
            raw: content.to_owned(),
            mapping: Mapping::new(),
            has_frontmatter: false,
            frontmatter_raw: None,
            body: content.to_owned(),
            body_start: 0,
            open_line_end: 0,
        }),
    }
}

fn value_string(mapping: &Mapping, key: &str) -> Result<Option<String>, MarkdownError> {
    match mapping.get(Value::String(key.to_owned())) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(MarkdownError::Metadata(format!("`{key}` must be a string"))),
    }
}

fn parse_id(mapping: &Mapping, key: &str, prefix: &str) -> Result<Option<String>, MarkdownError> {
    let Some(value) = value_string(mapping, key)? else {
        return Ok(None);
    };
    validate_id(prefix, &value)
        .map_err(|error| MarkdownError::Metadata(format!("`{key}`: {error}")))?;
    Ok(Some(value))
}

fn parse_string_list(mapping: &Mapping, key: &str) -> Result<Vec<String>, MarkdownError> {
    match mapping.get(Value::String(key.to_owned())) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Sequence(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => out.push(text.clone()),
                    _ => {
                        return Err(MarkdownError::Metadata(format!(
                            "`{key}` must contain only strings"
                        )));
                    }
                }
            }
            Ok(out)
        }
        Some(_) => Err(MarkdownError::Metadata(format!(
            "`{key}` must be a sequence of strings"
        ))),
    }
}

fn parse_source_ids(mapping: &Mapping, key: &str) -> Result<Vec<String>, MarkdownError> {
    let ids = parse_string_list(mapping, key)?;
    for id in &ids {
        validate_id("src", id)
            .map_err(|error| MarkdownError::Metadata(format!("`{key}`: {error}")))?;
    }
    Ok(ids)
}

fn parse_relations(mapping: &Mapping) -> Result<Vec<FrontmatterRelation>, MarkdownError> {
    let Some(value) = mapping.get(Value::String("mkp_relations".to_owned())) else {
        return Ok(vec![]);
    };
    if matches!(value, Value::Null) {
        return Ok(vec![]);
    }
    let Value::Sequence(items) = value else {
        return Err(MarkdownError::Metadata(
            "`mkp_relations` must be a sequence".to_owned(),
        ));
    };
    let mut relations = Vec::with_capacity(items.len());
    for item in items {
        let Value::Mapping(entry) = item else {
            return Err(MarkdownError::Metadata(
                "each `mkp_relations` item must be a mapping".to_owned(),
            ));
        };
        let id = value_string(entry, "id")?
            .ok_or_else(|| MarkdownError::Metadata("relation entry is missing `id`".to_owned()))?;
        validate_id("rel", &id)
            .map_err(|error| MarkdownError::Metadata(format!("relation id: {error}")))?;
        let type_text = value_string(entry, "type")?.ok_or_else(|| {
            MarkdownError::Metadata("relation entry is missing `type`".to_owned())
        })?;
        let relation_type = RelationType::parse(&type_text)
            .map_err(|error| MarkdownError::Metadata(error.to_string()))?;
        let target = value_string(entry, "target")?.ok_or_else(|| {
            MarkdownError::Metadata("relation entry is missing `target`".to_owned())
        })?;
        validate_id("nd", &target)
            .map_err(|error| MarkdownError::Metadata(format!("relation target: {error}")))?;
        let target_space_id = parse_id(entry, "target_space_id", "sp")?;
        let status = match value_string(entry, "status")? {
            Some(text) => RelationStatus::parse(&text)
                .map_err(|error| MarkdownError::Metadata(format!("relation status: {error}")))?,
            None => RelationStatus::Active,
        };
        let sources = parse_source_ids(entry, "sources")?;
        relations.push(FrontmatterRelation {
            id,
            relation_type,
            target,
            target_space_id,
            status,
            sources,
        });
    }
    Ok(relations)
}

impl Document {
    pub fn parse_mkp(&self) -> Result<ParsedMkp, MarkdownError> {
        let version = match self.mapping.get(Value::String("mkp_version".to_owned())) {
            None | Some(Value::Null) => MKP_VERSION,
            Some(Value::Number(number)) => {
                let version = number.as_u64().ok_or_else(|| {
                    MarkdownError::Metadata("`mkp_version` must be a positive integer".to_owned())
                })?;
                let version = u32::try_from(version).map_err(|_| {
                    MarkdownError::Metadata("`mkp_version` is out of range".to_owned())
                })?;
                if version > MKP_VERSION {
                    return Err(MarkdownError::UnsupportedVersion(version));
                }
                if version == 0 {
                    return Err(MarkdownError::Metadata(
                        "`mkp_version` must be >= 1".to_owned(),
                    ));
                }
                version
            }
            Some(_) => {
                return Err(MarkdownError::Metadata(
                    "`mkp_version` must be an integer".to_owned(),
                ));
            }
        };
        let space_id = parse_id(&self.mapping, "mkp_space", "sp")?;
        let node_id = parse_id(&self.mapping, "mkp_node", "nd")?;
        let node_type = value_string(&self.mapping, "mkp_type")?
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "note".to_owned());
        let title = value_string(&self.mapping, "mkp_title")?;
        let status = match value_string(&self.mapping, "mkp_status")? {
            Some(text) => NodeStatus::parse(&text)
                .map_err(|error| MarkdownError::Metadata(error.to_string()))?,
            None => NodeStatus::Active,
        };
        let trust = match value_string(&self.mapping, "mkp_trust")? {
            Some(text) => NodeTrust::parse(&text)
                .map_err(|error| MarkdownError::Metadata(error.to_string()))?,
            None => NodeTrust::UserAuthored,
        };
        let created_at = value_string(&self.mapping, "mkp_created")?;
        let updated_at = value_string(&self.mapping, "mkp_updated")?;
        let valid_from = value_string(&self.mapping, "mkp_valid_from")?;
        let valid_until = value_string(&self.mapping, "mkp_valid_until")?;
        let source_ids = parse_source_ids(&self.mapping, "mkp_sources")?;
        let relations = parse_relations(&self.mapping)?;
        let tags = parse_string_list(&self.mapping, "mkp_tags")?;
        let aliases = parse_string_list(&self.mapping, "mkp_aliases")?;
        Ok(ParsedMkp {
            version,
            space_id,
            node_id,
            node_type,
            title,
            status,
            created_at,
            updated_at,
            valid_from,
            valid_until,
            trust,
            source_ids,
            relations,
            tags,
            aliases,
        })
    }

    pub fn title_or(&self, fallback_stem: &str) -> String {
        if let Ok(Some(title)) = value_string(&self.mapping, "mkp_title")
            && !title.trim().is_empty()
        {
            return title;
        }
        extract_title(&self.body, fallback_stem)
    }

    /// Rewrite the YAML mapping with `updates` applied while keeping unknown
    /// fields and the body bytes. This does not preserve YAML comments; use
    /// [`Self::insert_missing_fields_preserving_bytes`] for adoption where the
    /// existing frontmatter must stay byte-for-byte untouched.
    pub fn with_fields(&self, updates: &[(String, Value)]) -> Result<String, MarkdownError> {
        let mut mapping = self.mapping.clone();
        for (key, value) in updates {
            mapping.insert(Value::String(key.clone()), value.clone());
        }
        let yaml = serialize_mapping(&mapping)?;
        Ok(format!("---\n{yaml}---\n{}", self.body))
    }

    /// Insert fields that are not already present without touching any
    /// existing frontmatter or body bytes.
    pub fn insert_missing_fields_preserving_bytes(
        &self,
        fields: &[(String, Value)],
    ) -> Result<String, MarkdownError> {
        if self.has_frontmatter {
            let missing: Vec<(String, Value)> = fields
                .iter()
                .filter(|(key, _)| !self.mapping.contains_key(Value::String(key.clone())))
                .cloned()
                .collect();
            if missing.is_empty() {
                return Ok(self.raw.clone());
            }
            let mut inserted_mapping = Mapping::new();
            for (key, value) in missing {
                inserted_mapping.insert(Value::String(key), value);
            }
            let inserted = serialize_mapping(&inserted_mapping)?;
            let split = self
                .raw
                .get(..self.open_line_end)
                .expect("frontmatter opening line is within the document");
            let rest = self
                .raw
                .get(self.open_line_end..)
                .expect("frontmatter opening line is within the document");
            Ok(format!("{split}{inserted}{rest}"))
        } else {
            let mut mapping = Mapping::new();
            for (key, value) in fields {
                mapping.insert(Value::String(key.clone()), value.clone());
            }
            let yaml = serialize_mapping(&mapping)?;
            Ok(format!("---\n{yaml}---\n{}", self.raw))
        }
    }
}

pub fn serialize_mapping(mapping: &Mapping) -> Result<String, MarkdownError> {
    let mut yaml = serde_yaml::to_string(mapping)
        .map_err(|error| MarkdownError::InvalidYaml(error.to_string()))?;
    if let Some(rest) = yaml.strip_prefix("---\n") {
        yaml = rest.to_owned();
    }
    if !yaml.ends_with('\n') {
        yaml.push('\n');
    }
    Ok(yaml)
}

pub fn extract_title(body: &str, fallback_stem: &str) -> String {
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# ") {
            let title = rest.trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                return title.to_owned();
            }
        }
    }
    let stem = fallback_stem.trim();
    if stem.is_empty() {
        "Untitled".to_owned()
    } else {
        stem.to_owned()
    }
}

pub fn path_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(path)
        .to_owned()
}

/// Parse Obsidian Wikilinks from Markdown body text.
///
/// Fenced code blocks are skipped. Targets keep the user's spelling; the
/// optional `#section` is separated and callers resolve the target only.
pub fn parse_wikilinks(body: &str) -> Vec<Wikilink> {
    let mut links = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        parse_line_wikilinks(line, &mut links);
    }
    links
}

fn parse_line_wikilinks(line: &str, out: &mut Vec<Wikilink>) {
    let bytes = line.as_bytes();
    let mut cursor = 0usize;
    while cursor + 1 < bytes.len() {
        if bytes[cursor] == b'[' && bytes[cursor + 1] == b'[' {
            // Only consider `[[` starts; this naturally also sees `![[`.
            let start = cursor;
            if let Some(close_rel) = line[cursor + 2..].find("]]") {
                let close = cursor + 2 + close_rel;
                let inner = &line[cursor + 2..close];
                let embed = start > 0 && bytes[start - 1] == b'!';
                let (target_part, alias) = match inner.split_once('|') {
                    Some((target, alias)) => (target, Some(alias.trim().to_owned())),
                    None => (inner, None),
                };
                let (target, section) = match target_part.split_once('#') {
                    Some((target, section)) => (
                        target.trim(),
                        Some(section.trim().to_owned()).filter(|value| !value.is_empty()),
                    ),
                    None => (target_part.trim(), None),
                };
                if !target.is_empty() {
                    out.push(Wikilink {
                        raw: line[start..close + 2].to_owned(),
                        target: target.to_owned(),
                        section,
                        alias,
                        embed,
                    });
                }
                cursor = close + 2;
                continue;
            }
        }
        cursor += 1;
    }
}

pub fn yaml_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(flag) => serde_json::Value::Bool(*flag),
        Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                serde_json::Value::from(unsigned)
            } else if let Some(signed) = number.as_i64() {
                serde_json::Value::from(signed)
            } else if let Some(float) = number.as_f64() {
                serde_json::Value::from(float)
            } else {
                serde_json::Value::Null
            }
        }
        Value::String(text) => serde_json::Value::String(text.clone()),
        Value::Sequence(items) => {
            serde_json::Value::Array(items.iter().map(yaml_to_json).collect())
        }
        Value::Mapping(mapping) => {
            let mut object = serde_json::Map::new();
            for (key, value) in mapping {
                object.insert(key_name(key), yaml_to_json(value));
            }
            serde_json::Value::Object(object)
        }
        Value::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}

fn key_name(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => format!("{value:?}"),
    }
}

pub fn json_to_yaml(value: &serde_json::Value) -> Value {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(flag) => Value::Bool(*flag),
        serde_json::Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                Value::Number(serde_yaml::Number::from(unsigned))
            } else if let Some(signed) = number.as_i64() {
                Value::Number(serde_yaml::Number::from(signed))
            } else {
                Value::Number(serde_yaml::Number::from(number.as_f64().unwrap_or(0.0)))
            }
        }
        serde_json::Value::String(text) => Value::String(text.clone()),
        serde_json::Value::Array(items) => {
            Value::Sequence(items.iter().map(json_to_yaml).collect())
        }
        serde_json::Value::Object(object) => {
            let mut mapping = Mapping::new();
            for (key, value) in object {
                mapping.insert(Value::String(key.clone()), json_to_yaml(value));
            }
            Value::Mapping(mapping)
        }
    }
}

pub fn json_patch_to_values(patch: &BTreeMap<String, serde_json::Value>) -> Vec<(String, Value)> {
    patch
        .iter()
        .map(|(key, value)| (key.clone(), json_to_yaml(value)))
        .collect()
}

pub fn minimal_frontmatter_fields(
    space_id: &str,
    node_id: &str,
    node_type: &str,
    title: &str,
    status: NodeStatus,
    created_at: &str,
    updated_at: &str,
) -> Vec<(String, Value)> {
    vec![
        ("mkp_version".to_owned(), Value::Number(MKP_VERSION.into())),
        ("mkp_space".to_owned(), Value::String(space_id.to_owned())),
        ("mkp_node".to_owned(), Value::String(node_id.to_owned())),
        ("mkp_type".to_owned(), Value::String(node_type.to_owned())),
        ("mkp_title".to_owned(), Value::String(title.to_owned())),
        (
            "mkp_status".to_owned(),
            Value::String(status.as_str().to_owned()),
        ),
        (
            "mkp_created".to_owned(),
            Value::String(created_at.to_owned()),
        ),
        (
            "mkp_updated".to_owned(),
            Value::String(updated_at.to_owned()),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_and_unknown_fields() {
        let doc = parse_document(
            "---\nmkp_version: 1\nmkp_node: nd_0123456789abcdefghjkmnpqrs\ncustom: keep-me\nnested:\n  a: 1\n---\n# Title\n\nBody [[Target|alias]] text.\n",
        )
        .unwrap();
        let parsed = doc.parse_mkp().unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(
            parsed.node_id.as_deref(),
            Some("nd_0123456789abcdefghjkmnpqrs")
        );
        assert!(doc.mapping.contains_key(Value::String("custom".to_owned())));
        assert_eq!(parsed.title, None);
        assert_eq!(doc.title_or("stem"), "Title");
        assert_eq!(doc.body, "# Title\n\nBody [[Target|alias]] text.\n");
    }

    #[test]
    fn invalid_yaml_and_unsupported_version_fail_closed() {
        assert!(matches!(
            parse_document("---\n: bad: [\n---\nbody"),
            Err(MarkdownError::InvalidYaml(_))
        ));
        let doc = parse_document("---\nmkp_version: 2\n---\nbody").unwrap();
        assert!(matches!(
            doc.parse_mkp(),
            Err(MarkdownError::UnsupportedVersion(2))
        ));
        assert!(matches!(
            parse_document("---\nno closing"),
            Err(MarkdownError::UnclosedFrontmatter)
        ));
    }

    #[test]
    fn adoption_preserves_existing_frontmatter_and_body_bytes_exactly() {
        let original =
            "---\r\nuser: value\r\n# comment kept\r\n---\r\n# Heading\r\n\r\nBody bytes.\r\n";
        let doc = parse_document(original).unwrap();
        let fields = minimal_frontmatter_fields(
            "sp_0123456789abcdefghjkmnpqrs",
            "nd_0123456789abcdefghjkmnpqrs",
            "note",
            "Heading",
            NodeStatus::Active,
            "2026-12-22T00:00:00Z",
            "2026-12-22T00:00:00Z",
        );
        let updated = doc.insert_missing_fields_preserving_bytes(&fields).unwrap();
        assert!(updated.contains("user: value\r\n# comment kept\r\n"));
        assert!(updated.ends_with("# Heading\r\n\r\nBody bytes.\r\n"));
        let reparsed = parse_document(&updated).unwrap();
        let parsed = reparsed.parse_mkp().unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(
            parsed.node_id.as_deref(),
            Some("nd_0123456789abcdefghjkmnpqrs")
        );
        assert!(
            reparsed
                .mapping
                .contains_key(Value::String("user".to_owned()))
        );
        // A second adoption is a byte-for-byte no-op.
        assert_eq!(
            reparsed
                .insert_missing_fields_preserving_bytes(&fields)
                .unwrap(),
            updated
        );
    }

    #[test]
    fn prepends_frontmatter_without_changing_body_bytes() {
        let original = "# Note\n\n中文正文与 `code`。\n";
        let doc = parse_document(original).unwrap();
        let fields = minimal_frontmatter_fields(
            "sp_0123456789abcdefghjkmnpqrs",
            "nd_0123456789abcdefghjkmnpqrs",
            "note",
            "Note",
            NodeStatus::Active,
            "2026-12-22T00:00:00Z",
            "2026-12-22T00:00:00Z",
        );
        let updated = doc.insert_missing_fields_preserving_bytes(&fields).unwrap();
        assert!(updated.starts_with("---\n"));
        assert!(updated.ends_with(original));
        let reparsed = parse_document(&updated).unwrap();
        assert_eq!(reparsed.body, original);
    }

    #[test]
    fn parsing_relations_and_wikilinks() {
        let body = "text [[Rust 异步运行时|别名]] and ![[diagram.png]] and [[Page#Section]]";
        let links = parse_wikilinks(body);
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].target, "Rust 异步运行时");
        assert_eq!(links[0].alias.as_deref(), Some("别名"));
        assert!(!links[0].embed);
        assert!(links[1].embed);
        assert_eq!(links[1].target, "diagram.png");
        assert_eq!(links[2].section.as_deref(), Some("Section"));
        assert!(parse_wikilinks("```\n[[not a link]]\n```\n").is_empty());
    }

    #[test]
    fn with_fields_preserves_unknown_fields_and_body() {
        let doc = parse_document("---\nuser_field: 42\n---\nbody\n").unwrap();
        let updated = doc
            .with_fields(&[(
                "mkp_status".to_owned(),
                Value::String("archived".to_owned()),
            )])
            .unwrap();
        let reparsed = parse_document(&updated).unwrap();
        assert_eq!(reparsed.body, "body\n");
        assert_eq!(
            reparsed.mapping.get(Value::String("user_field".to_owned())),
            Some(&Value::Number(42.into()))
        );
        assert_eq!(reparsed.parse_mkp().unwrap().status, NodeStatus::Archived);
    }
}
