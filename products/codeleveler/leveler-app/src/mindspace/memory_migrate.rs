//! Legacy Memory (`<home>/memory/`) discovery, preview, migration and rollback
//! into MindSpace Vault Markdown (`06-Memory/`).
//!
//! Migration is additive and never modifies or deletes the legacy files. It
//! is idempotent through deterministic node ids and a journal in MindSpace
//! state, and rollback forgets only unchanged notes created by migration.

use std::path::{Path, PathBuf};

use leveler_mindspace::exchange::hash_bytes;
use leveler_mindspace::forget::is_text_suppressed;
use leveler_mindspace::ids::deterministic_id;
use leveler_mindspace::markdown::parse_document;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    derive_memory_stem, forget_memory_note, list_memory_nodes, memory_note_path,
    resolve_memory_node,
};
use leveler_mindspace::model::{
    EvidenceLevel, NodeStatus, NodeTrust, Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::secret::ensure_no_secret;
use leveler_mindspace::{ForgetReason, MindSpaceService};
use serde::{Deserialize, Serialize};

use super::{MindSpaceRuntime, ResolvedBinding};

const JOURNAL_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Serialize)]
pub struct LegacyMigrationEntry {
    pub source_path: String,
    pub scope: String,
    pub category: String,
    pub title: String,
    pub bytes: usize,
    /// `ready`, `already_migrated`, `duplicate`, `conflict`, or `secret_refused`.
    pub status: String,
    pub target_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LegacyMigrationPreview {
    pub legacy_root: String,
    pub present: bool,
    pub observations: usize,
    pub topics: usize,
    pub ready: usize,
    pub already_migrated: usize,
    pub duplicates: usize,
    pub conflicts: usize,
    pub secret_refused: usize,
    pub entries: Vec<LegacyMigrationEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalEntry {
    node_id: String,
    path: String,
    source_path: String,
    source_hash: String,
    content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MigrationJournal {
    schema: u32,
    legacy_root: String,
    applied_at: String,
    entries: Vec<JournalEntry>,
    rolled_back: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LegacyMigrationResult {
    pub legacy_root: String,
    pub applied: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    pub journal_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LegacyMigrationRollback {
    pub removed: usize,
    pub already_removed: usize,
    pub skipped_edited: usize,
    pub errors: Vec<String>,
    pub journal_path: String,
}

struct Candidate {
    source_rel: String,
    source_hash: String,
    bytes: Vec<u8>,
    scope: MemoryScope,
    category: MemoryCategory,
    title: String,
    content: String,
    keywords: Vec<String>,
    aliases: Vec<String>,
    created_at: Option<String>,
    kind: &'static str,
}

fn walk_markdown(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_markdown(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "md")
            && !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('.') || name == "MEMORY.md")
        {
            out.push(path);
        }
    }
}

fn parse_scope(relative: &str) -> Option<MemoryScope> {
    if relative.starts_with("global/") {
        return Some(MemoryScope::Global);
    }
    let rest = relative.strip_prefix("workspaces/")?;
    let (workspace, _) = rest.split_once('/')?;
    if workspace.is_empty() {
        return None;
    }
    Some(MemoryScope::Project {
        project_key: workspace.to_owned(),
    })
}

fn yaml_string(mapping: &serde_yaml::Mapping, key: &str) -> Option<String> {
    mapping
        .get(serde_yaml::Value::String(key.to_owned()))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn yaml_list(mapping: &serde_yaml::Mapping, key: &str) -> Vec<String> {
    mapping
        .get(serde_yaml::Value::String(key.to_owned()))
        .and_then(|value| value.as_sequence())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_legacy_file(relative: &str, absolute: &Path) -> Option<Candidate> {
    let scope = parse_scope(relative)?;
    let bytes = std::fs::read(absolute).ok()?;
    let text = String::from_utf8(bytes.clone()).ok()?;
    let document = parse_document(&text).ok()?;
    let source_hash = hash_bytes(&bytes);
    if relative.contains("/observations/_inbox/") {
        let kind = yaml_string(&document.mapping, "type").unwrap_or_else(|| "project".to_owned());
        let category = match kind.as_str() {
            "user" | "feedback" => MemoryCategory::Preferences,
            "project" => MemoryCategory::Decisions,
            _ => MemoryCategory::General,
        };
        let mut lines = document.body.lines();
        let heading = lines
            .by_ref()
            .map(str::trim)
            .find(|line| !line.is_empty())?;
        let statement = heading.trim_start_matches('#').trim().to_owned();
        if statement.is_empty() {
            return None;
        }
        let rest = lines.collect::<Vec<_>>().join("\n");
        let rest = rest.trim();
        let content = if rest.is_empty() {
            statement.clone()
        } else {
            format!("{statement}\n\n{rest}")
        };
        let title: String = statement.chars().take(80).collect();
        let created = yaml_string(&document.mapping, "created_at");
        return Some(Candidate {
            source_rel: relative.to_owned(),
            source_hash,
            bytes,
            scope,
            category,
            title,
            content,
            keywords: yaml_list(&document.mapping, "keywords"),
            aliases: yaml_list(&document.mapping, "aliases"),
            created_at: created,
            kind: "observation",
        });
    }
    if relative.contains("/topics/") {
        let body = document.body.trim();
        if body.is_empty() {
            return None;
        }
        let title = body
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("# ")
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                absolute
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(|stem| stem.replace(['-', '_'], " "))
            })
            .unwrap_or_else(|| "Legacy topic".to_owned());
        let content = body
            .trim_start_matches('#')
            .trim()
            .trim_start_matches(&title)
            .trim();
        let content = if content.is_empty() {
            body.to_owned()
        } else {
            content.to_owned()
        };
        let created = yaml_string(&document.mapping, "created_at")
            .or_else(|| yaml_string(&document.mapping, "updated_at"));
        return Some(Candidate {
            source_rel: relative.to_owned(),
            source_hash,
            bytes,
            scope,
            category: MemoryCategory::General,
            title,
            content,
            keywords: yaml_list(&document.mapping, "tags"),
            aliases: yaml_list(&document.mapping, "aliases"),
            created_at: created,
            kind: "topic",
        });
    }
    None
}

fn normalized(text: &str) -> String {
    let document = parse_document(text);
    let body = document
        .as_ref()
        .map(|document| document.body.as_str())
        .unwrap_or(text);
    // Note bodies carry a generated `# Title` heading; headings are not part
    // of the normalized fact text used for duplicate/conflict comparison.
    body.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn deterministic_node_id(space_id: &str, candidate: &Candidate) -> Result<String, String> {
    let seed = format!(
        "{space_id}\0{}\0{}",
        candidate.source_rel, candidate.source_hash
    );
    deterministic_id("nd", "legacy-memory-migration-v1", seed.as_bytes())
        .map_err(|error| error.to_string())
}

fn deterministic_source_id(space_id: &str, candidate: &Candidate) -> Result<String, String> {
    let seed = format!(
        "{space_id}\0{}\0{}",
        candidate.source_rel, candidate.source_hash
    );
    deterministic_id("src", "legacy-memory-migration-source-v1", seed.as_bytes())
        .map_err(|error| error.to_string())
}

fn read_existing_notes(service: &MindSpaceService, scope: &MemoryScope) -> Vec<(String, String)> {
    let Ok(nodes) = list_memory_nodes(
        service,
        std::slice::from_ref(scope),
        Some(&[NodeStatus::Active, NodeStatus::Draft]),
        None,
    ) else {
        return Vec::new();
    };
    nodes
        .into_iter()
        .filter_map(|memory| {
            let (bytes, _) = service.vault().read_node_file(&memory.node.path).ok()?;
            let text = String::from_utf8(bytes).ok()?;
            Some((memory.node.node_id, normalized(&text)))
        })
        .collect()
}

fn discover_candidates(legacy_root: &Path) -> (Vec<Candidate>, usize, usize) {
    let mut files = Vec::new();
    let global = legacy_root.join("global");
    walk_markdown(&global.join("observations/_inbox"), &mut files);
    walk_markdown(&global.join("topics"), &mut files);
    let workspaces = legacy_root.join("workspaces");
    if let Ok(entries) = std::fs::read_dir(&workspaces) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            walk_markdown(&entry.path().join("observations/_inbox"), &mut files);
            walk_markdown(&entry.path().join("topics"), &mut files);
        }
    }
    files.sort();
    let mut candidates = Vec::new();
    let mut observations = 0usize;
    let mut topics = 0usize;
    for absolute in files {
        let Ok(relative) = absolute.strip_prefix(legacy_root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if let Some(candidate) = parse_legacy_file(&relative, &absolute) {
            if candidate.kind == "observation" {
                observations += 1;
            } else {
                topics += 1;
            }
            candidates.push(candidate);
        }
    }
    (candidates, observations, topics)
}

fn preview_with_service(
    legacy_root: &Path,
    binding: Option<&ResolvedBinding>,
) -> Result<LegacyMigrationPreview, String> {
    let present = legacy_root.is_dir();
    let (candidates, observations, topics) = if present {
        discover_candidates(legacy_root)
    } else {
        (Vec::new(), 0, 0)
    };
    let service = binding.and_then(|binding| {
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).ok()
    });
    let space_id = binding
        .map(|binding| binding.space_id.clone())
        .unwrap_or_default();
    let mut existing_by_scope: std::collections::HashMap<String, Vec<(String, String)>> =
        Default::default();
    let mut entries = Vec::new();
    let mut ready = 0;
    let mut already = 0;
    let mut duplicates = 0;
    let mut conflicts = 0;
    let mut secret_refused = 0;
    let mut seen_new: std::collections::HashSet<String> = Default::default();
    for candidate in &candidates {
        let scope_key = candidate.scope.as_str();
        let existing: Vec<(String, String)> = if let Some(service) = service.as_ref() {
            existing_by_scope
                .entry(scope_key.to_owned())
                .or_insert_with(|| read_existing_notes(service, &candidate.scope))
                .clone()
        } else {
            Vec::new()
        };
        let norm = normalized(&candidate.content);
        let status = if ensure_no_secret(&candidate.content).is_err() {
            secret_refused += 1;
            "secret_refused"
        } else if let Some(service) = service.as_ref() {
            let node_id = deterministic_node_id(&space_id, candidate)?;
            if let Some(memory) = service
                .state()
                .get_node(&space_id, &node_id)
                .map_err(|error| error.to_string())?
            {
                let (bytes, _) = service
                    .vault()
                    .read_node_file(&memory.path)
                    .unwrap_or_default();
                let text = String::from_utf8(bytes).unwrap_or_default();
                if normalized(&text) == norm {
                    already += 1;
                    "already_migrated"
                } else {
                    conflicts += 1;
                    "conflict"
                }
            } else if service
                .state()
                .is_fingerprint_suppressed(&space_id, "node_id", &node_id)
                .map_err(|error| error.to_string())?
                || is_text_suppressed(service.state(), &space_id, &candidate.content)
                    .map_err(|error| error.to_string())?
                || (!candidate.content.trim_start().starts_with('#')
                    && is_text_suppressed(service.state(), &space_id, &candidate.title)
                        .map_err(|error| error.to_string())?)
            {
                // Rollback forgets the imported note. An unchanged legacy
                // copy is not explicit resupply, and must not block newer
                // candidates or create evidence for a suppressed fact.
                conflicts += 1;
                "conflict"
            } else if existing.iter().any(|(_, text)| text == &norm)
                || seen_new.contains(&format!("{scope_key}\u{0}{norm}"))
            {
                duplicates += 1;
                "duplicate"
            } else {
                seen_new.insert(format!("{scope_key}\u{0}{norm}"));
                ready += 1;
                "ready"
            }
        } else if seen_new.insert(format!("{scope_key}\u{0}{norm}")) {
            ready += 1;
            "ready"
        } else {
            duplicates += 1;
            "duplicate"
        };
        let target_path = if status == "ready" {
            let stem = derive_memory_stem(&candidate.title);
            memory_note_path(&candidate.scope, candidate.category, &stem).ok()
        } else {
            None
        };
        entries.push(LegacyMigrationEntry {
            source_path: candidate.source_rel.clone(),
            scope: scope_key.to_owned(),
            category: candidate.category.as_str().to_owned(),
            title: candidate.title.clone(),
            bytes: candidate.bytes.len(),
            status: status.to_owned(),
            target_path,
        });
    }
    Ok(LegacyMigrationPreview {
        legacy_root: legacy_root.to_string_lossy().into_owned(),
        present,
        observations,
        topics,
        ready,
        already_migrated: already,
        duplicates,
        conflicts,
        secret_refused,
        entries,
    })
}

fn journal_path(binding: &ResolvedBinding) -> PathBuf {
    binding.config.state_path.join("legacy-migration.json")
}

fn read_journal(path: &Path) -> Result<Option<MigrationJournal>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| format!("legacy migration journal is invalid: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("legacy migration journal unreadable: {error}")),
    }
}

fn write_journal(path: &Path, journal: &MigrationJournal) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(journal).map_err(|error| error.to_string())?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&temp, path).map_err(|error| error.to_string())
}

