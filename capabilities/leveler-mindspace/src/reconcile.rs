//! Vault reconciliation: converge state and index with user/editor changes.
//!
//! Order per run: recover commit intents, finish pending tombstones, scan the
//! Vault within bounds, classify each Markdown file (parse failures stay
//! untouched), apply external edits as append-only revisions, preserve stable
//! identity across renames/moves, adopt unmanaged notes with a CAS exchange,
//! detect duplicate identities, mark external deletions, then rebuild the
//! derived index projection.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::blob_store::BlobStore;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange;
use crate::forget::{ForgetRecovery, recover_pending_tombstones};
use crate::ids::new_id;
use crate::index::{IndexNodeInput, SearchIndex};
use crate::markdown::{
    Document, FrontmatterRelation, MarkdownError, ParsedMkp, Wikilink, extract_title,
    minimal_frontmatter_fields, parse_document, parse_wikilinks, path_stem,
};
use crate::model::{
    AuthorActor, Node, NodeStatus, Relation, Revision, RevisionAuthor, RevisionReason, Space,
};
use crate::proposal::{CommitPayload, RecoveryReport, recover_intents, scope_key};
use crate::state::StateStore;
use crate::vault::{ScanIssueKind, ScannedContent, Vault};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReconcileReport {
    pub scanned_files: usize,
    pub unchanged: usize,
    pub adopted: usize,
    pub adopted_existing_identity: usize,
    pub external_edits: usize,
    pub moves: usize,
    pub renames: usize,
    pub deleted: usize,
    pub revived: usize,
    pub parse_errors: usize,
    pub identity_conflicts: usize,
    pub pending_adoptions: usize,
    pub truncated: bool,
    /// True when this reconcile covered the whole Vault in one page.
    #[serde(default)]
    pub scan_complete: bool,
    /// Files after this page in the deterministic scan order (covered by
    /// later reconciles through the persisted cursor).
    #[serde(default)]
    pub remaining_unscanned: usize,
    /// Cursor saved for the next reconcile, when a scan pass is in progress.
    #[serde(default)]
    pub scan_cursor: Option<String>,
    pub index_synced: bool,
    pub index_error: Option<String>,
    pub intent_recovery: RecoveryReport,
    pub forget_recovery: ForgetRecovery,
    pub warnings: Vec<String>,
}

struct GoodFile {
    path: String,
    bytes: Vec<u8>,
    hash: String,
    text: String,
    document: Document,
    mkp: ParsedMkp,
    wikilinks: Vec<Wikilink>,
    body: String,
}

#[derive(Clone)]
struct IndexedContent {
    hash: String,
    body: String,
    wikilinks: Vec<Wikilink>,
}

fn classify_path_change(old_path: &str, new_path: &str) -> &'static str {
    let old = std::path::Path::new(old_path);
    let new = std::path::Path::new(new_path);
    if old.parent() == new.parent() {
        "rename"
    } else {
        "move"
    }
}

fn relations_from_parsed(
    state: &StateStore,
    space_id: &str,
    node_id: &str,
    parsed: &[FrontmatterRelation],
    now: &str,
) -> MindSpaceResult<(Vec<Relation>, Vec<String>)> {
    let mut relations = Vec::with_capacity(parsed.len());
    let mut problems = Vec::new();
    for parsed_relation in parsed {
        if let Some(existing) = state.get_relation(space_id, &parsed_relation.id)?
            && existing.from_node_id != node_id
        {
            problems.push(format!(
                "relation {} is owned by another node {}",
                parsed_relation.id, existing.from_node_id
            ));
            continue;
        }
        let created = state
            .get_relation(space_id, &parsed_relation.id)?
            .map(|relation| relation.created_at)
            .unwrap_or_else(|| now.to_owned());
        let relation = Relation {
            relation_id: parsed_relation.id.clone(),
            space_id: space_id.to_owned(),
            from_node_id: node_id.to_owned(),
            to_node_id: parsed_relation.target.clone(),
            target_space_id: parsed_relation.target_space_id.clone(),
            relation_type: parsed_relation.relation_type,
            status: parsed_relation.status,
            sources: parsed_relation.sources.clone(),
            created_at: created,
            updated_at: now.to_owned(),
            valid_from: None,
            valid_until: None,
            confidence: None,
        };
        if let Err(error) = relation.validate() {
            problems.push(format!(
                "relation {} is invalid: {error}",
                parsed_relation.id
            ));
            continue;
        }
        relations.push(relation);
    }
    Ok((relations, problems))
}

fn node_from_parsed(
    space: &Space,
    existing: Option<&Node>,
    node_id: &str,
    path: &str,
    parsed: &ParsedMkp,
    body: &str,
    content_hash: &str,
    revision_id: &str,
    now: &str,
) -> Node {
    Node {
        schema_version: 1,
        tenant_id: existing
            .map(|node| node.tenant_id.clone())
            .unwrap_or_else(|| space.tenant_id.clone()),
        principal_id: existing
            .map(|node| node.principal_id.clone())
            .unwrap_or_else(|| space.principal_id.clone()),
        space_id: space.space_id.clone(),
        owner_id: existing.and_then(|node| node.owner_id.clone()),
        project_id: existing.and_then(|node| node.project_id.clone()),
        node_id: node_id.to_owned(),
        node_type: parsed.node_type.clone(),
        title: parsed
            .title
            .clone()
            .unwrap_or_else(|| extract_title(body, &path_stem(path))),
        status: parsed.status,
        path: path.to_owned(),
        content_hash: content_hash.to_owned(),
        current_revision_id: revision_id.to_owned(),
        created_at: existing
            .map(|node| node.created_at.clone())
            .or_else(|| parsed.created_at.clone())
            .unwrap_or_else(|| now.to_owned()),
        updated_at: now.to_owned(),
        valid_from: parsed.valid_from.clone(),
        valid_until: parsed.valid_until.clone(),
        trust: parsed.trust,
        source_ids: parsed.source_ids.clone(),
        tags: parsed.tags.clone(),
        aliases: parsed.aliases.clone(),
        memberships: existing
            .map(|node| node.memberships.clone())
            .unwrap_or_default(),
    }
}

