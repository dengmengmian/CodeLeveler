//! Desktop storage maintenance uses the CodeLeveler filesystem authority.

use leveler_client_protocol::UiTaskStatus;
use leveler_core::{LevelerHome, SessionId};
use leveler_project::hygiene::{
    CleanupPlan, execute_tool_cache_cleanup, plan_tool_cache_cleanup, storage_file_bytes,
    storage_inventory,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct StorageMaintenance {
    preview: Option<StoragePreview>,
}

struct StoragePreview {
    id: String,
    files: CleanupPlan,
    compaction: Vec<Compaction>,
}

struct Compaction {
    path: PathBuf,
    pages: u32,
    bytes: u64,
}

impl StorageMaintenance {
    pub(crate) async fn usage(
        &mut self,
        home: LevelerHome,
        params: Value,
    ) -> anyhow::Result<Value> {
        anyhow::ensure!(
            params.is_null() || params.as_object().is_some_and(|params| params.is_empty()),
            "storage usage takes no parameters"
        );
        self.preview = None;
        let (compaction, incomplete_compaction) = plan_compaction(&home).await;
        let managed_paths = managed_workspace_paths(&home).await;
        let (inventory, plan, workspace_bytes) = tokio::task::spawn_blocking(move || {
            let options = crate::clean_cmd::options_from_config(&home);
            let workspace_bytes = managed_paths.map(|paths| managed_workspace_size(&home, paths));
            (
                storage_inventory(&home),
                plan_tool_cache_cleanup(&home, &options),
                workspace_bytes,
            )
        })
        .await?;
        let preview_id = leveler_core::new_uuid_string();
        let compaction_bytes = compaction
            .iter()
            .map(|entry| entry.bytes)
            .fold(0, u64::saturating_add);
        let result = json!({
            "total_bytes": inventory.total_bytes(),
            "categories": inventory.bytes.into_iter().map(|(kind, bytes)| json!({"kind": kind, "bytes": bytes})).collect::<Vec<_>>(),
            "reclaimable_bytes": plan.safe_bytes().saturating_add(compaction_bytes),
            "reclaimable_entries": plan.entries.len() + compaction.len(),
            "compaction_entries": compaction.len(),
            "compaction_bytes": compaction_bytes,
            "preview_id": preview_id,
            "managed_workspace_bytes": workspace_bytes.as_ref().ok().map(|(bytes, _)| *bytes),
            "incomplete": inventory.incomplete || incomplete_compaction || !matches!(workspace_bytes, Ok((_, false))),
        });
        self.preview = Some(StoragePreview {
            id: preview_id,
            files: plan,
            compaction,
        });
        Ok(result)
    }

    pub(crate) async fn clean_safe(
        &mut self,
        home: LevelerHome,
        params: Value,
    ) -> anyhow::Result<Value> {
        let params = params
            .as_object()
            .filter(|params| params.len() == 1)
            .ok_or_else(|| anyhow::anyhow!("storage cleanup needs a preview id"))?;
        let preview_id = params
            .get("preview_id")
            .and_then(Value::as_str)
            .filter(|value| value.len() <= 64)
            .ok_or_else(|| anyhow::anyhow!("storage cleanup needs a preview id"))?;
        anyhow::ensure!(
            self.preview
                .as_ref()
                .is_some_and(|preview| preview.id == preview_id),
            "storage cleanup preview expired; refresh the preview"
        );
        let StoragePreview {
            files, compaction, ..
        } = self
            .preview
            .take()
            .expect("id matched an available preview");
        let file_home = home.clone();
        let report = tokio::task::spawn_blocking(move || {
            let options = crate::clean_cmd::options_from_config(&file_home);
            execute_tool_cache_cleanup(&file_home, &files, &options)
        })
        .await?;
        let mut freed_bytes = report.reclaimed_bytes;
        let mut failed = report.failures.len();
        let mut skipped = report.skipped;
        let mut compacted = 0;
        for entry in compaction {
            match compact(&home, entry).await {
                Ok(Some(bytes)) => {
                    compacted += 1;
                    freed_bytes = freed_bytes.saturating_add(bytes);
                }
                Ok(None) => skipped += 1,
                Err(_) => failed += 1,
            }
        }
        Ok(json!({
            "removed_entries": report.removed + compacted,
            "compacted_entries": compacted,
            "freed_bytes": freed_bytes,
            "failed_entries": failed,
            "skipped_entries": skipped,
        }))
    }
}

async fn managed_workspace_paths(home: &LevelerHome) -> anyhow::Result<Vec<(String, String)>> {
    let path = home.no_workspace_state_dir().join("sessions.db");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        _ => anyhow::bail!("no-workspace session store is unavailable"),
    }
    Ok(known_home_database(home, &path)
        .await?
        .managed_workspace_paths()
        .await?)
}