fn apply_with_binding(
    legacy_root: &Path,
    binding: &ResolvedBinding,
) -> Result<LegacyMigrationResult, String> {
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
        .map_err(|error| error.to_string())?;
    let space_id = binding.space_id.clone();
    // A SIGKILL during an earlier apply can leave a Vault note written with a
    // deterministic node id before its state row and journal entry committed.
    // Reconcile first so that note is adopted instead of created a second time.
    service
        .reconcile()
        .map_err(|error| format!("legacy migration reconcile failed: {error}"))?;
    let preview = preview_with_service(legacy_root, Some(binding))?;
    let (candidates, _, _) = discover_candidates(legacy_root);
    let jpath = journal_path(binding);
    let mut journal = read_journal(&jpath)?.unwrap_or_else(|| MigrationJournal {
        schema: JOURNAL_SCHEMA,
        legacy_root: legacy_root.to_string_lossy().into_owned(),
        applied_at: now_utc_rfc3339(),
        entries: Vec::new(),
        rolled_back: false,
    });
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let errors = Vec::new();
    for candidate in &candidates {
        let relative = &candidate.source_rel;
        let Some(entry) = preview
            .entries
            .iter()
            .find(|entry| &entry.source_path == relative)
        else {
            continue;
        };
        if entry.status == "already_migrated" {
            skipped += 1;
            let node_id = deterministic_node_id(&space_id, candidate)?;
            // A SIGKILL between creating a note and writing its journal entry
            // leaves an already-migrated note with no rollback record. Re-running
            // apply repairs the journal from the deterministic note identity.
            if let Some(memory) = service
                .state()
                .get_node(&space_id, &node_id)
                .map_err(|error| error.to_string())?
                && !journal.entries.iter().any(|entry| entry.node_id == node_id)
            {
                // A heading or frontmatter edit may leave the normalized
                // body unchanged. Only the actual imported revision can
                // authorize a future rollback, never today's file hash.
                let source_id = deterministic_source_id(&space_id, candidate)?;
                let imported = service
                    .state()
                    .list_revisions_for_node(&space_id, &node_id)
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|rev| {
                        rev.parent_revision_id.is_none()
                            && rev.reason != leveler_mindspace::model::RevisionReason::Adopt
                            && rev.source_ids.contains(&source_id)
                    });
                let Some(imported) = imported else {
                    continue;
                };
                journal.entries.push(JournalEntry {
                    node_id,
                    path: memory.path,
                    source_path: relative.clone(),
                    source_hash: candidate.source_hash.clone(),
                    content_hash: imported.content_hash,
                });
                write_journal(&jpath, &journal)?;
            }
            continue;
        }
        if entry.status != "ready" {
            skipped += 1;
            continue;
        }
        let node_id = deterministic_node_id(&space_id, candidate)?;
        let source_id = deterministic_source_id(&space_id, candidate)?;
        let now = now_utc_rfc3339();
        if service
            .state()
            .get_source(&space_id, &source_id)
            .map_err(|error| error.to_string())?
            .is_none()
        {
            let source = Source {
                schema_version: 1,
                source_id: source_id.clone(),
                space_id: space_id.clone(),
                kind: SourceKind::Manual,
                locator: serde_json::json!({
                    "kind": "legacy_memory_migration",
                    "legacy_path": relative,
                    "legacy_root": "memory",
                    "content_hash": candidate.source_hash,
                }),
                content_hash: Some(candidate.source_hash.clone()),
                artifact_ref: None,
                captured_at: now.clone(),
                evidence_level: EvidenceLevel::Observed,
                verification_note: Some(
                    "Migrated from legacy Memory; original file preserved".to_owned(),
                ),
                status: SourceStatus::Active,
            };
            service
                .state()
                .insert_source(&source)
                .map_err(|error| error.to_string())?;
        }
        let mut draft = MemoryNoteDraft::new(
            candidate.scope.clone(),
            candidate.category,
            &candidate.title,
            &candidate.content,
        );
        draft.status = NodeStatus::Active;
        draft.trust = NodeTrust::EvidenceBacked;
        draft.node_id = Some(node_id.clone());
        draft.source_ids = vec![source_id];
        draft.tags = candidate.keywords.clone();
        draft.aliases = candidate.aliases.clone();
        draft.valid_from = candidate.created_at.clone().and_then(|timestamp| {
            timestamp
                .parse::<i64>()
                .ok()
                .and_then(|seconds| chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0))
                .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        });
        let outcome = create_memory_note(&service, draft, &MemoryActor::user(), &now, false)
            .map_err(|error| error.to_string())?;
        if outcome.status == "applied" {
            #[cfg(feature = "test-crash-barrier")]
            leveler_mindspace::memory_engine::test_barrier::hit("K24");
            applied += 1;
            if let Some(revision_id) = outcome.revision_id.clone() {
                let path = outcome.path.clone();
                let content_hash = service
                    .state()
                    .get_revision(&space_id, &revision_id)
                    .map_err(|error| error.to_string())?
                    .map(|revision| revision.content_hash)
                    .unwrap_or_default();
                if !journal.entries.iter().any(|entry| entry.node_id == node_id) {
                    journal.entries.push(JournalEntry {
                        node_id,
                        path,
                        source_path: relative.clone(),
                        source_hash: candidate.source_hash.clone(),
                        content_hash,
                    });
                    // Persist each applied note's rollback record immediately
                    // so an interruption loses at most the in-flight entry.
                    write_journal(&jpath, &journal)?;
                }
            }
        } else {
            skipped += 1;
        }
    }
    journal.rolled_back = false;
    write_journal(&jpath, &journal)?;
    Ok(LegacyMigrationResult {
        legacy_root: preview.legacy_root,
        applied,
        skipped,
        errors,
        journal_path: jpath.to_string_lossy().into_owned(),
    })
}