fn store_external_change(
    state: &StateStore,
    blobs: &BlobStore,
    space: &Space,
    node: &Node,
    parsed: &ParsedMkp,
    body: &str,
    hash: &str,
    bytes: &[u8],
    revision_reason: RevisionReason,
    now: &str,
) -> MindSpaceResult<(Node, Vec<String>)> {
    blobs.put_if_absent(bytes)?;
    let revision_id = new_id("rev")?;
    let updated_node = node_from_parsed(
        space,
        Some(node),
        &node.node_id,
        &node.path,
        parsed,
        body,
        hash,
        &revision_id,
        now,
    );
    let (relations, problems) = relations_from_parsed(
        state,
        &space.space_id,
        &node.node_id,
        &parsed.relations,
        now,
    )?;
    let revision = Revision {
        revision_id,
        space_id: space.space_id.clone(),
        node_id: node.node_id.clone(),
        parent_revision_id: Some(node.current_revision_id.clone()),
        content_hash: hash.to_owned(),
        blob_ref: BlobStore::blob_ref(hash),
        author: RevisionAuthor {
            principal_id: space.principal_id.clone(),
            actor: AuthorActor::External,
            session_id: None,
            proposal_id: None,
        },
        reason: revision_reason,
        source_ids: parsed.source_ids.clone(),
        created_at: now.to_owned(),
        diff_summary: None,
    };
    let tx = state.begin_immediate()?;
    crate::state::node_upsert_conn(&tx, &updated_node)?;
    crate::state::relation_replace_for_node_conn(&tx, &space.space_id, &node.node_id, &relations)?;
    crate::state::revision_insert_conn(&tx, &revision)?;
    #[cfg(feature = "test-crash-barrier")]
    crate::memory_engine::test_barrier::hit("K10");
    tx.commit()?;
    Ok((updated_node, problems))
}

impl crate::MindSpaceService {
    /// Process one coalesced watcher event for an already bound file. Callers
    /// must perform a full reconcile on `None`, on event loss and on startup.
    /// A single event is never evidence of deletion, a move or a new identity.
    pub fn try_reconcile_changed_path(
        &self,
        path: &str,
    ) -> MindSpaceResult<Option<ReconcileReport>> {
        let (lease, _, now) = self.acquire_file_lease()?;
        let result = self.reconcile_bound_file(path, &lease, &now);
        self.release_file_lease(&lease);
        match result {
            Ok(report) => Ok(report),
            Err(error) => {
                tracing::warn!(%error, "single-file reconciliation needs a full scan");
                Ok(None)
            }
        }
    }