fn managed_workspace_size(home: &LevelerHome, paths: Vec<(String, String)>) -> (u64, bool) {
    let mut seen = std::collections::HashSet::new();
    let mut total_bytes = 0u64;
    let mut incomplete = false;
    let private_home = home.root().canonicalize().ok();
    for (id, path) in paths {
        let path = PathBuf::from(path);
        if path.file_name().and_then(|name| name.to_str()) != Some(&format!("chat-{id}"))
            || path.starts_with(home.root())
        {
            incomplete = true;
            continue;
        }
        let canonical = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        if canonical != path
            || private_home
                .as_ref()
                .is_some_and(|home| canonical.starts_with(home) || home.starts_with(&canonical))
            || leveler_app::verify_managed_workspace(&path, &leveler_core::SessionId::new(id))
                .is_err()
        {
            incomplete = true;
            continue;
        }
        if seen.insert(canonical) {
            let (bytes, partial) = storage_file_bytes(&path);
            total_bytes = total_bytes.saturating_add(bytes);
            incomplete |= partial;
        }
    }
    (total_bytes, incomplete)
}

/// The discovery index owns path selection. Reject a redirected SQLite path
/// and use the supported schema-probing reader without any migrations.
pub(crate) async fn known_home_database(
    home: &LevelerHome,
    path: &Path,
) -> anyhow::Result<leveler_storage::Database> {
    let path = validate_store_path(home, path)?;
    Ok(leveler_storage::Database::connect_read_only(&path).await?)
}

fn validate_store_path(home: &LevelerHome, path: &Path) -> anyhow::Result<PathBuf> {
    let root = home.root().canonicalize()?;
    let relative = path.strip_prefix(home.root())?;
    let canonical = path.canonicalize()?;
    anyhow::ensure!(
        canonical == root.join(relative) && std::fs::symlink_metadata(&canonical)?.is_file(),
        "session store path is redirected"
    );
    Ok(canonical)
}

async fn plan_compaction(home: &LevelerHome) -> (Vec<Compaction>, bool) {
    let (paths, errors) = leveler_app::global_task_index::discover_session_stores(home);
    let mut incomplete = !errors.is_empty();
    let mut entries = Vec::new();
    for path in paths {
        match async {
            let db = known_home_database(home, &path).await?;
            Ok::<_, anyhow::Error>(db.incremental_free_pages().await?)
        }
        .await
        {
            Ok((page_size, pages)) if pages > 0 => {
                let pages =
                    pages.min(u64::from(leveler_storage::SESSION_COMPACTION_MAX_PAGES)) as u32;
                entries.push(Compaction {
                    path,
                    pages,
                    bytes: page_size.saturating_mul(u64::from(pages)),
                });
            }
            Ok(_) => {}
            Err(_) => incomplete = true,
        }
    }
    entries.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    entries.truncate(4);
    (entries, incomplete)
}

async fn compact(home: &LevelerHome, entry: Compaction) -> anyhow::Result<Option<u64>> {
    let path = validate_store_path(home, &entry.path)?;
    let before = sqlite_file_bytes(&path);
    let compacted = leveler_storage::compact_session_store(&path, entry.pages).await?;
    Ok(compacted.then(|| before.saturating_sub(sqlite_file_bytes(&path))))
}

fn sqlite_file_bytes(path: &Path) -> u64 {
    ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| {
            let mut file = path.as_os_str().to_os_string();
            file.push(suffix);
            std::fs::symlink_metadata(file)
                .ok()
                .filter(|meta| meta.is_file())
                .map_or(0, |meta| meta.len())
        })
        .fold(0, u64::saturating_add)
}