fn rollback_with_binding(binding: &ResolvedBinding) -> Result<LegacyMigrationRollback, String> {
    let jpath = journal_path(binding);
    let Some(mut journal) = read_journal(&jpath)? else {
        return Ok(LegacyMigrationRollback {
            removed: 0,
            already_removed: 0,
            skipped_edited: 0,
            errors: Vec::new(),
            journal_path: jpath.to_string_lossy().into_owned(),
        });
    };
    if journal.rolled_back {
        return Ok(LegacyMigrationRollback {
            removed: 0,
            already_removed: journal.entries.len(),
            skipped_edited: 0,
            errors: Vec::new(),
            journal_path: jpath.to_string_lossy().into_owned(),
        });
    }
    let service = MindSpaceService::open_existing(&binding.config, Some(&binding.space_id))
        .map_err(|error| error.to_string())?;
    let mut removed = 0usize;
    let mut already_removed = 0usize;
    let mut skipped_edited = 0usize;
    let mut errors = Vec::new();
    for entry in &journal.entries {
        match resolve_memory_node(&service, &entry.path) {
            Ok(node) => {
                // External editors can change Markdown without first updating
                // SQLite. Reject stale or unbound rollback evidence before
                // creating a tombstone for content the user has since edited.
                if entry.content_hash.is_empty()
                    || node.node_id != entry.node_id
                    || node.content_hash != entry.content_hash
                {
                    skipped_edited += 1;
                    continue;
                }
                match service.vault().file_hash(&entry.path) {
                    Ok(Some(hash)) if hash == entry.content_hash => {}
                    Ok(Some(_)) => {
                        skipped_edited += 1;
                        continue;
                    }
                    Ok(None) => {
                        already_removed += 1;
                        continue;
                    }
                    Err(error) => {
                        errors.push(format!("{}: {error}", entry.path));
                        continue;
                    }
                }
                match forget_memory_note(
                    &service,
                    &entry.path,
                    Some(&node.content_hash),
                    &MemoryActor::user(),
                    ForgetReason::UserRequest,
                ) {
                    Ok(outcome) => {
                        if outcome.quarantined {
                            skipped_edited += 1;
                        } else if outcome.already_forgotten {
                            already_removed += 1;
                        } else {
                            removed += 1;
                            #[cfg(feature = "test-crash-barrier")]
                            leveler_mindspace::memory_engine::test_barrier::hit("K25");
                        }
                    }
                    Err(error) => errors.push(format!("{}: {error}", entry.path)),
                }
            }
            Err(leveler_mindspace::MindSpaceError::NotFound(_)) => already_removed += 1,
            Err(error) => errors.push(format!("{}: {error}", entry.path)),
        }
    }
    // A user-edited note stays in the Vault; keep the journal open so a
    // repeated rollback still reports it as skipped instead of counting it
    // among the entries already removed.
    journal.rolled_back = errors.is_empty() && skipped_edited == 0;
    write_journal(&jpath, &journal)?;
    Ok(LegacyMigrationRollback {
        removed,
        already_removed,
        skipped_edited,
        errors,
        journal_path: jpath.to_string_lossy().into_owned(),
    })
}

