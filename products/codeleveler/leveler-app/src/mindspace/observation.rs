//! MindSpace capture observation parsing and import.
//!
//! Capture's durable queue stays in `leveler-memory`; this module only turns
//! its MKP V1 staging files into MindSpace `Source` and `Observation` rows.
//! IDs are deterministic from the capture job/range/ordinal so a crash after
//! the capture commit but before import can be repaired by re-importing the
//! same file without creating a duplicate or overwriting a later state.

use std::path::Path;

use leveler_mindspace::exchange::hash_bytes;
#[cfg(test)]
use leveler_mindspace::forget::is_text_suppressed;
use leveler_mindspace::ids::deterministic_id;
use leveler_mindspace::markdown::parse_document;
use leveler_mindspace::memory_engine::ObservationRelation;
use leveler_mindspace::model::ObservationKind;
#[cfg(test)]
use leveler_mindspace::model::{
    EvidenceLevel, Observation, ObservationStatus, Source, SourceKind, SourceStatus,
    now_utc_rfc3339,
};
#[cfg(test)]
use leveler_mindspace::{MindSpaceService, secret::ensure_no_secret};
use serde::Deserialize;

const MAX_CAPTURE_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug)]
pub(crate) struct ParsedCaptureObservation {
    pub job_id: String,
    pub session_id: String,
    pub from_turn: u32,
    pub through_turn: u32,
    pub ordinal: usize,
    pub observation_count: usize,
    pub extraction_model: String,
    pub prompt_version: String,
    pub created_at: i64,
    pub observation_kind: ObservationKind,
    pub category: Option<String>,
    pub basis: Option<String>,
    #[allow(dead_code)]
    pub topic_hint: Option<String>,
    pub keywords: Vec<String>,
    pub aliases: Vec<String>,
    pub statement: String,
    pub body: Option<String>,
    pub relation: ObservationRelation,
    pub existing_path: Option<String>,
    pub existing_node_hash: Option<String>,
    pub existing_fact_hash: Option<String>,
    pub source_id: String,
    pub observation_id: String,
    pub source_content_hash: String,
}

#[derive(Debug, Deserialize)]
struct CaptureFrontmatter {
    capture_format: String,
    mkp_version: u32,
    mkp_space: String,
    schema_version: u32,
    #[serde(rename = "type")]
    observation_type: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    basis: Option<String>,
    #[serde(default)]
    topic_hint: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    aliases: Vec<String>,
    session_id: String,
    from_turn: u32,
    through_turn: u32,
    extraction_model: String,
    prompt_version: String,
    created_at: i64,
    job_id: String,
    observation_ordinal: usize,
    observation_count: usize,
    statement: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    relation: Option<String>,
    #[serde(default)]
    existing_path: Option<String>,
    #[serde(default)]
    existing_ref: Option<String>,
    #[serde(default)]
    existing_node_hash: Option<String>,
    #[serde(default)]
    existing_fact_hash: Option<String>,
}

fn deterministic(prefix: &str, namespace: &str, seed: &str) -> Result<String, String> {
    deterministic_id(prefix, namespace, seed.as_bytes())
        .map_err(|error| format!("could not derive deterministic {prefix} id: {error}"))
}