const STORAGE_SESSION_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct StorageSessions {
    index: tokio::sync::Mutex<Option<StorageSessionIndex>>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StorageSessionRequest {
    page: usize,
    page_size: usize,
    sort: SessionSort,
    query: String,
    archive: SessionArchive,
    workspace: Option<String>,
    refresh: bool,
}

impl Default for StorageSessionRequest {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 20,
            sort: SessionSort::Size,
            query: String::new(),
            archive: SessionArchive::All,
            workspace: None,
            refresh: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SessionSort {
    Size,
    Recent,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SessionArchive {
    All,
    Unarchived,
    Archived,
}

#[derive(Serialize)]
struct StorageSessionRow {
    source_id: String,
    id: SessionId,
    title: String,
    updated_at: String,
    archived_at: Option<String>,
    primary_workspace: Option<String>,
    active: bool,
    logical_bytes: Option<u64>,
}

struct StorageSessionIndex {
    started_at: Instant,
    loaded_at: Instant,
    rows: Vec<StorageSessionRow>,
    size_order: Vec<usize>,
    recent_order: Vec<usize>,
    projects: BTreeSet<String>,
    has_no_workspace: bool,
    incomplete: bool,
}

impl StorageSessions {
    pub(crate) async fn list(&self, home: &LevelerHome, params: Value) -> anyhow::Result<Value> {
        let request = if params.is_null() {
            StorageSessionRequest::default()
        } else {
            serde_json::from_value(params)?
        };
        anyhow::ensure!(request.page >= 1, "page must be at least 1");
        anyhow::ensure!(
            (1..=50).contains(&request.page_size),
            "page size must be between 1 and 50"
        );
        anyhow::ensure!(
            request.query.chars().count() <= 512,
            "search query must be at most 512 characters"
        );

        let requested_at = Instant::now();
        let mut cached = self.index.lock().await;
        let fresh = cached.as_ref().filter(|index| {
            index.loaded_at.elapsed() < STORAGE_SESSION_CACHE_TTL
                && (!request.refresh || index.started_at >= requested_at)
        });
        let index = match fresh {
            Some(index) => index,
            None => {
                // A refresh after deletion must start its scan after the deletion completed.
                cached.insert(StorageSessionIndex::load(home).await)
            }
        };
        Ok(index.page(&request))
    }
}

impl StorageSessionIndex {
    async fn load(home: &LevelerHome) -> Self {
        let started_at = Instant::now();
        let index = leveler_app::global_task_index::query_global_tasks(home, true).await;
        let mut incomplete = !index.source_errors.is_empty();
        let mut by_source = HashMap::new();
        let mut rows = Vec::with_capacity(index.tasks.len());
        let mut projects = BTreeSet::new();
        let mut has_no_workspace = false;
        // The global index orders rows by recent activity, then source and session ID.
        for task in index.tasks {
            if !by_source.contains_key(&task.source_id) {
                let sizes = async {
                    let db = known_home_database(home, Path::new(&task.source_id)).await?;
                    Ok::<_, anyhow::Error>(db.session_payload_sizes().await?)
                }
                .await;
                incomplete |= sizes.is_err();
                by_source.insert(task.source_id.clone(), sizes.ok());
            }
            let logical_bytes = by_source[&task.source_id]
                .as_ref()
                .map(|sizes| sizes.get(task.id.as_str()).copied().unwrap_or_default());
            if let Some(workspace) = &task.primary_workspace {
                projects.insert(workspace.clone());
            } else {
                has_no_workspace = true;
            }
            rows.push(StorageSessionRow {
                source_id: task.source_id,
                id: task.id,
                title: task.title,
                updated_at: task.last_activity_at,
                archived_at: task.archived_at,
                primary_workspace: task.primary_workspace,
                active: logical_bytes.is_none()
                    || matches!(
                        task.status,
                        UiTaskStatus::Running | UiTaskStatus::WaitingUser
                    ),
                logical_bytes,
            });
        }
        let recent_order = (0..rows.len()).collect::<Vec<_>>();
        let mut size_order = recent_order.clone();
        size_order.sort_by_key(|&position| Reverse(rows[position].logical_bytes));
        Self {
            started_at,
            loaded_at: Instant::now(),
            rows,
            size_order,
            recent_order,
            projects,
            has_no_workspace,
            incomplete,
        }
    }

    fn page(&self, request: &StorageSessionRequest) -> Value {
        let order = match request.sort {
            SessionSort::Size => &self.size_order,
            SessionSort::Recent => &self.recent_order,
        };
        let query = request.query.trim().to_lowercase();
        let matches = order
            .iter()
            .map(|&position| &self.rows[position])
            .filter(|row| {
                let archive_matches = match request.archive {
                    SessionArchive::All => true,
                    SessionArchive::Unarchived => row.archived_at.is_none(),
                    SessionArchive::Archived => row.archived_at.is_some(),
                };
                let workspace = row.primary_workspace.as_deref().unwrap_or_default();
                archive_matches
                    && request
                        .workspace
                        .as_deref()
                        .is_none_or(|filter| filter == workspace)
                    && (query.is_empty()
                        || row.title.to_lowercase().contains(&query)
                        || row.id.as_str().to_lowercase().contains(&query)
                        || workspace.to_lowercase().contains(&query))
            });
        let total = matches.clone().count();
        let page = request.page.min(total.div_ceil(request.page_size).max(1));
        let sessions = matches
            .skip((page - 1) * request.page_size)
            .take(request.page_size)
            .collect::<Vec<_>>();
        json!({
            "sessions": sessions,
            "page": page,
            "page_size": request.page_size,
            "total": total,
            "projects": self.projects,
            "has_no_workspace": self.has_no_workspace,
            "incomplete": self.incomplete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cleanup_requires_the_current_single_use_preview() {
        let temp = tempfile::tempdir().unwrap();
        let home = LevelerHome::from_root(temp.path());
        let mut maintenance = StorageMaintenance::default();
        let stale = maintenance.usage(home.clone(), json!({})).await.unwrap();
        let current = maintenance.usage(home.clone(), json!({})).await.unwrap();
        assert!(
            maintenance
                .clean_safe(home.clone(), json!({"preview_id": stale["preview_id"]}))
                .await
                .is_err()
        );
        assert!(
            maintenance
                .clean_safe(home.clone(), json!({"path": temp.path()}))
                .await
                .is_err()
        );
        let request = json!({"preview_id": current["preview_id"]});
        let result = maintenance
            .clean_safe(home.clone(), request.clone())
            .await
            .unwrap();
        assert_eq!(result["removed_entries"], 0);
        assert!(maintenance.clean_safe(home, request).await.is_err());
    }

    #[tokio::test]
    async fn storage_rows_use_source_identity_and_utf8_payload_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let home = LevelerHome::from_root(temp.path().canonicalize().unwrap());
        let dir = home.no_workspace_state_dir();
        std::fs::create_dir(&home.state_dir()).unwrap();
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("sessions.db");
        let db = leveler_storage::Database::connect(&path).await.unwrap();
        let when = leveler_core::now();
        let record = leveler_storage::SessionRecord::without_workspace("example", "test", when);
        leveler_storage::SessionRepository::new(&db)
            .create(&record)
            .await
            .unwrap();
        let id = leveler_core::SessionId::new(record.id);
        let payload = serde_json::to_string(&leveler_model::Message::text(
            leveler_model::Role::User,
            "文档",
        ))
        .unwrap();
        let messages = leveler_storage::MessageRepository::new(&db);
        messages
            .append(&id, std::slice::from_ref(&payload), when)
            .await
            .unwrap();
        let listing = StorageSessions::default();
        let result = listing.list(&home, json!({})).await.unwrap();
        assert_eq!(result["incomplete"], false);
        assert_eq!(result["page"], 1);
        assert_eq!(result["page_size"], 20);
        assert_eq!(result["sessions"][0]["source_id"], path.to_str().unwrap());
        assert_eq!(result["sessions"][0]["id"], id.as_str());
        assert_eq!(result["sessions"][0]["logical_bytes"], payload.len());

        messages
            .append(&id, std::slice::from_ref(&payload), when)
            .await
            .unwrap();
        let cached = listing.list(&home, json!({})).await.unwrap();
        assert_eq!(cached, result);
        let updated = listing.list(&home, json!({"refresh": true})).await.unwrap();
        assert_eq!(updated["sessions"][0]["logical_bytes"], 2 * payload.len());

        assert!(
            leveler_storage::SessionRepository::new(&db)
                .delete(&id)
                .await
                .unwrap()
        );
        let deleted = listing
            .list(&home, json!({"refresh": true, "page": 999}))
            .await
            .unwrap();
        assert_eq!(deleted["total"], 0);
        assert_eq!(deleted["page"], 1);
        assert_eq!(deleted["sessions"], json!([]));
    }

    #[tokio::test]
    async fn storage_sessions_filter_before_paging_and_clamp_the_last_page() {
        let temp = tempfile::tempdir().unwrap();
        let home = LevelerHome::from_root(temp.path().canonicalize().unwrap());
        let dir = home.no_workspace_state_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let db = leveler_storage::Database::connect(&dir.join("sessions.db"))
            .await
            .unwrap();
        let repo = leveler_storage::SessionRepository::new(&db);
        let messages = leveler_storage::MessageRepository::new(&db);
        let now = leveler_core::now();
        for (title, size, archived) in [
            ("Audit One", 10, false),
            ("Audit Two", 20, true),
            ("Audit Three", 30, false),
            ("Other", 40, false),
        ] {
            let record = leveler_storage::SessionRecord::without_workspace(title, "test", now);
            repo.create(&record).await.unwrap();
            let id = leveler_core::SessionId::new(record.id);
            if archived {
                repo.set_archived(&id, Some(now)).await.unwrap();
            }
            let payload = serde_json::to_string(&leveler_model::Message::text(
                leveler_model::Role::User,
                "x".repeat(size),
            ))
            .unwrap();
            messages.append(&id, &[payload], now).await.unwrap();
        }

        let project_state = home.project_state_dir("audit");
        std::fs::create_dir_all(&project_state).unwrap();
        let project_db = leveler_storage::Database::connect(&project_state.join("sessions.db"))
            .await
            .unwrap();
        let project_path =
            leveler_core::path::display_path(home.root().join("项目").as_path()).into_owned();
        let project_record = leveler_storage::SessionRecord::new(
            &project_path,
            "项目计划",
            "test",
            now + chrono::TimeDelta::seconds(1),
        );
        leveler_storage::SessionRepository::new(&project_db)
            .create(&project_record)
            .await
            .unwrap();

        let listing = StorageSessions::default();
        let result = listing
            .list(
                &home,
                json!({"query":"AUDIT", "archive":"unarchived", "workspace":"", "page":999, "page_size":1}),
            )
            .await
            .unwrap();
        assert_eq!(result["total"], 2);
        assert_eq!(result["page"], 2);
        assert_eq!(result["page_size"], 1);
        assert_eq!(result["has_no_workspace"], true);
        assert_eq!(result["projects"], json!([project_path]));
        assert_eq!(result["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(result["sessions"][0]["title"], "Audit One");
        assert!(result["sessions"][0]["primary_workspace"].is_null());

        let result = listing
            .list(
                &home,
                json!({"query":"AUDIT", "archive":"archived", "page_size":5}),
            )
            .await
            .unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["sessions"][0]["title"], "Audit Two");

        let filtered = listing
            .list(&home, json!({"query":"计划", "workspace":project_path}))
            .await
            .unwrap();
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["sessions"][0]["primary_workspace"], project_path);
        let recent = listing
            .list(&home, json!({"sort":"recent", "page_size":1}))
            .await
            .unwrap();
        assert_eq!(recent["total"], 5);
        assert_eq!(recent["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(recent["sessions"][0]["title"], "项目计划");
        assert!(listing.list(&home, json!({"page_size":51})).await.is_err());
        assert!(listing.list(&home, json!({"page":0})).await.is_err());
    }

    #[tokio::test]
    async fn cleanup_previews_free_pages_in_a_store_with_no_sessions() {
        let temp = tempfile::tempdir().unwrap();
        let home = LevelerHome::from_root(temp.path().canonicalize().unwrap());
        let dir = home.no_workspace_state_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let db = leveler_storage::Database::connect(&dir.join("sessions.db"))
            .await
            .unwrap();
        let when = leveler_core::now();
        let record = leveler_storage::SessionRecord::without_workspace("example", "test", when);
        let repo = leveler_storage::SessionRepository::new(&db);
        repo.create(&record).await.unwrap();
        let id = leveler_core::SessionId::new(record.id);
        let serialized = serde_json::to_string(&leveler_model::Message::text(
            leveler_model::Role::User,
            "text".repeat(60_000),
        ))
        .unwrap();
        leveler_storage::MessageRepository::new(&db)
            .append(&id, &[serialized], when)
            .await
            .unwrap();
        assert!(repo.delete(&id).await.unwrap());

        let mut maintenance = StorageMaintenance::default();
        let result = maintenance.usage(home.clone(), json!({})).await.unwrap();
        assert_eq!(result["compaction_entries"], 1);
        assert_eq!(result["reclaimable_entries"], 1);
        assert!(result["reclaimable_bytes"].as_u64().unwrap() > 0);
        let applied = maintenance
            .clean_safe(home, json!({"preview_id": result["preview_id"]}))
            .await
            .unwrap();
        assert_eq!(applied["compacted_entries"], 1);
        assert_eq!(applied["failed_entries"], 0);
    }
}