impl MindSpaceRuntime {
    pub(crate) fn legacy_memory_root(&self) -> PathBuf {
        self.home_root.join("memory")
    }

    pub(crate) async fn legacy_migration_preview(&self) -> Result<LegacyMigrationPreview, String> {
        let legacy_root = self.legacy_memory_root();
        let binding = self.resolve_binding().ok().flatten();
        tokio::task::spawn_blocking(move || preview_with_service(&legacy_root, binding.as_ref()))
            .await
            .map_err(|error| format!("legacy migration preview task failed: {error}"))?
    }

    pub(crate) async fn apply_legacy_migration(&self) -> Result<LegacyMigrationResult, String> {
        let legacy_root = self.legacy_memory_root();
        let binding = self.resolve_binding()?.ok_or_else(|| {
            "MindSpace is disabled or not initialized; nothing was migrated".to_owned()
        })?;
        tokio::task::spawn_blocking(move || apply_with_binding(&legacy_root, &binding))
            .await
            .map_err(|error| format!("legacy migration apply task failed: {error}"))?
    }

    pub(crate) async fn rollback_legacy_migration(
        &self,
    ) -> Result<LegacyMigrationRollback, String> {
        let binding = self.resolve_binding()?.ok_or_else(|| {
            "MindSpace is disabled or not initialized; nothing was rolled back".to_owned()
        })?;
        tokio::task::spawn_blocking(move || rollback_with_binding(&binding))
            .await
            .map_err(|error| format!("legacy migration rollback task failed: {error}"))?
    }
}