    fn reconcile_bound_file(
        &self,
        path: &str,
        lease: &crate::state::ScopeLease,
        now: &str,
    ) -> MindSpaceResult<Option<ReconcileReport>> {
        let state = self.state();
        let sid = &self.space().space_id;
        let Some(node) = state.get_node_by_path(sid, path)? else {
            return Ok(None);
        };
        if node.status == NodeStatus::Deleted
            || state.requires_full_reconcile(sid)?
            || state.get_index_health(sid)?.is_none_or(|row| row.dirty)
        {
            return Ok(None);
        }
        let index = SearchIndex::open_existing(&self.config().index_db_path())?;
        if index.space_status(sid)?.as_deref() != Some("ready")
            || !index.contains_node_version(&node)?
        {
            return Ok(None);
        }
        let (bytes, hash) = self.vault().read_node_file(path)?;
        let mut report = ReconcileReport {
            scanned_files: 1,
            index_synced: true,
            ..Default::default()
        };
        if hash == node.content_hash {
            report.unchanged = 1;
            return Ok(Some(report));
        }
        // An indexed historical note can acknowledge its own write. Edits still
        // require the full lifecycle and proposal checks.
        if node.status != NodeStatus::Active {
            return Ok(None);
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(None);
        };
        let document = parse_document(text)?;
        let parsed = document.parse_mkp()?;
        if parsed.space_id.as_deref() != Some(sid.as_str())
            || parsed.node_id.as_deref() != Some(&node.node_id)
            || parsed.status != node.status
            || crate::secret::ensure_no_secret(text).is_err()
            || !state.validate_scope_lease(
                &lease.scope_key,
                &lease.owner,
                lease.generation,
                chrono::Utc::now().timestamp(),
            )?
            || self.vault().file_hash(path)?.as_ref() != Some(&hash)
        {
            return Ok(None);
        }
        // A crash between the state and index commits forces the next event
        // down the complete recovery path. Never infer freshness from mtime.
        state.set_index_health(sid, true, Some("external edit"), now)?;
        let (updated, problems) = store_external_change(
            state,
            self.blobs(),
            self.space(),
            &node,
            &parsed,
            &document.body,
            &hash,
            &bytes,
            RevisionReason::ExternalEdit,
            now,
        )?;
        for problem in problems {
            state.upsert_vault_issue(
                sid,
                path,
                "relation_error",
                &problem,
                Some(&hash),
                Some(&node.node_id),
                now,
            )?;
        }
        crate::index::sync_single_node(
            &index,
            sid,
            &updated,
            &document.body,
            &parse_wikilinks(&document.body),
            &state.list_relations(sid)?,
        )?;
        if self.vault().file_hash(path)?.as_ref() != Some(&hash) {
            return Ok(None);
        }
        state.set_index_health(sid, false, None, now)?;
        report.external_edits = 1;
        record_completion(state, sid, lease, &report, now)?;
        Ok(Some(report))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn reconcile(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    conflicts_dir: &std::path::Path,
    space_id: &str,
    owner: &str,
    lease_duration: Duration,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<ReconcileReport> {
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    let scope = scope_key(space_id);
    let lease = state.acquire_scope_lease_bounded(
        &scope,
        owner,
        lease_duration,
        Duration::from_millis(800),
    )?;
    let guard = crate::state::ScopeLeaseGuard::new(state, lease);
    let result = reconcile_with_lease(
        state,
        vault,
        blobs,
        index,
        conflicts_dir,
        &space,
        &scope,
        guard.lease(),
        now_unix,
        now,
    );
    let _ = guard.release();
    result
}

/// Converge under a scope lease the caller already holds.
///
/// File operations mutate the Vault and reconcile in one serialized step, so
/// they pass their lease instead of acquiring a second one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_under_lease(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    conflicts_dir: &std::path::Path,
    space_id: &str,
    lease: &crate::state::ScopeLease,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<ReconcileReport> {
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    let scope = scope_key(space_id);
    reconcile_with_lease(
        state,
        vault,
        blobs,
        index,
        conflicts_dir,
        &space,
        &scope,
        lease,
        now_unix,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn reconcile_with_lease(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    conflicts_dir: &std::path::Path,
    space: &Space,
    scope: &str,
    lease: &crate::state::ScopeLease,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<ReconcileReport> {
    if !state.validate_scope_lease(scope, &lease.owner, lease.generation, now_unix)? {
        return Err(MindSpaceError::StaleLease(format!(
            "reconcile lease for {scope} is stale"
        )));
    }
    let space_id = &space.space_id;
    let intent_recovery = recover_intents(
        state,
        vault,
        blobs,
        index,
        conflicts_dir,
        space_id,
        lease,
        now_unix,
        now,
    )?;
    let forget_recovery = recover_pending_tombstones(state, vault, blobs, index, space_id, now);
    let mut report = ReconcileReport {
        intent_recovery,
        forget_recovery,
        ..ReconcileReport::default()
    };

    let cursor_key = format!("scan_cursor.{space_id}");
    let cursor = state
        .get_meta(&cursor_key)?
        .filter(|value| !value.is_empty());
    let page = vault.scan_markdown_page(cursor.as_deref(), vault.max_scan_files())?;
    report.scanned_files = page.files.len();
    report.truncated = page.truncated;
    report.scan_complete = page.listing_complete && page.remaining == 0;
    report.remaining_unscanned = page.remaining;
    report.scan_cursor = page.next_cursor.clone();

    state.clear_vault_issues(space_id)?;
    state.clear_identity_conflicts(space_id)?;
    state.clear_pending_adoptions(space_id)?;

    for issue in &page.issues {
        let kind = match issue.kind {
            ScanIssueKind::TooLarge => "file_too_large",
            ScanIssueKind::ReadError => "read_error",
            ScanIssueKind::SymlinkIgnored => "symlink_ignored",
            ScanIssueKind::NonRegular => "non_regular",
            ScanIssueKind::ScanLimit => "scan_limit",
        };
        state.upsert_vault_issue(space_id, &issue.path, kind, &issue.detail, None, None, now)?;
        if issue.kind == ScanIssueKind::ScanLimit {
            report.warnings.push(issue.detail.clone());
        }
    }
    if page.remaining > 0 {
        let detail = format!(
            "scan paused after {} file(s); {} file(s) remain for later reconciles (progress saved)",
            page.files.len(),
            page.remaining
        );
        state.upsert_vault_issue(space_id, ".", "scan_limit", &detail, None, None, now)?;
        report.warnings.push(detail);
    }

    let existing_nodes = state.list_nodes(space_id, true)?;
    let mut nodes_by_id: HashMap<String, Node> = existing_nodes
        .iter()
        .cloned()
        .map(|node| (node.node_id.clone(), node))
        .collect();
    let nodes_by_path: HashMap<String, String> = existing_nodes
        .iter()
        .map(|node| (node.path.clone(), node.node_id.clone()))
        .collect();

    // The complete directory listing (not only this page) proves which paths
    // exist, so a file deferred to a later page is never mistaken for deleted.
    let mut present_paths: HashSet<String> = page.listing_paths.iter().cloned().collect();
    let mut good_files: Vec<GoodFile> = Vec::new();
    let mut failed_paths: HashSet<String> = HashSet::new();

    for scanned in &page.files {
        let content = match &scanned.content {
            ScannedContent::Read { bytes, hash } => (bytes.clone(), hash.clone()),
            ScannedContent::Error { .. } => {
                failed_paths.insert(scanned.path.clone());
                continue;
            }
        };
        let (bytes, hash) = content;
        let text = match String::from_utf8(bytes.clone()) {
            Ok(text) => text,
            Err(_) => {
                state.upsert_vault_issue(
                    space_id,
                    &scanned.path,
                    "parse_error",
                    "file is not valid UTF-8",
                    Some(&hash),
                    nodes_by_path.get(&scanned.path).map(String::as_str),
                    now,
                )?;
                report.parse_errors += 1;
                failed_paths.insert(scanned.path.clone());
                continue;
            }
        };
        let document = match parse_document(&text) {
            Ok(document) => document,
            Err(error) => {
                let kind = match error {
                    MarkdownError::UnsupportedVersion(_) => "unsupported_version",
                    _ => "parse_error",
                };
                state.upsert_vault_issue(
                    space_id,
                    &scanned.path,
                    kind,
                    &error.to_string(),
                    Some(&hash),
                    nodes_by_path.get(&scanned.path).map(String::as_str),
                    now,
                )?;
                report.parse_errors += 1;
                failed_paths.insert(scanned.path.clone());
                continue;
            }
        };
        let mkp = match document.parse_mkp() {
            Ok(mkp) => mkp,
            Err(error) => {
                let kind = match error {
                    MarkdownError::UnsupportedVersion(_) => "unsupported_version",
                    _ => "parse_error",
                };
                state.upsert_vault_issue(
                    space_id,
                    &scanned.path,
                    kind,
                    &error.to_string(),
                    Some(&hash),
                    nodes_by_path.get(&scanned.path).map(String::as_str),
                    now,
                )?;
                report.parse_errors += 1;
                failed_paths.insert(scanned.path.clone());
                continue;
            }
        };
        let wikilinks = parse_wikilinks(&document.body);
        let body = document.body.clone();
        good_files.push(GoodFile {
            path: scanned.path.clone(),
            bytes,
            hash,
            text,
            document,
            mkp,
            wikilinks,
            body,
        });
    }

    // Missing-file inference is safe only from a complete directory listing;
    // the per-page file budget does not limit which paths exist.
    let can_infer_missing = page.listing_complete;
    let mut path_content: HashMap<String, IndexedContent> = HashMap::new();
    let mut changed_nodes: HashSet<String> = HashSet::new();
    let mut unresolved_files: Vec<GoodFile> = Vec::new();

    // First pass: files already bound to a known path.
    for file in good_files {
        if let Some(space_id_in_file) = file.mkp.space_id.as_deref()
            && space_id_in_file != space_id
        {
            state.upsert_vault_issue(
                space_id,
                &file.path,
                "foreign_space",
                &format!("mkp_space {space_id_in_file} does not belong to this Space"),
                Some(&file.hash),
                None,
                now,
            )?;
            report
                .warnings
                .push(format!("foreign space file left untouched: {}", file.path));
            continue;
        }
        let bound_node_id = nodes_by_path.get(&file.path).cloned();
        let Some(bound_node_id) = bound_node_id else {
            unresolved_files.push(file);
            continue;
        };
        let Some(node) = nodes_by_id.get(&bound_node_id).cloned() else {
            unresolved_files.push(file);
            continue;
        };
        match file.mkp.node_id.as_deref() {
            Some(declared) if declared != node.node_id => {
                let conflict_with = nodes_by_id.get(declared).cloned();
                if let Some(other) = &conflict_with {
                    state.insert_identity_conflict(
                        space_id,
                        declared,
                        &other.path,
                        &file.path,
                        Some("frontmatter node_id belongs to another file"),
                        now,
                    )?;
                } else {
                    state.insert_identity_conflict(
                        space_id,
                        declared,
                        &node.path,
                        &file.path,
                        Some(&format!(
                            "path is bound to {} but frontmatter declares {declared}",
                            node.node_id
                        )),
                        now,
                    )?;
                }
                state.upsert_vault_issue(
                    space_id,
                    &file.path,
                    "identity_conflict",
                    &format!(
                        "frontmatter mkp_node {declared} conflicts with bound node {}",
                        node.node_id
                    ),
                    Some(&file.hash),
                    Some(&node.node_id),
                    now,
                )?;
                report.identity_conflicts += 1;
                continue;
            }
            None => {
                state.upsert_vault_issue(
                    space_id,
                    &file.path,
                    "identity_missing",
                    "frontmatter no longer declares mkp_node; binding kept",
                    Some(&file.hash),
                    Some(&node.node_id),
                    now,
                )?;
            }
            _ => {}
        }
        if file.hash != node.content_hash
            && record_secret_refusal(state, space_id, &file, Some(&node.node_id), now)?
        {
            continue;
        }
        if file.hash == node.content_hash {
            if node.status == NodeStatus::Deleted {
                let mut revived = node.clone();
                revived.status = file.mkp.status;
                revived.updated_at = now.to_owned();
                state.update_node(&revived)?;
                nodes_by_id.insert(revived.node_id.clone(), revived.clone());
                changed_nodes.insert(revived.node_id.clone());
                report.revived += 1;
                let (_, problems) = relations_from_parsed(
                    state,
                    space_id,
                    &revived.node_id,
                    &file.mkp.relations,
                    now,
                )?;
                for problem in problems {
                    state.upsert_vault_issue(
                        space_id,
                        &file.path,
                        "relation_error",
                        &problem,
                        Some(&file.hash),
                        Some(&revived.node_id),
                        now,
                    )?;
                }
            } else {
                report.unchanged += 1;
            }
            path_content.insert(
                file.path.clone(),
                IndexedContent {
                    hash: file.hash.clone(),
                    body: file.body.clone(),
                    wikilinks: file.wikilinks.clone(),
                },
            );
            continue;
        }
        let (updated, problems) = store_external_change(
            state,
            blobs,
            space,
            &node,
            &file.mkp,
            &file.body,
            &file.hash,
            &file.bytes,
            RevisionReason::ExternalEdit,
            now,
        )?;
        for problem in problems {
            state.upsert_vault_issue(
                space_id,
                &file.path,
                "relation_error",
                &problem,
                Some(&file.hash),
                Some(&node.node_id),
                now,
            )?;
        }
        nodes_by_id.insert(updated.node_id.clone(), updated.clone());
        changed_nodes.insert(updated.node_id.clone());
        report.external_edits += 1;
        path_content.insert(
            file.path.clone(),
            IndexedContent {
                hash: file.hash.clone(),
                body: file.body.clone(),
                wikilinks: file.wikilinks.clone(),
            },
        );
        let _ = file.text;
    }

    // Missing candidate nodes: known paths absent from the scan, excluding
    // files that exist but failed to parse/read.
    let mut missing_nodes: Vec<String> = nodes_by_id
        .values()
        .filter(|node| {
            node.status != NodeStatus::Deleted
                && !present_paths.contains(&node.path)
                && !failed_paths.contains(&node.path)
        })
        .map(|node| node.node_id.clone())
        .collect();
    missing_nodes.sort();

    // Second pass: unmanaged paths (new notes, moves, duplicates).
    for file in unresolved_files {
        present_paths.insert(file.path.clone());
        if !can_infer_missing {
            state.upsert_vault_issue(
                space_id,
                &file.path,
                "scan_truncated",
                "scan limit reached; new files left untouched",
                Some(&file.hash),
                None,
                now,
            )?;
            continue;
        }
        if file.mkp.node_id.is_some() {
            let declared = file.mkp.node_id.clone().unwrap_or_default();
            if let Some(existing) = state.get_node(space_id, &declared)? {
                if existing.path == file.path {
                    // path map was stale only if state changed mid-run; treat as unchanged.
                    path_content.insert(
                        file.path.clone(),
                        IndexedContent {
                            hash: file.hash.clone(),
                            body: file.body.clone(),
                            wikilinks: file.wikilinks.clone(),
                        },
                    );
                    continue;
                }
                if present_paths.contains(&existing.path) && existing.path != file.path {
                    state.insert_identity_conflict(
                        space_id,
                        &declared,
                        &existing.path,
                        &file.path,
                        Some("duplicate mkp_node across two files"),
                        now,
                    )?;
                    state.upsert_vault_issue(
                        space_id,
                        &file.path,
                        "duplicate_node_id",
                        &format!(
                            "mkp_node {declared} is already present at {}",
                            existing.path
                        ),
                        Some(&file.hash),
                        Some(&declared),
                        now,
                    )?;
                    report.identity_conflicts += 1;
                    continue;
                }
                // Move/rename of an existing identity.
                let old_path = existing.path.clone();
                let mut updated = existing.clone();
                updated.path = file.path.clone();
                updated.updated_at = now.to_owned();
                let has_content_change = file.hash != existing.content_hash;
                if has_content_change
                    && record_secret_refusal(state, space_id, &file, Some(&declared), now)?
                {
                    continue;
                }
                let (new_node, problems) = if has_content_change {
                    let (node, problems) = store_external_change(
                        state,
                        blobs,
                        space,
                        &Node {
                            path: file.path.clone(),
                            ..existing.clone()
                        },
                        &file.mkp,
                        &file.body,
                        &file.hash,
                        &file.bytes,
                        RevisionReason::ExternalEdit,
                        now,
                    )?;
                    // Ensure stored path is the new one.
                    let mut node = node;
                    node.path = file.path.clone();
                    state.update_node(&node)?;
                    (node, problems)
                } else {
                    state.update_node(&updated)?;
                    let (_, problems) = relations_from_parsed(
                        state,
                        space_id,
                        &existing.node_id,
                        &file.mkp.relations,
                        now,
                    )?;
                    (updated, problems)
                };
                let change_kind = classify_path_change(&old_path, &file.path);
                if change_kind == "rename" {
                    report.renames += 1;
                } else {
                    report.moves += 1;
                }
                state.add_path_history(
                    space_id,
                    &new_node.node_id,
                    Some(&old_path),
                    &file.path,
                    now,
                    change_kind,
                )?;
                state.record_audit(
                    Some(space_id),
                    Some("external"),
                    "path_changed",
                    Some("node"),
                    Some(&new_node.node_id),
                    Some(&serde_json::json!({"old_path": old_path, "new_path": file.path, "kind": change_kind})),
                    now,
                )?;
                for problem in problems {
                    state.upsert_vault_issue(
                        space_id,
                        &file.path,
                        "relation_error",
                        &problem,
                        Some(&file.hash),
                        Some(&new_node.node_id),
                        now,
                    )?;
                }
                nodes_by_id.insert(new_node.node_id.clone(), new_node.clone());
                path_content.insert(
                    file.path.clone(),
                    IndexedContent {
                        hash: new_node.content_hash.clone(),
                        body: file.body.clone(),
                        wikilinks: file.wikilinks.clone(),
                    },
                );
                changed_nodes.insert(new_node.node_id.clone());
                continue;
            }
            // Existing identity not in state, or tombstoned identity.
            if state.is_fingerprint_suppressed(space_id, "node_id", &declared)?
                || state.is_fingerprint_suppressed(space_id, "content_hash", &file.hash)?
                || state.is_fingerprint_suppressed(space_id, "path", &file.path)?
            {
                state.upsert_vault_issue(
                    space_id,
                    &file.path,
                    "suppressed_content",
                    "file is suppressed by a prior forget",
                    Some(&file.hash),
                    Some(&declared),
                    now,
                )?;
                continue;
            }
            // Adopt a pre-existing frontmatter identity without rewriting the file.
            if record_secret_refusal(state, space_id, &file, Some(&declared), now)? {
                continue;
            }
            let adopted = adopt_existing_identity(state, blobs, space, &file, &declared, now)?;
            nodes_by_id.insert(adopted.node_id.clone(), adopted);
            path_content.insert(
                file.path.clone(),
                IndexedContent {
                    hash: file.hash.clone(),
                    body: file.body.clone(),
                    wikilinks: file.wikilinks.clone(),
                },
            );
            changed_nodes.insert(declared);
            report.adopted_existing_identity += 1;
            continue;
        }

        // Unmanaged file without mkp_node.
        if state.is_fingerprint_suppressed(space_id, "path", &file.path)?
            || state.is_fingerprint_suppressed(space_id, "content_hash", &file.hash)?
        {
            state.upsert_vault_issue(
                space_id,
                &file.path,
                "suppressed_content",
                "path or content is suppressed by a prior forget",
                Some(&file.hash),
                None,
                now,
            )?;
            continue;
        }
        // Content hash move match against missing nodes (unique only).
        let matches: Vec<String> = missing_nodes
            .iter()
            .filter(|node_id| {
                nodes_by_id
                    .get(*node_id)
                    .is_some_and(|node| node.content_hash == file.hash)
            })
            .cloned()
            .collect();
        if matches.len() == 1 {
            let node_id = matches[0].clone();
            let existing = nodes_by_id
                .get(&node_id)
                .cloned()
                .expect("matched node exists");
            let old_path = existing.path.clone();
            let mut updated = existing.clone();
            updated.path = file.path.clone();
            updated.updated_at = now.to_owned();
            state.update_node(&updated)?;
            let (_, problems) =
                relations_from_parsed(state, space_id, &node_id, &file.mkp.relations, now)?;
            for problem in problems {
                state.upsert_vault_issue(
                    space_id,
                    &file.path,
                    "relation_error",
                    &problem,
                    Some(&file.hash),
                    Some(&node_id),
                    now,
                )?;
            }
            state.upsert_vault_issue(
                space_id,
                &file.path,
                "identity_missing",
                "moved file has no mkp_node; identity kept by unique content match",
                Some(&file.hash),
                Some(&node_id),
                now,
            )?;
            let change_kind = classify_path_change(&old_path, &file.path);
            if change_kind == "rename" {
                report.renames += 1;
            } else {
                report.moves += 1;
            }
            state.add_path_history(
                space_id,
                &node_id,
                Some(&old_path),
                &file.path,
                now,
                change_kind,
            )?;
            nodes_by_id.insert(node_id.clone(), updated);
            missing_nodes.retain(|id| id != &node_id);
            path_content.insert(
                file.path.clone(),
                IndexedContent {
                    hash: file.hash.clone(),
                    body: file.body.clone(),
                    wikilinks: file.wikilinks.clone(),
                },
            );
            changed_nodes.insert(node_id);
            continue;
        }
        if matches.len() > 1 {
            state.upsert_vault_issue(
                space_id,
                &file.path,
                "ambiguous_move",
                "multiple missing nodes share this content hash; file left untouched",
                Some(&file.hash),
                None,
                now,
            )?;
            continue;
        }
        // Fresh adoption with minimal frontmatter via CAS exchange.
        match adopt_new_file(state, vault, blobs, space, lease, &file, now) {
            Ok(adopted) => {
                let adopted_node = adopted.0;
                let adopted_body = adopted.1;
                let adopted_wikilinks = adopted.2;
                nodes_by_id.insert(adopted_node.node_id.clone(), adopted_node.clone());
                path_content.insert(
                    file.path.clone(),
                    IndexedContent {
                        hash: adopted_node.content_hash.clone(),
                        body: adopted_body,
                        wikilinks: adopted_wikilinks,
                    },
                );
                changed_nodes.insert(adopted_node.node_id);
                report.adopted += 1;
            }
            Err(AdoptError::ExchangeConflict) => {}
            Err(AdoptError::Temporary { detail }) => {
                report
                    .warnings
                    .push(format!("adoption deferred for {}: {detail}", file.path));
            }
            Err(AdoptError::Fatal(error)) => return Err(error),
        }
    }

    // Remaining missing nodes become external deletions when inference is safe.
    if can_infer_missing {
        for node_id in missing_nodes {
            let Some(node) = nodes_by_id.get(&node_id).cloned() else {
                continue;
            };
            if node.status == NodeStatus::Deleted {
                continue;
            }
            if failed_paths.contains(&node.path) || present_paths.contains(&node.path) {
                continue;
            }
            let mut deleted = node.clone();
            deleted.status = NodeStatus::Deleted;
            deleted.updated_at = now.to_owned();
            state.update_node(&deleted)?;
            state.record_audit(
                Some(space_id),
                Some("external"),
                "node_deleted_externally",
                Some("node"),
                Some(&node_id),
                Some(&serde_json::json!({"path": node.path})),
                now,
            )?;
            nodes_by_id.insert(node_id.clone(), deleted);
            changed_nodes.insert(node_id);
            report.deleted += 1;
        }
    }

    // Pending adoptions recorded during this run are reflected in health; the
    // report counts whatever is currently persisted.
    report.pending_adoptions = state.list_pending_adoptions(space_id)?.len();

    // Synchronize derived index from a fresh state snapshot.
    if let Some(index) = index {
        match sync_index_snapshot(state, index, space_id, &path_content, now) {
            Ok(()) => {
                report.index_synced = true;
                let _ = state.set_index_health(space_id, false, None, now);
            }
            Err(error) => {
                report.index_synced = false;
                report.index_error = Some(error.to_string());
                let _ = state.set_index_health(space_id, true, Some(&error.to_string()), now);
            }
        }
    } else {
        report.index_synced = false;
        report.index_error = Some("index database unavailable".to_owned());
    }

    record_completion(state, space_id, lease, &report, now)?;
    state.set_meta(
        &format!("scan_cursor.{space_id}"),
        report.scan_cursor.as_deref().unwrap_or(""),
    )?;
    Ok(report)
}

fn record_completion(
    state: &StateStore,
    space_id: &str,
    lease: &crate::state::ScopeLease,
    report: &ReconcileReport,
    now: &str,
) -> MindSpaceResult<()> {
    state.record_audit(
        Some(space_id),
        Some(&lease.owner),
        "reconcile_completed",
        Some("space"),
        Some(space_id),
        Some(&serde_json::json!({
            "scanned": report.scanned_files,
            "adopted": report.adopted,
            "external_edits": report.external_edits,
            "deleted": report.deleted,
            "parse_errors": report.parse_errors,
            "identity_conflicts": report.identity_conflicts,
            "truncated": report.truncated,
            "scan_complete": report.scan_complete,
            "remaining_unscanned": report.remaining_unscanned,
        })),
        now,
    )?;
    Ok(())
}

enum AdoptError {
    ExchangeConflict,
    Temporary { detail: String },
    Fatal(MindSpaceError),
}

/// Refuse external bytes that contain a detected credential shape. The Vault
/// file belongs to the user and stays untouched; state, revisions and the
/// derived index keep the last admitted content.
fn record_secret_refusal(
    state: &StateStore,
    space_id: &str,
    file: &GoodFile,
    node_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<bool> {
    let Err(detection) = crate::secret::ensure_no_secret(&file.text) else {
        return Ok(false);
    };
    state.upsert_vault_issue(
        space_id,
        &file.path,
        "secret_detected",
        &format!("external content refused: {detection}"),
        Some(&file.hash),
        node_id,
        now,
    )?;
    Ok(true)
}

fn adopt_new_file(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    space: &Space,
    lease: &crate::state::ScopeLease,
    file: &GoodFile,
    now: &str,
) -> Result<(Node, String, Vec<Wikilink>), AdoptError> {
    let node_id = new_id("nd").map_err(|error| AdoptError::Fatal(error.into()))?;
    let title = file
        .mkp
        .title
        .clone()
        .unwrap_or_else(|| extract_title(&file.body, &path_stem(&file.path)));
    // Notes adopted under the unified memory tree become memory notes unless
    // the author explicitly chose another type in frontmatter.
    let inferred_type = if file.mkp.node_id.is_none()
        && crate::memory::is_memory_tree(&file.path)
        && !file
            .document
            .mapping
            .contains_key(serde_yaml::Value::String("mkp_type".to_owned()))
    {
        "memory".to_owned()
    } else {
        file.mkp.node_type.clone()
    };
    let mut fields = minimal_frontmatter_fields(
        &space.space_id,
        &node_id,
        &inferred_type,
        &title,
        file.mkp.status,
        file.mkp.created_at.as_deref().unwrap_or(now),
        now,
    );
    // Preserve user-written optional fields that were already present; only
    // the minimal identity fields above are inserted when missing.
    fields.retain(|(key, _)| {
        !file
            .document
            .mapping
            .contains_key(serde_yaml::Value::String(key.clone()))
    });
    let candidate = match file
        .document
        .insert_missing_fields_preserving_bytes(&fields)
    {
        Ok(candidate) => candidate,
        Err(error) => {
            let detail = error.to_string();
            let _ = state.upsert_pending_adoption(
                &space.space_id,
                &file.path,
                &file.hash,
                &detail,
                now,
            );
            let _ = state.upsert_vault_issue(
                &space.space_id,
                &file.path,
                "pending_adopt",
                &detail,
                Some(&file.hash),
                None,
                now,
            );
            return Err(AdoptError::Temporary { detail });
        }
    };
    if candidate.len() as u64 > 1024 * 1024 {
        let detail = "adoption candidate too large".to_owned();
        let _ =
            state.upsert_pending_adoption(&space.space_id, &file.path, &file.hash, &detail, now);
        return Err(AdoptError::Temporary { detail });
    }
    if let Err(detection) = crate::secret::ensure_no_secret(&candidate) {
        let detail = format!("adoption refused: {detection}");
        let _ =
            state.upsert_pending_adoption(&space.space_id, &file.path, &file.hash, &detail, now);
        let _ = state.upsert_vault_issue(
            &space.space_id,
            &file.path,
            "pending_adopt",
            &detail,
            Some(&file.hash),
            None,
            now,
        );
        return Err(AdoptError::Temporary { detail });
    }
    let absolute = vault
        .absolute_for_node_path(&file.path)
        .map_err(AdoptError::Fatal)?;
    if let Err(error) = vault.ensure_parent_dirs(&absolute) {
        return Err(AdoptError::Fatal(error));
    }
    let new_hash = exchange::hash_bytes(candidate.as_bytes());
    if let Err(error) = blobs.put_if_absent(candidate.as_bytes()) {
        return Err(AdoptError::Fatal(error));
    }
    let revision_id = new_id("rev").map_err(|error| AdoptError::Fatal(error.into()))?;
    let intent_id = new_id("op").map_err(|error| AdoptError::Fatal(error.into()))?;
    let payload = CommitPayload {
        node_id: node_id.clone(),
        path: file.path.clone(),
        revision_id: revision_id.clone(),
        parent_revision_id: None,
        author: RevisionAuthor {
            principal_id: space.principal_id.clone(),
            actor: AuthorActor::External,
            session_id: None,
            proposal_id: None,
        },
        reason: RevisionReason::Adopt,
        source_ids: file.mkp.source_ids.clone(),
        created_at: now.to_owned(),
    };
    let payload_json =
        serde_json::to_string(&payload).map_err(|error| AdoptError::Fatal(error.into()))?;
    let prepared = match exchange::prepare_candidate(&absolute, candidate.as_bytes()) {
        Ok(prepared) => prepared,
        Err(error) => {
            let detail = error.to_string();
            let _ = state.upsert_pending_adoption(
                &space.space_id,
                &file.path,
                &file.hash,
                &detail,
                now,
            );
            let _ = state.upsert_vault_issue(
                &space.space_id,
                &file.path,
                "pending_adopt",
                &detail,
                Some(&file.hash),
                None,
                now,
            );
            return Err(AdoptError::Temporary { detail });
        }
    };
    let intent = crate::state::CommitIntent {
        intent_id: intent_id.clone(),
        space_id: space.space_id.clone(),
        proposal_id: None,
        node_id: Some(node_id.clone()),
        target_path: file.path.clone(),
        base_hash: Some(file.hash.clone()),
        new_hash: new_hash.clone(),
        candidate_blob: BlobStore::blob_ref(&new_hash),
        temp_path: Some(prepared.temp_path.to_string_lossy().into_owned()),
        lease_generation: lease.generation,
        phase: "prepared".to_owned(),
        payload_json,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };
    if let Err(error) = state.insert_commit_intent(&intent) {
        exchange::discard_prepared(&prepared);
        return Err(AdoptError::Fatal(error));
    }
    match exchange::write_prepared(&absolute, Some(&file.hash), &prepared) {
        Ok(exchange::WriteOutcome::Applied {
            new_hash: applied, ..
        }) if applied == new_hash => {
            let tx = state.begin_immediate().map_err(AdoptError::Fatal)?;
            let finalized = crate::proposal::finalize_intent_tx(
                &tx,
                state,
                &space.space_id,
                &intent,
                &payload,
                &candidate,
                now,
            );
            let (node, _, _) = match finalized {
                Ok(value) => value,
                Err(error) => {
                    drop(tx);
                    return Err(AdoptError::Fatal(error));
                }
            };
            if let Err(error) = tx.commit() {
                return Err(AdoptError::Fatal(error.into()));
            }
            let _ = state.remove_pending_adoption(&space.space_id, &file.path);
            let document = match parse_document(&candidate) {
                Ok(document) => document,
                Err(error) => return Err(AdoptError::Fatal(error.into())),
            };
            let body = document.body.clone();
            let wikilinks = parse_wikilinks(&body);
            Ok((node, body, wikilinks))
        }
        Ok(exchange::WriteOutcome::Conflict {
            expected_base,
            actual_hash,
        }) => {
            exchange::discard_prepared(&prepared);
            let mut conflicted = intent.clone();
            conflicted.phase = "conflicted".to_owned();
            conflicted.updated_at = now.to_owned();
            let _ = state.update_commit_intent(&conflicted);
            let detail = format!(
                "adoption exchange conflicted: expected {expected_base:?}, found {actual_hash:?}"
            );
            let _ = state.upsert_pending_adoption(
                &space.space_id,
                &file.path,
                &file.hash,
                &detail,
                now,
            );
            let _ = state.upsert_vault_issue(
                &space.space_id,
                &file.path,
                "pending_adopt",
                &detail,
                Some(&file.hash),
                None,
                now,
            );
            Err(AdoptError::ExchangeConflict)
        }
        Ok(exchange::WriteOutcome::Applied { .. }) => {
            exchange::discard_prepared(&prepared);
            Err(AdoptError::Temporary {
                detail: "adoption exchange produced unexpected hash".to_owned(),
            })
        }
        Err(error) => {
            let critical = matches!(error, exchange::ExchangeError::RollbackFailed { .. });
            if !critical {
                exchange::discard_prepared(&prepared);
            } else {
                let mut critical_intent = intent.clone();
                critical_intent.phase = "critical".to_owned();
                critical_intent.updated_at = now.to_owned();
                let _ = state.update_commit_intent(&critical_intent);
            }
            let detail = error.to_string();
            let _ = state.upsert_pending_adoption(
                &space.space_id,
                &file.path,
                &file.hash,
                &detail,
                now,
            );
            let _ = state.upsert_vault_issue(
                &space.space_id,
                &file.path,
                "pending_adopt",
                &detail,
                Some(&file.hash),
                None,
                now,
            );
            if critical {
                return Err(AdoptError::Fatal(error.into()));
            }
            Err(AdoptError::Temporary { detail })
        }
    }
}

fn adopt_existing_identity(
    state: &StateStore,
    blobs: &BlobStore,
    space: &Space,
    file: &GoodFile,
    node_id: &str,
    now: &str,
) -> MindSpaceResult<Node> {
    blobs.put_if_absent(&file.bytes)?;
    let revision_id = new_id("rev")?;
    let node = node_from_parsed(
        space,
        None,
        node_id,
        &file.path,
        &file.mkp,
        &file.body,
        &file.hash,
        &revision_id,
        now,
    );
    let (relations, problems) =
        relations_from_parsed(state, &space.space_id, node_id, &file.mkp.relations, now)?;
    for problem in problems {
        state.upsert_vault_issue(
            &space.space_id,
            &file.path,
            "relation_error",
            &problem,
            Some(&file.hash),
            Some(node_id),
            now,
        )?;
    }
    let revision = Revision {
        revision_id,
        space_id: space.space_id.clone(),
        node_id: node_id.to_owned(),
        parent_revision_id: None,
        content_hash: file.hash.clone(),
        blob_ref: BlobStore::blob_ref(&file.hash),
        author: RevisionAuthor {
            principal_id: space.principal_id.clone(),
            actor: AuthorActor::External,
            session_id: None,
            proposal_id: None,
        },
        reason: RevisionReason::Adopt,
        source_ids: file.mkp.source_ids.clone(),
        created_at: now.to_owned(),
        diff_summary: None,
    };
    let tx = state.begin_immediate()?;
    crate::state::node_upsert_conn(&tx, &node)?;
    crate::state::relation_replace_for_node_conn(&tx, &space.space_id, node_id, &relations)?;
    crate::state::revision_insert_conn(&tx, &revision)?;
    tx.commit()?;
    Ok(node)
}

fn sync_index_snapshot(
    state: &StateStore,
    index: &SearchIndex,
    space_id: &str,
    path_content: &HashMap<String, IndexedContent>,
    now: &str,
) -> MindSpaceResult<()> {
    let nodes = state.list_nodes(space_id, true)?;
    let relations = state.list_relations(space_id)?;
    let mut inputs = Vec::with_capacity(nodes.len());
    for node in nodes {
        if node.status == NodeStatus::Deleted {
            inputs.push(IndexNodeInput {
                node,
                content: None,
                wikilinks: Vec::new(),
            });
            continue;
        }
        let content = path_content.get(&node.path).and_then(|indexed| {
            if indexed.hash == node.content_hash {
                Some(indexed.body.clone())
            } else {
                None
            }
        });
        let wikilinks = if content.is_some() {
            path_content
                .get(&node.path)
                .map(|indexed| indexed.wikilinks.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        inputs.push(IndexNodeInput {
            node,
            content,
            wikilinks,
        });
    }
    index.sync_space(space_id, &inputs, &relations)?;
    let _ = now;
    Ok(())
}