fn read_capture_file(path: &Path) -> Result<String, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| {
        format!(
            "capture observation {} is unreadable: {error}",
            path.display()
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(format!(
            "capture observation {} is not a regular file",
            path.display()
        ));
    }
    if metadata.len() > MAX_CAPTURE_FILE_BYTES {
        return Err(format!(
            "capture observation {} exceeds the size bound",
            path.display()
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        format!(
            "capture observation {} is unreadable: {error}",
            path.display()
        )
    })?;
    String::from_utf8(bytes)
        .map_err(|_| format!("capture observation {} is not UTF-8", path.display()))
}

/// Parse one MKP capture staging file. Rejects anything that is not exactly
/// the `mkp-observation-1` format produced by `CaptureStore`.
pub(crate) fn parse_capture_observation(
    path: &Path,
    expected_space_id: &str,
) -> Result<ParsedCaptureObservation, String> {
    let text = read_capture_file(path)?;
    let document = parse_document(&text)
        .map_err(|error| format!("capture observation frontmatter is invalid: {error}"))?;
    let Some(raw) = document.frontmatter_raw else {
        return Err("capture observation has no frontmatter".to_owned());
    };
    let frontmatter: CaptureFrontmatter = serde_yaml::from_str(&raw)
        .map_err(|error| format!("capture observation frontmatter is invalid: {error}"))?;
    if frontmatter.capture_format != "mkp-observation-1"
        || frontmatter.mkp_version != 1
        || frontmatter.schema_version != 2
    {
        return Err("capture observation has an unsupported format/version".to_owned());
    }
    if frontmatter.mkp_space != expected_space_id {
        return Err(format!(
            "capture observation belongs to Space {}, not {expected_space_id}",
            frontmatter.mkp_space
        ));
    }
    if frontmatter.observation_count == 0
        || frontmatter.observation_ordinal >= frontmatter.observation_count
    {
        return Err("capture observation ordinal/count is invalid".to_owned());
    }
    if frontmatter.job_id.trim().is_empty()
        || frontmatter.session_id.trim().is_empty()
        || frontmatter.statement.trim().is_empty()
    {
        return Err("capture observation is missing required provenance".to_owned());
    }
    if frontmatter
        .existing_ref
        .as_deref()
        .is_some_and(|reference| reference.len() > 256)
    {
        return Err("capture observation relation reference exceeds the size bound".to_owned());
    }
    let observation_kind = match frontmatter.observation_type.as_str() {
        "user" => ObservationKind::User,
        "feedback" => ObservationKind::Feedback,
        "project" => ObservationKind::Project,
        "reference" => ObservationKind::Reference,
        other => return Err(format!("unknown capture observation type: {other}")),
    };
    let source_seed = format!(
        "{}\0{}\0{}\0{}",
        frontmatter.mkp_space, frontmatter.job_id, frontmatter.from_turn, frontmatter.through_turn
    );
    let observation_seed = format!("{}\0{}", source_seed, frontmatter.observation_ordinal);
    // One source describes one file, with its own ordinal and content hash.
    // Preserve the original identity of the first (and usually only) file.
    let source_id = deterministic(
        "src",
        "mkp-capture-source-v1",
        if frontmatter.observation_ordinal == 0 {
            &source_seed
        } else {
            &observation_seed
        },
    )?;
    let observation_id = deterministic("obs", "mkp-capture-observation-v1", &observation_seed)?;
    let source_content_hash = hash_bytes(text.as_bytes());
    Ok(ParsedCaptureObservation {
        job_id: frontmatter.job_id,
        session_id: frontmatter.session_id,
        from_turn: frontmatter.from_turn,
        through_turn: frontmatter.through_turn,
        ordinal: frontmatter.observation_ordinal,
        observation_count: frontmatter.observation_count,
        extraction_model: frontmatter.extraction_model,
        prompt_version: frontmatter.prompt_version,
        created_at: frontmatter.created_at,
        observation_kind,
        category: frontmatter.category,
        basis: frontmatter.basis,
        topic_hint: frontmatter.topic_hint,
        keywords: frontmatter.keywords,
        aliases: frontmatter.aliases,
        statement: frontmatter.statement,
        body: frontmatter.body,
        relation: match frontmatter.relation.as_deref() {
            Some(value) => ObservationRelation::parse(value)
                .map_err(|error| format!("capture observation relation is invalid: {error}"))?,
            None => ObservationRelation::New,
        },
        existing_path: frontmatter
            .existing_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
        existing_node_hash: frontmatter
            .existing_node_hash
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
        existing_fact_hash: frontmatter
            .existing_fact_hash
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
        source_id,
        observation_id,
        source_content_hash,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(test)]
pub(crate) enum ImportOutcome {
    Imported {
        observation_id: String,
        source_id: String,
    },
    Existing {
        observation_id: String,
        source_id: String,
    },
    SkippedSuppressed,
    SkippedSecret,
}

#[cfg(test)]
fn rfc3339_from_unix(seconds: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(now_utc_rfc3339)
}

/// Project model-derived text through the session secret boundary and reject
/// content that still looks like a credential at the MindSpace write edge.
#[cfg(test)]
fn project_text(session_id: &str, text: &str) -> Option<String> {
    let (sanitized, found) = leveler_core::sanitize_model_visible(text);
    if !found.is_empty() {
        leveler_core::register_session_secrets(session_id, &found);
    }
    let scrubbed = leveler_core::scrub_registered_secrets(session_id, &sanitized);
    ensure_no_secret(&scrubbed).ok().map(|()| scrubbed)
}

/// Import one reminder file into MindSpace state. Safe to call repeatedly;
/// an existing Observation keeps its current status (especially forgotten or
/// proposed) and is never overwritten.
#[cfg(test)]
pub(crate) fn import_capture_observation(
    service: &MindSpaceService,
    path: &Path,
    relative_capture_file: &str,
) -> Result<ImportOutcome, String> {
    let parsed = parse_capture_observation(path, &service.space().space_id)?;
    let state = service.state();
    let space_id = &service.space().space_id;

    let Some(statement) = project_text(&parsed.session_id, &parsed.statement) else {
        return Ok(ImportOutcome::SkippedSecret);
    };
    let body = match parsed.body.as_deref() {
        Some(body) => match project_text(&parsed.session_id, body) {
            Some(body) => Some(body),
            None => return Ok(ImportOutcome::SkippedSecret),
        },
        None => None,
    };
    if state
        .is_fingerprint_suppressed(space_id, "source_id", &parsed.source_id)
        .map_err(|error| error.to_string())?
        || state
            .is_fingerprint_suppressed(space_id, "content_hash", &parsed.source_content_hash)
            .map_err(|error| error.to_string())?
    {
        return Ok(ImportOutcome::SkippedSuppressed);
    }
    if is_text_suppressed(state, space_id, &statement).map_err(|error| error.to_string())?
        || match body.as_deref() {
            Some(body) => {
                is_text_suppressed(state, space_id, body).map_err(|error| error.to_string())?
            }
            None => false,
        }
    {
        return Ok(ImportOutcome::SkippedSuppressed);
    }

    let observation_content_hash = hash_bytes(
        &serde_json::to_vec(&serde_json::json!({
            "statement": statement,
            "body": body,
        }))
        .map_err(|error| error.to_string())?,
    );
    if let Some(existing) = state
        .get_observation(space_id, &parsed.observation_id)
        .map_err(|error| error.to_string())?
    {
        if existing.content_hash != observation_content_hash {
            return Err(format!(
                "deterministic observation id {} already exists with different content",
                parsed.observation_id
            ));
        }
        if existing.status == ObservationStatus::Forgotten {
            return Ok(ImportOutcome::SkippedSuppressed);
        }
        if let Some(source_id) = existing.source_id.as_deref()
            && let Some(source) = state
                .get_source(space_id, source_id)
                .map_err(|error| error.to_string())?
            && source.status == SourceStatus::Forgotten
        {
            return Ok(ImportOutcome::SkippedSuppressed);
        }
        return Ok(ImportOutcome::Existing {
            observation_id: parsed.observation_id,
            source_id: parsed.source_id,
        });
    }
    if let Some(existing_source) = state
        .get_source(space_id, &parsed.source_id)
        .map_err(|error| error.to_string())?
    {
        if existing_source.status == SourceStatus::Forgotten {
            return Ok(ImportOutcome::SkippedSuppressed);
        }
        if existing_source.content_hash.as_deref() != Some(parsed.source_content_hash.as_str()) {
            return Err(format!(
                "deterministic source id {} already exists with different content",
                parsed.source_id
            ));
        }
    } else {
        let source = Source {
            schema_version: 1,
            source_id: parsed.source_id.clone(),
            space_id: space_id.clone(),
            kind: SourceKind::AgentSessionTurn,
            locator: serde_json::json!({
                "session_id": parsed.session_id,
                "job_id": parsed.job_id,
                "from_turn": parsed.from_turn,
                "through_turn": parsed.through_turn,
                "ordinal": parsed.ordinal,
                "observation_count": parsed.observation_count,
                "capture_file": relative_capture_file,
            }),
            content_hash: Some(parsed.source_content_hash.clone()),
            artifact_ref: None,
            captured_at: rfc3339_from_unix(parsed.created_at),
            evidence_level: EvidenceLevel::Claimed,
            verification_note: Some(
                "extracted from a settled session transcript; not independently verified"
                    .to_owned(),
            ),
            status: SourceStatus::Active,
        };
        state
            .insert_source(&source)
            .map_err(|error| error.to_string())?;
    }

    let observation = Observation {
        schema_version: 1,
        observation_id: parsed.observation_id.clone(),
        space_id: space_id.clone(),
        source_id: Some(parsed.source_id.clone()),
        kind: parsed.observation_kind,
        statement,
        body,
        topic_hint: parsed.topic_hint,
        keywords: parsed.keywords,
        aliases: parsed.aliases,
        status: ObservationStatus::Pending,
        content_hash: observation_content_hash,
        created_at: rfc3339_from_unix(parsed.created_at),
        consumed_by_operation: None,
        origin: serde_json::json!({
            "job_id": parsed.job_id,
            "session_id": parsed.session_id,
            "from_turn": parsed.from_turn,
            "through_turn": parsed.through_turn,
            "ordinal": parsed.ordinal,
            "observation_count": parsed.observation_count,
            "extraction_model": parsed.extraction_model,
            "prompt_version": parsed.prompt_version,
            "source_id": parsed.source_id,
            "capture_format": "mkp-observation-1",
        }),
    };
    state
        .insert_observation(&observation)
        .map_err(|error| error.to_string())?;
    Ok(ImportOutcome::Imported {
        observation_id: parsed.observation_id,
        source_id: parsed.source_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_observation(
        dir: &Path,
        space_id: &str,
        ordinal: usize,
        count: usize,
    ) -> std::path::PathBuf {
        let path = dir.join("observation.md");
        let statement = serde_json::to_string("The fixture verifies with cargo test.").unwrap();
        let text = format!(
            "---\nmkp_version: 1\nmkp_space: {}\ncapture_format: \"mkp-observation-1\"\nschema_version: 2\n\
             type: project\ntopic_hint: \"Testing\"\nkeywords: [\"fixture\"]\naliases: []\n\
             session_id: \"session-r2\"\nfrom_turn: 1\nthrough_turn: 1\n\
             extraction_model: \"mock/m\"\nprompt_version: \"mkp-v1\"\ncreated_at: 1000\n\
             job_id: \"job-r2\"\nobservation_ordinal: {ordinal}\nobservation_count: {count}\n\
             statement: {statement}\nbody: null\n---\n\n# The fixture verifies with cargo test.\n",
            serde_json::to_string(space_id).unwrap()
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn accepts_mkp_observation_and_derives_stable_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_observation(dir.path(), "sp_test", 0, 1);
        let first = parse_capture_observation(&path, "sp_test").unwrap();
        let second = parse_capture_observation(&path, "sp_test").unwrap();
        assert_eq!(first.observation_id, second.observation_id);
        assert_eq!(first.source_id, second.source_id);
        assert_eq!(first.statement, "The fixture verifies with cargo test.");
        assert_eq!(first.observation_kind, ObservationKind::Project);
        assert_eq!(first.ordinal, 0);
        assert_eq!(first.observation_count, 1);
        assert!(first.observation_id.starts_with("obs_"));
        assert!(first.source_id.starts_with("src_"));
    }

    #[test]
    fn first_capture_imports_every_observation_from_one_turn() {
        use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
        let dir = tempfile::tempdir().unwrap();
        let cfg = MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
        let id = init_space(&cfg, "Notes", SpaceKind::Personal)
            .unwrap()
            .space_id;
        let service = MindSpaceService::open_existing(&cfg, Some(&id)).unwrap();
        for ordinal in 0..2 {
            let file = write_observation(dir.path(), &id, ordinal, 2);
            let name = format!("observation-{ordinal}.md");
            let target = dir.path().join(&name);
            std::fs::rename(file, &target).unwrap();
            assert!(matches!(
                import_capture_observation(&service, &target, &name).unwrap(),
                ImportOutcome::Imported { .. }
            ));
        }
        assert_eq!(
            service.state().list_observations(&id, None).unwrap().len(),
            2
        );
    }

    #[test]
    fn rejects_wrong_space_and_inconsistent_ordinal_or_format() {
        let dir = tempfile::tempdir().unwrap();
        let wrong_space = write_observation(dir.path(), "sp_other", 0, 1);
        assert!(parse_capture_observation(&wrong_space, "sp_test").is_err());
        let bad_ordinal = write_observation(dir.path(), "sp_test", 1, 1);
        assert!(parse_capture_observation(&bad_ordinal, "sp_test").is_err());
        let bad_ordinal_zero = write_observation(dir.path(), "sp_test", 0, 0);
        assert!(parse_capture_observation(&bad_ordinal_zero, "sp_test").is_err());
        let bad_format = dir.path().join("bad.md");
        std::fs::write(&bad_format, "---\nschema_version: 2\n---\n# plain legacy\n").unwrap();
        assert!(parse_capture_observation(&bad_format, "sp_test").is_err());
    }
}
