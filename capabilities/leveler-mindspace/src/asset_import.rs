//! R4 asset import, controlled extraction, indexing, search and recovery.
//!
//! Filesystem and SQLite do not share a transaction. The import intent row is
//! the durable journal: bytes are streamed to a bounded temp file, hashed and
//! verified, published atomically without clobbering, registered with a
//! content-addressed hash, then parsed and indexed. Every non-terminal step is
//! recoverable and an unverifiable crash window is reported as failed instead
//! of pretending the asset was imported.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Value, json};

use crate::asset::{
    ASSET_SCHEMA_VERSION, Asset, AssetChunk, AssetForgetOutcome, AssetImport, AssetImportMode,
    AssetImportOutcome, AssetKind, AssetPreview, AssetRecoveryReport, AssetSearchHit,
    AssetSearchResponse, AssetStatus, AssetStorageKind, MAX_ASSET_BYTES, MAX_ASSET_PAGE_ITEMS,
    MAX_ASSET_PREVIEW_BYTES, ParseStatus, ParsedDocument, asset_relative_path, build_parse_rows,
    copy_to_temp_bounded, display_name_for, hash_file_bounded, inspect_asset_storage, read_prefix,
    temp_relative_path, validate_original_filename,
};
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::forget::{ForgetReason, normalized_text_fingerprint};
use crate::index::SearchIndex;
use crate::parse::{PARSER_VERSION, detect_kind, parse_document};
use crate::service::{MindSpaceService, owner_token};
use crate::state::Tombstone;

const PENDING_IMPORT_STATES: &[&str] = &["staging", "staged", "published", "index_pending"];

impl MindSpaceService {
    fn owned_scope_lease(&self) -> MindSpaceResult<(String, String, crate::state::ScopeLease)> {
        let owner = owner_token();
        let now_unix = chrono::Utc::now().timestamp();
        let scope = self.scope_key();
        let lease =
            self.state()
                .acquire_scope_lease(&scope, &owner, now_unix, self.lease_duration())?;
        Ok((scope, owner, lease))
    }

    fn release_owned_lease(&self, scope: &str, owner: &str, lease: &crate::state::ScopeLease) {
        let _ = self
            .state()
            .release_scope_lease(scope, owner, lease.generation);
    }

    /// Import one user-selected file into the Space. `Managed` copies and
    /// stores the original under `<Resources>/Assets/<asset_id>/`; `External`
    /// only registers a verified reference and never copies or deletes the
    /// user's external file.
    pub fn import_asset_file(
        &self,
        source_path: &Path,
        mode: AssetImportMode,
        now: &str,
    ) -> MindSpaceResult<AssetImportOutcome> {
        let filename = source_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                MindSpaceError::InvalidModel("asset filename must be valid UTF-8".to_owned())
            })?;
        let filename = validate_original_filename(filename)?;
        let metadata = std::fs::symlink_metadata(source_path).map_err(|error| {
            MindSpaceError::InvalidModel(format!("source file is unreadable: {error}"))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(MindSpaceError::Forbidden(
                "source path is a symbolic link; refusing to follow it".to_owned(),
            ));
        }
        if !metadata.is_file() {
            return Err(MindSpaceError::InvalidModel(
                "source path is not a regular file".to_owned(),
            ));
        }
        if metadata.len() > MAX_ASSET_BYTES {
            return Err(MindSpaceError::InvalidModel(format!(
                "file exceeds the {} byte MindSpace asset limit",
                MAX_ASSET_BYTES
            )));
        }
        let prefix = read_prefix(source_path, 65_536).map_err(MindSpaceError::InvalidModel)?;
        let (asset_kind, mime_type) =
            detect_kind(&filename, &prefix).map_err(MindSpaceError::InvalidModel)?;

        match mode {
            AssetImportMode::Managed => {
                self.import_managed_asset(source_path, &filename, asset_kind, &mime_type, now)
            }
            AssetImportMode::ExternalReference => {
                self.register_external_asset(source_path, &filename, asset_kind, &mime_type, now)
            }
        }
    }

    fn import_managed_asset(
        &self,
        source_path: &Path,
        filename: &str,
        asset_kind: AssetKind,
        mime_type: &str,
        now: &str,
    ) -> MindSpaceResult<AssetImportOutcome> {
        let space_id = self.space().space_id.clone();
        let asset_id = crate::ids::new_id("ast")?;
        let import_id = crate::ids::new_id("imp")?;
        let operation_id = crate::ids::new_id("op")?;
        let destination_rel = asset_relative_path(self.layout(), &asset_id, filename)?;
        let temp_rel = temp_relative_path(&space_id, &import_id)?;
        let destination_abs = self.vault().absolute_for_relative(&destination_rel)?;
        let temp_abs = self.vault().absolute_for_relative(&temp_rel)?;

        let mut import = AssetImport {
            schema_version: ASSET_SCHEMA_VERSION,
            import_id: import_id.clone(),
            space_id: space_id.clone(),
            asset_id: Some(asset_id.clone()),
            operation_id: Some(operation_id),
            original_filename: filename.to_owned(),
            source_path: Some(source_path.to_string_lossy().into_owned()),
            destination_path: Some(destination_rel.clone()),
            temp_path: Some(temp_rel.clone()),
            expected_hash: None,
            observed_hash: None,
            size_bytes: None,
            state: "staging".to_owned(),
            error: None,
            detail: None,
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        };
        self.state().insert_asset_import(&import)?;

        let copied = (|| -> Result<(String, u64), MindSpaceError> {
            self.vault()
                .ensure_parent_dirs(&temp_abs)
                .map_err(|error| MindSpaceError::InvalidModel(error.to_string()))?;
            let (hash, size) = copy_to_temp_bounded(source_path, &temp_abs, MAX_ASSET_BYTES)
                .map_err(MindSpaceError::InvalidModel)?;
            // Re-read the temp file after the write to prove the bytes that
            // reached disk hash to the same value before publishing.
            let (verified_hash, verified_size) = hash_file_bounded(&temp_abs, MAX_ASSET_BYTES)
                .map_err(|error| {
                    MindSpaceError::InvalidModel(format!(
                        "temporary import verification failed: {error}"
                    ))
                })?;
            if verified_hash != hash || verified_size != size {
                return Err(MindSpaceError::Conflict(
                    "temporary import bytes failed hash verification".to_owned(),
                ));
            }
            Ok((hash, size))
        })();

        let (hash, size) = match copied {
            Ok(result) => result,
            Err(error) => {
                let _ = std::fs::remove_file(&temp_abs);
                import.state = "failed".to_owned();
                import.error = Some(error.to_string());
                import.updated_at = now.to_owned();
                let _ = self.state().update_asset_import(&import);
                return Err(error);
            }
        };
        import.observed_hash = Some(hash.clone());
        import.size_bytes = Some(size);
        import.state = "staged".to_owned();
        import.updated_at = now.to_owned();
        self.state().update_asset_import(&import)?;

        if self
            .state()
            .is_fingerprint_suppressed(&space_id, "asset_hash", &hash)?
        {
            let _ = std::fs::remove_file(&temp_abs);
            import.state = "failed".to_owned();
            import.error =
                Some("this content was previously forgotten and cannot be re-imported".to_owned());
            import.updated_at = now.to_owned();
            self.state().update_asset_import(&import)?;
            return Err(MindSpaceError::Forbidden(
                "asset content was previously forgotten; re-import is refused".to_owned(),
            ));
        }

        if let Some(existing) =
            self.state()
                .find_active_asset_by_hash(&space_id, &hash, AssetStorageKind::Managed)?
        {
            let (state_code, available, detail) = inspect_asset_storage(&existing, self.vault());
            if available {
                let _ = std::fs::remove_file(&temp_abs);
                import.asset_id = Some(existing.asset_id.clone());
                import.state = "deduplicated".to_owned();
                import.detail = Some(json!({
                    "deduplicated": true,
                    "existing_asset_id": existing.asset_id,
                    "filename": existing.original_filename,
                }));
                import.updated_at = now.to_owned();
                self.state().update_asset_import(&import)?;
                self.state().record_audit(
                    Some(&space_id),
                    Some("user"),
                    "asset_import_deduplicated",
                    Some("asset"),
                    Some(&existing.asset_id),
                    Some(&json!({
                        "import_id": import_id,
                        "content_hash": hash,
                        "filename": filename,
                    })),
                    now,
                )?;
                let chunk_count = self
                    .state()
                    .list_asset_chunks(&space_id, &existing.asset_id)?
                    .len();
                return Ok(AssetImportOutcome {
                    asset: existing,
                    import,
                    deduplicated: true,
                    index_synced: true,
                    chunk_count,
                    warnings: Vec::new(),
                });
            }
            let _ = std::fs::remove_file(&temp_abs);
            import.state = "failed".to_owned();
            import.error = Some(format!(
                "an active asset {} already owns this content hash but its original is {}: {}",
                existing.asset_id,
                state_code,
                detail.unwrap_or_default()
            ));
            import.updated_at = now.to_owned();
            self.state().update_asset_import(&import)?;
            return Err(MindSpaceError::Conflict(
                "duplicate content hash has an unreadable existing asset; verify or forget it first"
                    .to_owned(),
            ));
        }

        // Publish and register under the Space scope lease so reconcile and
        // commits cannot interleave with a half-published asset.
        let (scope, owner, lease) = match self.owned_scope_lease() {
            Ok(value) => value,
            Err(error) => {
                let _ = std::fs::remove_file(&temp_abs);
                import.state = "failed".to_owned();
                import.error = Some(error.to_string());
                import.updated_at = now.to_owned();
                let _ = self.state().update_asset_import(&import);
                return Err(error);
            }
        };
        let publish_result = (|| -> MindSpaceResult<Asset> {
            self.vault()
                .ensure_parent_dirs(&destination_abs)
                .map_err(|error| MindSpaceError::InvalidModel(error.to_string()))?;
            match std::fs::symlink_metadata(&destination_abs) {
                Ok(_) => {
                    let (existing_hash, existing_size) =
                        hash_file_bounded(&destination_abs, MAX_ASSET_BYTES)
                            .map_err(MindSpaceError::InvalidModel)?;
                    if existing_hash != hash || existing_size != size {
                        return Err(MindSpaceError::Conflict(
                            "asset destination already exists with different bytes".to_owned(),
                        ));
                    }
                    let _ = std::fs::remove_file(&temp_abs);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // hard_link is an atomic no-clobber publish on the same
                    // filesystem; the temp file is removed after the link.
                    std::fs::hard_link(&temp_abs, &destination_abs).map_err(|error| {
                        if error.kind() == std::io::ErrorKind::AlreadyExists {
                            MindSpaceError::Conflict(
                                "asset destination appeared concurrently; refusing to clobber"
                                    .to_owned(),
                            )
                        } else {
                            MindSpaceError::Io {
                                path: destination_abs.clone(),
                                source: error,
                            }
                        }
                    })?;
                    let _ = crate::memory_engine::path_safety::sync_parent_dir(&destination_abs);
                    let _ = std::fs::remove_file(&temp_abs);
                }
                Err(source) => {
                    return Err(MindSpaceError::Io {
                        path: destination_abs.clone(),
                        source,
                    });
                }
            }
            let asset = Asset {
                schema_version: ASSET_SCHEMA_VERSION,
                asset_id: asset_id.clone(),
                space_id: space_id.clone(),
                owner_id: self.space().owner_id.clone(),
                principal_id: self.space().principal_id.clone(),
                original_filename: filename.to_owned(),
                display_name: display_name_for(filename),
                mime_type: mime_type.to_owned(),
                asset_kind,
                size_bytes: size,
                content_hash: hash.clone(),
                storage_kind: AssetStorageKind::Managed,
                storage_path: Some(destination_rel.clone()),
                source_locator: json!({
                    "kind": "user_import",
                    "storage_kind": "managed",
                    "source_filename": filename,
                    "import_id": import.import_id,
                }),
                import_id: Some(import.import_id.clone()),
                status: AssetStatus::Active,
                parse_status: ParseStatus::Pending,
                parser_name: None,
                parser_version: None,
                parse_error: None,
                storage_state: "present".to_owned(),
                index_state: "pending".to_owned(),
                metadata: json!({}),
                created_at: now.to_owned(),
                updated_at: now.to_owned(),
                forgotten_at: None,
            };
            match self.state().insert_asset(&asset) {
                Ok(()) => {}
                Err(MindSpaceError::Conflict(_)) => {
                    let existing =
                        self.state()
                            .get_asset(&space_id, &asset_id)?
                            .ok_or_else(|| {
                                MindSpaceError::Conflict(format!(
                                    "asset {asset_id} registration conflicted"
                                ))
                            })?;
                    if existing.content_hash != hash {
                        return Err(MindSpaceError::Conflict(format!(
                            "asset {asset_id} exists with a different hash"
                        )));
                    }
                }
                Err(error) => return Err(error),
            }
            import.state = "published".to_owned();
            import.updated_at = now.to_owned();
            self.state().update_asset_import(&import)?;
            Ok(self
                .state()
                .get_asset(&space_id, &asset_id)?
                .unwrap_or(asset))
        })();
        self.release_owned_lease(&scope, &owner, &lease);
        let asset = match publish_result {
            Ok(asset) => asset,
            Err(error) => {
                import.state = "failed".to_owned();
                import.error = Some(error.to_string());
                import.updated_at = now.to_owned();
                let _ = self.state().update_asset_import(&import);
                return Err(error);
            }
        };

        let finalized = self.finalize_asset_parse(asset, &mut import, now)?;
        let chunk_count = self
            .state()
            .list_asset_chunks(&space_id, &finalized.asset.asset_id)?
            .len();
        Ok(AssetImportOutcome {
            asset: finalized.asset,
            import,
            deduplicated: false,
            index_synced: finalized.index_synced,
            chunk_count,
            warnings: finalized.warnings,
        })
    }

    fn register_external_asset(
        &self,
        source_path: &Path,
        filename: &str,
        asset_kind: AssetKind,
        mime_type: &str,
        now: &str,
    ) -> MindSpaceResult<AssetImportOutcome> {
        let space_id = self.space().space_id.clone();
        let canonical = dunce::canonicalize(source_path).map_err(|error| {
            MindSpaceError::InvalidModel(format!("external path cannot be resolved: {error}"))
        })?;
        let path_text = canonical.to_string_lossy().into_owned();
        let (hash, size) =
            hash_file_bounded(&canonical, MAX_ASSET_BYTES).map_err(MindSpaceError::InvalidModel)?;
        if self
            .state()
            .is_fingerprint_suppressed(&space_id, "asset_hash", &hash)?
        {
            return Err(MindSpaceError::Forbidden(
                "asset content was previously forgotten; reference registration is refused"
                    .to_owned(),
            ));
        }
        for existing in self.state().list_assets(&space_id, false)? {
            if existing.storage_kind == AssetStorageKind::External
                && existing.content_hash == hash
                && existing.source_locator.get("path").and_then(Value::as_str)
                    == Some(path_text.as_str())
            {
                let import_id = crate::ids::new_id("imp")?;
                let import = AssetImport {
                    schema_version: ASSET_SCHEMA_VERSION,
                    import_id: import_id.clone(),
                    space_id: space_id.clone(),
                    asset_id: Some(existing.asset_id.clone()),
                    operation_id: Some(crate::ids::new_id("op")?),
                    original_filename: existing.original_filename.clone(),
                    source_path: Some(path_text),
                    destination_path: None,
                    temp_path: None,
                    expected_hash: Some(hash),
                    observed_hash: Some(existing.content_hash.clone()),
                    size_bytes: Some(existing.size_bytes),
                    state: "deduplicated".to_owned(),
                    error: None,
                    detail: Some(json!({ "deduplicated": true, "storage_kind": "external" })),
                    created_at: now.to_owned(),
                    updated_at: now.to_owned(),
                };
                self.state().insert_asset_import(&import)?;
                return Ok(AssetImportOutcome {
                    asset: existing,
                    import,
                    deduplicated: true,
                    index_synced: true,
                    chunk_count: 0,
                    warnings: vec![
                        "external reference is not indexed until extraction is authorized"
                            .to_owned(),
                    ],
                });
            }
        }
        let asset_id = crate::ids::new_id("ast")?;
        let import_id = crate::ids::new_id("imp")?;
        let operation_id = crate::ids::new_id("op")?;
        let mut asset = Asset {
            schema_version: ASSET_SCHEMA_VERSION,
            asset_id: asset_id.clone(),
            space_id: space_id.clone(),
            owner_id: self.space().owner_id.clone(),
            principal_id: self.space().principal_id.clone(),
            original_filename: filename.to_owned(),
            display_name: display_name_for(filename),
            mime_type: mime_type.to_owned(),
            asset_kind,
            size_bytes: size,
            content_hash: hash.clone(),
            storage_kind: AssetStorageKind::External,
            storage_path: None,
            source_locator: json!({
                "kind": "external_reference",
                "storage_kind": "external",
                "path": path_text,
            }),
            import_id: Some(import_id.clone()),
            status: AssetStatus::Active,
            parse_status: ParseStatus::Pending,
            parser_name: None,
            parser_version: None,
            parse_error: None,
            storage_state: "external_present".to_owned(),
            index_state: "pending".to_owned(),
            metadata: json!({
                "external_reference": true,
                "extraction_authorized": false,
            }),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
            forgotten_at: None,
        };
        self.state().insert_asset(&asset)?;
        let parsed = ParsedDocument {
            mime_type: mime_type.to_owned(),
            parse_status: ParseStatus::Pending,
            parser_name: "external-reference".to_owned(),
            parser_version: PARSER_VERSION.to_owned(),
            chunks: Vec::new(),
            metadata: json!({ "external_reference": true }),
            warnings: Vec::new(),
            error: None,
        };
        let (chunks, sources, links) = build_parse_rows(&asset, &parsed, now)?;
        self.state()
            .apply_asset_parse_result(&asset, &chunks, &sources, &links, now)?;
        asset.parser_name = Some(parsed.parser_name.clone());
        asset.parser_version = Some(parsed.parser_version.clone());
        let import = AssetImport {
            schema_version: ASSET_SCHEMA_VERSION,
            import_id: import_id.clone(),
            space_id: space_id.clone(),
            asset_id: Some(asset_id.clone()),
            operation_id: Some(operation_id),
            original_filename: filename.to_owned(),
            source_path: asset
                .source_locator
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_owned),
            destination_path: None,
            temp_path: None,
            expected_hash: Some(hash.clone()),
            observed_hash: Some(asset.content_hash.clone()),
            size_bytes: Some(size),
            state: "referenced".to_owned(),
            error: None,
            detail: Some(json!({
                "storage_kind": "external",
                "copied": false,
                "extraction_authorized": false,
            })),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        };
        self.state().insert_asset_import(&import)?;
        self.state().record_audit(
            Some(&space_id),
            Some("user"),
            "asset_reference_registered",
            Some("asset"),
            Some(&asset_id),
            Some(&json!({
                "content_hash": hash,
                "filename": filename,
                "storage_kind": "external",
            })),
            now,
        )?;
        Ok(AssetImportOutcome {
            asset: self.state().get_asset(&space_id, &asset_id)?.unwrap_or(asset),
            import,
            deduplicated: false,
            index_synced: false,
            chunk_count: 0,
            warnings: vec![
                "external reference registered without copying; extraction requires explicit authorization"
                    .to_owned(),
            ],
        })
    }

    /// Explicit user authorization to read and index an external reference.
    pub fn extract_external_asset(&self, asset_id: &str, now: &str) -> MindSpaceResult<Asset> {
        let space_id = self.space().space_id.clone();
        let mut asset = self
            .state()
            .get_asset(&space_id, asset_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("asset {asset_id}")))?;
        if !asset.is_active() {
            return Err(MindSpaceError::Forbidden(format!(
                "asset {asset_id} is forgotten"
            )));
        }
        if asset.storage_kind != AssetStorageKind::External {
            return Err(MindSpaceError::Unsupported(format!(
                "asset {asset_id} is managed; use retry/parse instead"
            )));
        }
        let (state_code, available, detail) = inspect_asset_storage(&asset, self.vault());
        if !available {
            asset.storage_state = state_code;
            asset.updated_at = now.to_owned();
            self.state().update_asset(&asset)?;
            return Err(MindSpaceError::Conflict(format!(
                "external file cannot be extracted: {}",
                detail.unwrap_or_else(|| "unavailable".to_owned())
            )));
        }
        if let Some(locator) = asset.source_locator.as_object_mut() {
            locator.insert(
                "extraction_authorized_at".to_owned(),
                Value::String(now.to_owned()),
            );
        }
        if let Some(metadata) = asset.metadata.as_object_mut() {
            metadata.insert("extraction_authorized".to_owned(), Value::Bool(true));
        }
        asset.parse_status = ParseStatus::Pending;
        asset.index_state = "pending".to_owned();
        asset.updated_at = now.to_owned();
        self.state().update_asset(&asset)?;
        let mut import = AssetImport {
            schema_version: ASSET_SCHEMA_VERSION,
            import_id: crate::ids::new_id("imp")?,
            space_id: space_id.clone(),
            asset_id: Some(asset.asset_id.clone()),
            operation_id: Some(crate::ids::new_id("op")?),
            original_filename: asset.original_filename.clone(),
            source_path: asset
                .source_locator
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_owned),
            destination_path: None,
            temp_path: None,
            expected_hash: Some(asset.content_hash.clone()),
            observed_hash: Some(asset.content_hash.clone()),
            size_bytes: Some(asset.size_bytes),
            state: "published".to_owned(),
            error: None,
            detail: Some(json!({ "authorized_external_extraction": true })),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        };
        self.state().insert_asset_import(&import)?;
        let finalized = self.finalize_asset_parse(asset, &mut import, now)?;
        Ok(finalized.asset)
    }

    /// Re-parse (and re-index) one active asset from its verified original.
    pub fn retry_asset_parse(&self, asset_id: &str, now: &str) -> MindSpaceResult<Asset> {
        let space_id = self.space().space_id.clone();
        let asset = self
            .state()
            .get_asset(&space_id, asset_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("asset {asset_id}")))?;
        if !asset.is_active() {
            return Err(MindSpaceError::Forbidden(format!(
                "asset {asset_id} is forgotten"
            )));
        }
        if asset.storage_kind == AssetStorageKind::External
            && !asset
                .metadata
                .get("extraction_authorized")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            return Err(MindSpaceError::Forbidden(
                "external reference extraction requires explicit authorization".to_owned(),
            ));
        }
        let mut import = AssetImport {
            schema_version: ASSET_SCHEMA_VERSION,
            import_id: crate::ids::new_id("imp")?,
            space_id: space_id.clone(),
            asset_id: Some(asset.asset_id.clone()),
            operation_id: Some(crate::ids::new_id("op")?),
            original_filename: asset.original_filename.clone(),
            source_path: None,
            destination_path: asset.storage_path.clone(),
            temp_path: None,
            expected_hash: Some(asset.content_hash.clone()),
            observed_hash: Some(asset.content_hash.clone()),
            size_bytes: Some(asset.size_bytes),
            state: "published".to_owned(),
            error: None,
            detail: Some(json!({ "retry": true })),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        };
        self.state().insert_asset_import(&import)?;
        let finalized = self.finalize_asset_parse(asset, &mut import, now)?;
        Ok(finalized.asset)
    }

    /// Read the verified original bytes for a host-owned analysis path
    /// (for example model-native visual analysis). External references still
    /// require their explicit extraction authorization; availability is
    /// re-inspected and the bytes are re-hashed on every call.
    pub fn visual_asset_bytes(&self, asset_id: &str) -> MindSpaceResult<(Asset, Vec<u8>)> {
        let asset = self.get_asset(asset_id)?;
        if !asset.is_active() {
            return Err(MindSpaceError::NotFound(format!(
                "active asset {asset_id} not found"
            )));
        }
        if asset.storage_kind == AssetStorageKind::External
            && !asset
                .metadata
                .get("extraction_authorized")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            return Err(MindSpaceError::Forbidden(
                "external reference extraction requires explicit authorization".to_owned(),
            ));
        }
        let (state_code, available, detail) = inspect_asset_storage(&asset, self.vault());
        if !available {
            return Err(MindSpaceError::InvalidModel(format!(
                "asset original cannot be verified: {}",
                detail.unwrap_or(state_code)
            )));
        }
        let bytes = self.read_asset_bytes_verified(&asset)?;
        Ok((asset, bytes))
    }

    fn read_asset_bytes_verified(&self, asset: &Asset) -> MindSpaceResult<Vec<u8>> {
        let bytes = match asset.storage_kind {
            AssetStorageKind::Managed => {
                let path = asset.storage_path.as_deref().ok_or_else(|| {
                    MindSpaceError::InvalidModel("managed asset has no storage path".to_owned())
                })?;
                let absolute = self.vault().absolute_for_relative(path)?;
                crate::memory_engine::path_safety::read_regular_nofollow(&absolute, MAX_ASSET_BYTES)
                    .map_err(|error| {
                        MindSpaceError::InvalidModel(format!(
                            "asset original is unreadable: {error}"
                        ))
                    })?
            }
            AssetStorageKind::External => {
                let path = asset
                    .source_locator
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        MindSpaceError::InvalidModel(
                            "external reference has no recorded path".to_owned(),
                        )
                    })?;
                let path = Path::new(path);
                let mut file = crate::asset::open_source_for_streaming(path)
                    .map_err(MindSpaceError::InvalidModel)?;
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(
                    &mut std::io::Read::take(&mut file, MAX_ASSET_BYTES + 1),
                    &mut bytes,
                )
                .map_err(|error| {
                    MindSpaceError::InvalidModel(format!("external file is unreadable: {error}"))
                })?;
                if bytes.len() as u64 > MAX_ASSET_BYTES {
                    return Err(MindSpaceError::InvalidModel(
                        "external file exceeds the asset size limit".to_owned(),
                    ));
                }
                bytes
            }
        };
        let actual = hash_bytes(&bytes);
        if actual != asset.content_hash || bytes.len() as u64 != asset.size_bytes {
            return Err(MindSpaceError::HashMismatch(format!(
                "asset {} original bytes do not match recorded hash {}{}",
                asset.asset_id,
                asset.content_hash,
                if actual == asset.content_hash {
                    " (size changed)"
                } else {
                    ""
                }
            )));
        }
        Ok(bytes)
    }

    fn finalize_asset_parse(
        &self,
        mut asset: Asset,
        import: &mut AssetImport,
        now: &str,
    ) -> MindSpaceResult<FinalizedAsset> {
        let space_id = asset.space_id.clone();
        let (state_code, available, detail) = inspect_asset_storage(&asset, self.vault());
        if !available {
            asset.storage_state = state_code.clone();
            asset.parse_status = ParseStatus::Failed;
            asset.parse_error = Some(format!(
                "cannot parse asset: {}",
                detail.unwrap_or_else(|| state_code.clone())
            ));
            asset.updated_at = now.to_owned();
            self.state().update_asset(&asset)?;
            import.state = "failed".to_owned();
            import.error = asset.parse_error.clone();
            import.updated_at = now.to_owned();
            self.state().update_asset_import(import)?;
            return Ok(FinalizedAsset {
                asset,
                index_synced: false,
                warnings: Vec::new(),
            });
        }
        let bytes = match self.read_asset_bytes_verified(&asset) {
            Ok(bytes) => bytes,
            Err(error) => {
                let message = error.to_string();
                asset.parse_status = ParseStatus::Failed;
                asset.parse_error = Some(message.clone());
                asset.storage_state = match error {
                    MindSpaceError::HashMismatch(_) => "mismatch".to_owned(),
                    _ => "unreadable".to_owned(),
                };
                asset.updated_at = now.to_owned();
                self.state().update_asset(&asset)?;
                import.state = "failed".to_owned();
                import.error = Some(message);
                import.updated_at = now.to_owned();
                self.state().update_asset_import(import)?;
                return Ok(FinalizedAsset {
                    asset,
                    index_synced: false,
                    warnings: Vec::new(),
                });
            }
        };
        let parsed = parse_document(asset.asset_kind, &asset.mime_type, &bytes);
        asset.mime_type = parsed.mime_type.clone();
        asset.parse_status = parsed.parse_status;
        asset.parser_name = Some(parsed.parser_name.clone());
        asset.parser_version = Some(parsed.parser_version.clone());
        asset.parse_error = parsed.error.clone();
        let mut metadata = parsed.metadata.clone();
        if let (Value::Object(target), Value::Object(source)) = (&mut metadata, &asset.metadata) {
            for key in ["external_reference", "extraction_authorized"] {
                if let Some(value) = source.get(key) {
                    target.insert(key.to_owned(), value.clone());
                }
            }
        }
        asset.metadata = metadata;
        asset.storage_state = state_code;
        asset.index_state = "pending".to_owned();
        asset.updated_at = now.to_owned();
        let (chunks, sources, links) = build_parse_rows(&asset, &parsed, now)?;
        self.state()
            .apply_asset_parse_result(&asset, &chunks, &sources, &links, now)?;
        let index_synced = self.index_asset_best_effort(&mut asset, &chunks, now);
        asset.updated_at = now.to_owned();
        self.state().update_asset(&asset)?;
        import.asset_id = Some(asset.asset_id.clone());
        import.destination_path = asset.storage_path.clone();
        import.expected_hash = Some(asset.content_hash.clone());
        import.observed_hash = Some(asset.content_hash.clone());
        import.size_bytes = Some(asset.size_bytes);
        import.state = if index_synced {
            "completed".to_owned()
        } else {
            "index_pending".to_owned()
        };
        import.error = asset.parse_error.clone().or_else(|| {
            if index_synced {
                None
            } else {
                Some("asset parsed but search index sync failed".to_owned())
            }
        });
        import.detail = Some(json!({
            "chunk_count": chunks.len(),
            "parse_status": asset.parse_status.as_str(),
            "index_synced": index_synced,
            "warnings": parsed.warnings,
            "parser": parsed.parser_name,
            "parser_version": parsed.parser_version,
        }));
        import.updated_at = now.to_owned();
        self.state().update_asset_import(import)?;
        self.state().record_audit(
            Some(&space_id),
            Some("system"),
            if asset.parse_status == ParseStatus::Failed {
                "asset_parse_failed"
            } else {
                "asset_parsed"
            },
            Some("asset"),
            Some(&asset.asset_id),
            Some(&json!({
                "import_id": import.import_id,
                "parse_status": asset.parse_status.as_str(),
                "chunk_count": chunks.len(),
                "index_synced": index_synced,
            })),
            now,
        )?;
        Ok(FinalizedAsset {
            asset,
            index_synced,
            warnings: parsed.warnings,
        })
    }

    fn index_asset_best_effort(&self, asset: &mut Asset, chunks: &[AssetChunk], now: &str) -> bool {
        let index_path = self.config().index_db_path();
        match SearchIndex::open_existing(&index_path) {
            Ok(index) => match index.sync_asset(asset, chunks, now) {
                Ok(()) => {
                    asset.index_state = "indexed".to_owned();
                    true
                }
                Err(error) => {
                    asset.index_state = "failed".to_owned();
                    asset.parse_error = Some(format!(
                        "{} (index sync failed: {error})",
                        asset.parse_error.clone().unwrap_or_default()
                    ));
                    let _ = self.state().set_index_health(
                        &asset.space_id,
                        true,
                        Some(&error.to_string()),
                        now,
                    );
                    false
                }
            },
            Err(_) => match self.rebuild_index() {
                Ok(_) => {
                    asset.index_state = "indexed".to_owned();
                    true
                }
                Err(error) => {
                    asset.index_state = "failed".to_owned();
                    let _ = self.state().set_index_health(
                        &asset.space_id,
                        true,
                        Some(&error.to_string()),
                        now,
                    );
                    false
                }
            },
        }
    }

    pub fn list_assets(&self, include_forgotten: bool) -> MindSpaceResult<Vec<Asset>> {
        self.state()
            .list_assets(&self.space().space_id, include_forgotten)
    }

    pub fn get_asset(&self, asset_id: &str) -> MindSpaceResult<Asset> {
        self.state()
            .get_asset(&self.space().space_id, asset_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("asset {asset_id}")))
    }

    /// Bounded relocation for managed assets whose bytes were moved or renamed
    /// inside the Vault. Only a unique content-hash match under the Vault with
    /// matching size is accepted; otherwise the asset stays explicitly missing.
    pub fn relocate_missing_assets(&self, now: &str) -> MindSpaceResult<usize> {
        use std::collections::HashMap;
        let space_id = self.space().space_id.clone();
        let assets = self.state().list_assets(&space_id, false)?;
        let mut owned_paths: HashSet<String> = assets
            .iter()
            .filter_map(|asset| asset.storage_path.clone())
            .collect();
        let mut missing: HashMap<u64, Vec<Asset>> = HashMap::new();
        for asset in &assets {
            if asset.storage_kind != AssetStorageKind::Managed {
                continue;
            }
            let (state_code, _available, _detail) = inspect_asset_storage(asset, self.vault());
            if state_code == "missing" {
                missing
                    .entry(asset.size_bytes)
                    .or_default()
                    .push(asset.clone());
            }
        }
        if missing.is_empty() {
            return Ok(0);
        }
        let root = self.vault().canonical_root()?;
        let mut stack = vec![root.clone()];
        let mut entries_seen = 0usize;
        let mut relocated_assets: Vec<(Asset, String)> = Vec::new();
        let mut claimed: HashSet<String> = HashSet::new();
        while let Some(directory) = stack.pop() {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries {
                entries_seen += 1;
                if entries_seen > 50_000 {
                    break;
                }
                let Ok(entry) = entry else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.file_type().is_symlink() {
                    continue;
                }
                if metadata.is_dir() {
                    if name != ".obsidian"
                        && name != ".git"
                        && name != ".trash"
                        && name != ".mindspace"
                    {
                        stack.push(path);
                    }
                    continue;
                }
                if !metadata.is_file() {
                    continue;
                }
                let file_size = metadata.len();
                if !missing.contains_key(&file_size) {
                    continue;
                }
                let Ok(relative) = path.strip_prefix(&root) else {
                    continue;
                };
                let rel = relative.to_string_lossy().replace('\\', "/");
                if rel.ends_with(".md") || owned_paths.contains(&rel) || claimed.contains(&rel) {
                    continue;
                }
                let Ok(bytes) = crate::memory_engine::path_safety::read_regular_nofollow(
                    &path,
                    MAX_ASSET_BYTES,
                ) else {
                    continue;
                };
                let hash = crate::exchange::hash_bytes(&bytes);
                let Some(candidates) = missing.get_mut(&file_size) else {
                    continue;
                };
                let Some(position) = candidates
                    .iter()
                    .position(|candidate| candidate.content_hash == hash)
                else {
                    continue;
                };
                let candidate = candidates.remove(position);
                claimed.insert(rel.clone());
                owned_paths.insert(rel.clone());
                relocated_assets.push((candidate, rel));
            }
        }
        let count = relocated_assets.len();
        for (mut asset, new_path) in relocated_assets {
            let old_path = asset.storage_path.clone();
            asset.storage_path = Some(new_path.clone());
            asset.storage_state = "present".to_owned();
            asset.updated_at = now.to_owned();
            if let Some(locator) = asset.source_locator.as_object_mut() {
                locator.insert(
                    "relocated_from".to_owned(),
                    Value::String(old_path.clone().unwrap_or_default()),
                );
                locator.insert("relocated_at".to_owned(), Value::String(now.to_owned()));
            }
            self.state().update_asset(&asset)?;
            self.state().update_asset_source_artifact_refs(
                &space_id,
                &asset.asset_id,
                Some(&new_path),
            )?;
            self.state().record_audit(
                Some(&space_id),
                Some("system"),
                "asset_relocated",
                Some("asset"),
                Some(&asset.asset_id),
                Some(&json!({
                    "previous_storage_path": old_path,
                    "new_storage_path": new_path,
                    "content_hash": asset.content_hash,
                })),
                now,
            )?;
        }
        Ok(count)
    }

    pub fn inspect_asset(&self, asset: &Asset) -> (String, bool, Option<String>) {
        inspect_asset_storage(asset, self.vault())
    }

    /// Verify an asset's original bytes now and persist the observed
    /// availability state. Returns `(asset, available, detail)`.
    pub fn verify_asset(
        &self,
        asset_id: &str,
        now: &str,
    ) -> MindSpaceResult<(Asset, bool, Option<String>)> {
        let mut asset = self.get_asset(asset_id)?;
        let (state_code, available, detail) = inspect_asset_storage(&asset, self.vault());
        if asset.storage_state != state_code {
            asset.storage_state = state_code;
            asset.updated_at = now.to_owned();
            if asset.is_active() {
                self.state().update_asset(&asset)?;
            }
        }
        Ok((asset, available, detail))
    }

    pub fn asset_chunks(
        &self,
        asset_id: &str,
        limit: usize,
        offset: usize,
    ) -> MindSpaceResult<(Vec<AssetChunk>, usize, bool)> {
        let asset = self.get_asset(asset_id)?;
        let all = self
            .state()
            .list_asset_chunks(&self.space().space_id, &asset.asset_id)?;
        let total = all.len();
        let limit = limit.min(MAX_ASSET_PAGE_ITEMS);
        let items: Vec<AssetChunk> = all.into_iter().skip(offset).take(limit).collect();
        let truncated = offset + items.len() < total;
        Ok((items, total, truncated))
    }

    pub fn asset_preview(
        &self,
        asset_id: &str,
        max_original_bytes: usize,
        max_chunks: usize,
    ) -> MindSpaceResult<AssetPreview> {
        let space_id = self.space().space_id.clone();
        let asset = self.get_asset(asset_id)?;
        if !asset.is_active() {
            return Err(MindSpaceError::Forbidden(format!(
                "asset {asset_id} is forgotten"
            )));
        }
        let (state_code, available, _detail) = inspect_asset_storage(&asset, self.vault());
        let mut original_bytes = None;
        let mut original_truncated = false;
        if available {
            let cap = max_original_bytes.min(MAX_ASSET_PREVIEW_BYTES);
            if asset.size_bytes <= cap as u64 {
                if let Ok(bytes) = self.read_asset_bytes_verified(&asset) {
                    original_bytes = Some(bytes);
                }
            } else {
                original_truncated = true;
            }
        }
        let chunks = self.state().list_asset_chunks(&space_id, &asset.asset_id)?;
        let chunks_truncated = chunks.len() > max_chunks;
        let chunks: Vec<AssetChunk> = chunks.into_iter().take(max_chunks).collect();
        let links = self
            .state()
            .list_asset_source_links(&space_id, &asset.asset_id)?;
        let mut source_ids: HashSet<String> =
            chunks.iter().map(|chunk| chunk.source_id.clone()).collect();
        for link in links {
            source_ids.insert(link.source_id);
        }
        let related_nodes = self
            .state()
            .list_nodes_referencing_sources(&space_id, &source_ids)?;
        Ok(AssetPreview {
            asset: Asset {
                storage_state: state_code,
                ..asset
            },
            available,
            availability: if available {
                "verified".to_owned()
            } else {
                "unavailable".to_owned()
            },
            original_bytes,
            original_truncated,
            chunks,
            chunks_truncated,
            related_nodes,
        })
    }

    pub fn search_assets(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> MindSpaceResult<AssetSearchResponse> {
        let space_id = self.space().space_id.clone();
        let trimmed = query.trim();
        let mut response = AssetSearchResponse {
            space_id: space_id.clone(),
            query: query.to_owned(),
            results: Vec::new(),
            truncated: false,
        };
        if trimmed.is_empty() || limit == 0 {
            return Ok(response);
        }
        if !self.access_allowed("read", None) {
            return Err(MindSpaceError::Forbidden(format!(
                "principal {} may not search assets in space {}",
                self.principal_id(),
                space_id
            )));
        }
        let limit = limit.min(200);
        let offset = offset.min(100_000);
        let index = SearchIndex::open_existing(&self.config().index_db_path())?;
        let raw_limit = ((offset + limit) * 2 + 32).min(500);
        let content_rows = index.search_asset_chunks(&space_id, trimmed, raw_limit)?;
        let mut availability_cache: HashMap<String, (bool, String)> = HashMap::new();
        let mut asset_cache: HashMap<String, Option<Asset>> = HashMap::new();
        let mut hits: Vec<AssetSearchHit> = Vec::new();
        let mut content_assets: HashSet<String> = HashSet::new();
        let content_row_count = content_rows.len();
        for row in &content_rows {
            let Some(asset) = asset_cache
                .entry(row.asset_id.clone())
                .or_insert_with(|| {
                    self.state()
                        .get_asset(&space_id, &row.asset_id)
                        .ok()
                        .flatten()
                })
                .clone()
            else {
                continue;
            };
            if !asset.is_active() {
                continue;
            }
            let (available, availability) = availability_cache
                .entry(asset.asset_id.clone())
                .or_insert_with(|| {
                    let (state_code, available, _) = inspect_asset_storage(&asset, self.vault());
                    (
                        available,
                        if available {
                            "verified".to_owned()
                        } else {
                            state_code
                        },
                    )
                })
                .clone();
            let chunk = self
                .state()
                .get_asset_chunk_by_source(&space_id, &row.source_id)?;
            content_assets.insert(asset.asset_id.clone());
            hits.push(AssetSearchHit {
                asset_id: asset.asset_id.clone(),
                original_filename: asset.original_filename.clone(),
                display_name: asset.display_name.clone(),
                asset_kind: asset.asset_kind.as_str().to_owned(),
                mime_type: asset.mime_type.clone(),
                content_hash: asset.content_hash.clone(),
                parse_status: asset.parse_status.as_str().to_owned(),
                chunk_id: Some(row.chunk_id.clone()),
                chunk_index: Some(row.chunk_index.max(0) as u32),
                page_number: row.page_number,
                paragraph_index: row.paragraph_index,
                source_id: Some(row.source_id.clone()),
                snippet: snippet(&row.text, 240),
                score: row.score,
                match_kind: "content".to_owned(),
                origin: chunk.as_ref().map(|chunk| chunk.origin.as_str().to_owned()),
                locator: chunk.map(|chunk| chunk.locator),
                available,
                availability,
            });
            if hits.len() >= 500 {
                response.truncated = true;
                break;
            }
        }
        let needle = trimmed.to_lowercase();
        for asset in self.state().list_assets(&space_id, false)? {
            if content_assets.contains(&asset.asset_id) {
                continue;
            }
            let haystack = format!(
                "{}\n{}",
                asset.original_filename.to_lowercase(),
                asset.display_name.to_lowercase()
            );
            if !haystack.contains(&needle) {
                continue;
            }
            let (available, availability) = availability_cache
                .entry(asset.asset_id.clone())
                .or_insert_with(|| {
                    let (state_code, available, _) = inspect_asset_storage(&asset, self.vault());
                    (
                        available,
                        if available {
                            "verified".to_owned()
                        } else {
                            state_code
                        },
                    )
                })
                .clone();
            hits.push(AssetSearchHit {
                asset_id: asset.asset_id.clone(),
                original_filename: asset.original_filename.clone(),
                display_name: asset.display_name.clone(),
                asset_kind: asset.asset_kind.as_str().to_owned(),
                mime_type: asset.mime_type.clone(),
                content_hash: asset.content_hash.clone(),
                parse_status: asset.parse_status.as_str().to_owned(),
                chunk_id: None,
                chunk_index: None,
                page_number: None,
                paragraph_index: None,
                source_id: None,
                snippet: format!("文件名匹配：{}", asset.original_filename),
                score: 0.5,
                match_kind: "filename".to_owned(),
                origin: None,
                locator: None,
                available,
                availability,
            });
        }
        if content_row_count >= raw_limit {
            response.truncated = true;
        }
        hits.sort_by(|left, right| {
            right
                .score
                .partial_cmp(&left.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.asset_id.cmp(&right.asset_id))
                .then_with(|| left.chunk_index.cmp(&right.chunk_index))
        });
        let total = hits.len();
        response.results = hits.into_iter().skip(offset).take(limit).collect();
        if offset + response.results.len() < total {
            response.truncated = true;
        }
        Ok(response)
    }

    /// Bounded document recall for a Coding Session prompt. Uses the same
    /// verified search as explicit search and returns only active assets whose
    /// original bytes still verify.
    pub fn recall_assets(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
    ) -> MindSpaceResult<Vec<AssetSearchHit>> {
        if limit == 0 || max_item_bytes == 0 {
            return Ok(Vec::new());
        }
        let response = self.search_assets(query, limit.min(16), 0)?;
        let results = response
            .results
            .into_iter()
            .filter(|hit| hit.available)
            .take(limit)
            .map(|mut hit| {
                hit.snippet = snippet(&hit.snippet, max_item_bytes.max(64));
                hit
            })
            .collect();
        Ok(results)
    }

    pub fn forget_asset(
        &self,
        asset_id: &str,
        expected_hash: &str,
        reason: ForgetReason,
        remove_original: bool,
        now: &str,
    ) -> MindSpaceResult<AssetForgetOutcome> {
        if expected_hash.len() != 64
            || !expected_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(MindSpaceError::InvalidModel(
                "forget requires a 64-character lowercase BLAKE3 hash".to_owned(),
            ));
        }
        let space_id = self.space().space_id.clone();
        let scope = self.scope_key();
        let owner = owner_token();
        let now_unix = chrono::Utc::now().timestamp();
        let lease =
            self.state()
                .acquire_scope_lease(&scope, &owner, now_unix, self.lease_duration())?;
        // Keep the scope lease through tombstone completion so backup/commit/
        // reconcile cannot snapshot or cross the half-deleted asset window.
        let result = (|| -> MindSpaceResult<AssetForgetOutcome> {
            let outcome = self.forget_asset_with_lease(
                asset_id,
                expected_hash,
                reason,
                remove_original,
                now,
            )?;
            // Complete deletion outside the intent transaction so crash
            // recovery observes the same pending tombstone path as every other
            // forget, but still under the Space lease.
            let mut completion =
                self.complete_asset_tombstone(&space_id, &outcome.tombstone_id, now)?;
            completion.derived_chunks_removed = outcome.derived_chunks_removed;
            completion.source_ids = outcome.source_ids;
            completion.already_forgotten = outcome.already_forgotten;
            Ok(completion)
        })();
        let _ = self
            .state()
            .release_scope_lease(&scope, &owner, lease.generation);
        result
    }

    fn forget_asset_with_lease(
        &self,
        asset_id: &str,
        expected_hash: &str,
        reason: ForgetReason,
        remove_original: bool,
        now: &str,
    ) -> MindSpaceResult<AssetForgetOutcome> {
        let space_id = self.space().space_id.clone();
        if let Some(tombstone) = self
            .state()
            .find_tombstone_by_target(&space_id, "asset", asset_id)?
        {
            if tombstone.content_hash != expected_hash {
                return Err(MindSpaceError::HashMismatch(
                    "forgotten asset hash does not match request".to_owned(),
                ));
            }
            return Ok(AssetForgetOutcome {
                asset_id: asset_id.to_owned(),
                content_hash: expected_hash.to_owned(),
                tombstone_id: tombstone.tombstone_id,
                status: tombstone.status,
                already_forgotten: true,
                original_removed: false,
                derived_chunks_removed: 0,
                source_ids: Vec::new(),
                quarantined: false,
            });
        }
        let asset = self.get_asset(asset_id)?;
        if asset.content_hash != expected_hash {
            return Err(MindSpaceError::HashMismatch(format!(
                "asset {asset_id} hash is {}, expected {expected_hash}",
                asset.content_hash
            )));
        }
        if !asset.is_active() {
            return Err(MindSpaceError::NotFound(format!(
                "active asset {asset_id} not found"
            )));
        }
        let chunks = self.state().list_asset_chunks(&space_id, &asset.asset_id)?;
        let links = self
            .state()
            .list_asset_source_links(&space_id, &asset.asset_id)?;
        let mut source_ids: Vec<String> = Vec::new();
        for chunk in &chunks {
            if !source_ids.contains(&chunk.source_id) {
                source_ids.push(chunk.source_id.clone());
            }
        }
        for link in &links {
            if !source_ids.contains(&link.source_id) {
                source_ids.push(link.source_id.clone());
            }
        }
        let tombstone_id = crate::ids::new_id("op")?;
        let tombstone = Tombstone {
            tombstone_id: tombstone_id.clone(),
            space_id: space_id.clone(),
            target_kind: "asset".to_owned(),
            target_id: asset.asset_id.clone(),
            target_path: asset.storage_path.clone(),
            content_hash: asset.content_hash.clone(),
            reason: reason.as_str().to_owned(),
            purge_revisions: true,
            status: "pending".to_owned(),
            purge_blobs: Vec::new(),
            detail: Some(json!({
                "remove_original": remove_original,
                "storage_kind": asset.storage_kind.as_str(),
                "original_filename": asset.original_filename,
                "source_ids": source_ids,
            })),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        };
        let tx = self.state().begin_immediate()?;
        self.state().insert_tombstone(&tombstone)?;
        self.state().add_suppressed_fingerprint(
            &space_id,
            "asset_hash",
            &asset.content_hash,
            &tombstone_id,
            now,
        )?;
        self.state().add_suppressed_fingerprint(
            &space_id,
            "asset_id",
            &asset.asset_id,
            &tombstone_id,
            now,
        )?;
        if let Some(path) = &asset.storage_path {
            self.state().add_suppressed_fingerprint(
                &space_id,
                "asset_path",
                path,
                &tombstone_id,
                now,
            )?;
        }
        for chunk in &chunks {
            let mut candidates: Vec<&str> = chunk
                .text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect();
            candidates.push(chunk.text.as_str());
            for candidate in candidates {
                if let Some(fingerprint) = normalized_text_fingerprint(candidate) {
                    self.state().add_suppressed_fingerprint(
                        &space_id,
                        "normalized_text",
                        &fingerprint,
                        &tombstone_id,
                        now,
                    )?;
                }
            }
        }
        let (chunk_count, removed_sources) =
            self.state()
                .forget_asset_derived(&space_id, &asset.asset_id, now)?;
        self.state().record_audit(
            Some(&space_id),
            Some("user"),
            "forget_requested",
            Some("asset"),
            Some(&asset.asset_id),
            Some(&json!({
                "tombstone_id": tombstone_id,
                "content_hash": asset.content_hash,
                "reason": reason.as_str(),
                "remove_original": remove_original,
            })),
            now,
        )?;
        tx.commit()?;
        Ok(AssetForgetOutcome {
            asset_id: asset.asset_id,
            content_hash: asset.content_hash,
            tombstone_id,
            status: "pending".to_owned(),
            already_forgotten: false,
            original_removed: false,
            derived_chunks_removed: chunk_count,
            source_ids: removed_sources,
            quarantined: false,
        })
    }

    fn complete_asset_tombstone(
        &self,
        space_id: &str,
        tombstone_id: &str,
        now: &str,
    ) -> MindSpaceResult<AssetForgetOutcome> {
        let tombstone = self
            .state()
            .get_tombstone(space_id, tombstone_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("tombstone {tombstone_id}")))?;
        let mut files_removed = Vec::new();
        let mut quarantined = false;
        let mut original_removed = false;
        if tombstone.target_kind == "asset" {
            let remove_original = tombstone
                .detail
                .as_ref()
                .and_then(|detail| detail.get("remove_original"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let storage_kind = tombstone
                .detail
                .as_ref()
                .and_then(|detail| detail.get("storage_kind"))
                .and_then(Value::as_str)
                .unwrap_or("managed");
            if remove_original
                && storage_kind == "managed"
                && let Some(path) = tombstone.target_path.as_deref()
            {
                let absolute = self
                    .vault()
                    .absolute_for_relative(path)
                    .map_err(|error| MindSpaceError::Forget(error.to_string()))?;
                match std::fs::symlink_metadata(&absolute) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(MindSpaceError::Io {
                            path: absolute,
                            source: error,
                        });
                    }
                    Ok(metadata) => {
                        if metadata.file_type().is_symlink() || !metadata.is_file() {
                            quarantined = true;
                            self.state().insert_quarantine(
                                space_id,
                                &tombstone.tombstone_id,
                                Some(path),
                                &tombstone.content_hash,
                                None,
                                "refusing to unlink a symbolic link or non-regular asset",
                                now,
                            )?;
                        } else {
                            match crate::memory_engine::path_safety::read_regular_nofollow(
                                &absolute,
                                MAX_ASSET_BYTES,
                            ) {
                                Ok(bytes) => {
                                    let observed = hash_bytes(&bytes);
                                    if observed != tombstone.content_hash {
                                        quarantined = true;
                                        self.state().insert_quarantine(
                                            space_id,
                                            &tombstone.tombstone_id,
                                            Some(path),
                                            &tombstone.content_hash,
                                            Some(&observed),
                                            "asset bytes changed since forget was requested",
                                            now,
                                        )?;
                                    } else {
                                        std::fs::remove_file(&absolute).map_err(|source| {
                                            MindSpaceError::Io {
                                                path: absolute.clone(),
                                                source,
                                            }
                                        })?;
                                        let _ = crate::memory_engine::path_safety::sync_parent_dir(
                                            &absolute,
                                        );
                                        files_removed.push(path.to_owned());
                                        original_removed = true;
                                    }
                                }
                                Err(error) => {
                                    quarantined = true;
                                    self.state().insert_quarantine(
                                        space_id,
                                        &tombstone.tombstone_id,
                                        Some(path),
                                        &tombstone.content_hash,
                                        None,
                                        &format!("failed to verify asset before deletion: {error}"),
                                        now,
                                    )?;
                                }
                            }
                        }
                    }
                }
            }
            if let Ok(index) = SearchIndex::open_existing(&self.config().index_db_path()) {
                let _ = index.remove_asset(space_id, &tombstone.target_id);
            }
            if let Some(detail) = &tombstone.detail
                && let Some(source_ids) = detail.get("source_ids").and_then(Value::as_array)
            {
                for source_id in source_ids.iter().filter_map(Value::as_str) {
                    self.state()
                        .remove_source_from_nodes(space_id, source_id, now)?;
                }
            }
        }
        let status = if quarantined {
            "quarantined"
        } else {
            "completed"
        };
        self.state().update_tombstone_status(
            space_id,
            &tombstone.tombstone_id,
            status,
            Some(&json!({
                "files_removed": files_removed,
                "quarantined": quarantined,
                "original_removed": original_removed,
            })),
            now,
        )?;
        self.state().record_audit(
            Some(space_id),
            Some("system"),
            if quarantined {
                "forget_quarantined"
            } else {
                "forget_completed"
            },
            Some("asset"),
            Some(&tombstone.target_id),
            Some(&json!({
                "tombstone_id": tombstone.tombstone_id,
                "files_removed": files_removed.len(),
                "quarantined": quarantined,
            })),
            now,
        )?;
        Ok(AssetForgetOutcome {
            asset_id: tombstone.target_id,
            content_hash: tombstone.content_hash,
            tombstone_id: tombstone.tombstone_id,
            status: status.to_owned(),
            already_forgotten: false,
            original_removed,
            derived_chunks_removed: 0,
            source_ids: Vec::new(),
            quarantined,
        })
    }

    /// Recover interrupted imports from their durable intent rows. A crash
    /// window that cannot prove the bytes are reported as failed, never as an
    /// imported asset.
    pub fn recover_asset_imports(&self, now: &str) -> MindSpaceResult<AssetRecoveryReport> {
        let space_id = self.space().space_id.clone();
        let pending = self
            .state()
            .list_asset_imports(&space_id, PENDING_IMPORT_STATES)?;
        let mut report = AssetRecoveryReport {
            examined: pending.len(),
            completed: Vec::new(),
            failed: Vec::new(),
        };
        for mut import in pending {
            match self.recover_one_import(&mut import, now) {
                Ok(true) => report.completed.push(import.import_id.clone()),
                Ok(false) => {
                    report.failed.push((
                        import.import_id.clone(),
                        import
                            .error
                            .clone()
                            .unwrap_or_else(|| "recovery did not complete".to_owned()),
                    ));
                }
                Err(error) => {
                    import.state = "failed".to_owned();
                    import.error = Some(error.clone());
                    import.updated_at = now.to_owned();
                    let _ = self.state().update_asset_import(&import);
                    report.failed.push((import.import_id.clone(), error));
                }
            }
        }
        Ok(report)
    }

    fn recover_one_import(&self, import: &mut AssetImport, now: &str) -> Result<bool, String> {
        let space_id = import.space_id.clone();
        let Some(asset_id) = import.asset_id.clone() else {
            import.state = "failed".to_owned();
            import.error = Some("import intent has no asset id".to_owned());
            import.updated_at = now.to_owned();
            self.state()
                .update_asset_import(import)
                .map_err(|error| error.to_string())?;
            return Ok(false);
        };
        if let Some(mut asset) = self
            .state()
            .get_asset(&space_id, &asset_id)
            .map_err(|error| error.to_string())?
        {
            if !asset.is_active() {
                import.state = "failed".to_owned();
                import.error = Some("asset was forgotten during recovery".to_owned());
                import.updated_at = now.to_owned();
                self.state()
                    .update_asset_import(import)
                    .map_err(|error| error.to_string())?;
                return Ok(false);
            }
            let (state_code, available, detail) = inspect_asset_storage(&asset, self.vault());
            if !available {
                asset.storage_state = state_code;
                asset.updated_at = now.to_owned();
                self.state()
                    .update_asset(&asset)
                    .map_err(|error| error.to_string())?;
                import.state = "failed".to_owned();
                import.error = Some(format!(
                    "recovery could not verify original bytes: {}",
                    detail.unwrap_or_else(|| "unavailable".to_owned())
                ));
                import.updated_at = now.to_owned();
                self.state()
                    .update_asset_import(import)
                    .map_err(|error| error.to_string())?;
                return Ok(false);
            }
            if asset.parse_status == ParseStatus::Pending
                || (import.state == "published" && asset.parser_name.is_none())
                || (import.state == "published"
                    && asset.parse_status != ParseStatus::Pending
                    && asset.index_state != "indexed")
            {
                match self.finalize_asset_parse(asset, import, now) {
                    Ok(finalized) => {
                        if finalized.index_synced {
                            return Ok(true);
                        }
                        return Ok(false);
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            if asset.index_state != "indexed" && asset.parse_status != ParseStatus::Pending {
                let chunks = self
                    .state()
                    .list_asset_chunks(&space_id, &asset_id)
                    .map_err(|error| error.to_string())?;
                if self.index_asset_best_effort(&mut asset, &chunks, now) {
                    asset.updated_at = now.to_owned();
                    self.state()
                        .update_asset(&asset)
                        .map_err(|error| error.to_string())?;
                    import.state = "completed".to_owned();
                    import.error = asset.parse_error.clone();
                    import.updated_at = now.to_owned();
                    self.state()
                        .update_asset_import(import)
                        .map_err(|error| error.to_string())?;
                    return Ok(true);
                }
                import.state = "index_pending".to_owned();
                import.error = Some("asset recovery could not sync the search index".to_owned());
                import.updated_at = now.to_owned();
                self.state()
                    .update_asset_import(import)
                    .map_err(|error| error.to_string())?;
                return Ok(false);
            }
            import.state = "completed".to_owned();
            import.updated_at = now.to_owned();
            self.state()
                .update_asset_import(import)
                .map_err(|error| error.to_string())?;
            return Ok(true);
        }

        // No asset row exists: an interrupted `staging` copy was never
        // verified, so its partial temp bytes must never be published.
        if import.state == "staging" {
            if let Some(temp_path) = import.temp_path.as_deref()
                && let Ok(temp_abs) = self.vault().absolute_for_relative(temp_path)
            {
                let _ = std::fs::remove_file(temp_abs);
            }
            import.state = "failed".to_owned();
            import.error = Some(
                "interrupted during copy before hash verification; nothing was imported".to_owned(),
            );
            import.updated_at = now.to_owned();
            self.state()
                .update_asset_import(import)
                .map_err(|error| error.to_string())?;
            return Ok(false);
        }
        let destination_rel = match import.destination_path.clone() {
            Some(path) => path,
            None => {
                import.state = "failed".to_owned();
                import.error = Some("managed import intent has no destination path".to_owned());
                import.updated_at = now.to_owned();
                self.state()
                    .update_asset_import(import)
                    .map_err(|error| error.to_string())?;
                return Ok(false);
            }
        };
        let destination_abs = self
            .vault()
            .absolute_for_relative(&destination_rel)
            .map_err(|error| error.to_string())?;
        let temp_abs = match import.temp_path.as_deref() {
            Some(path) => Some(
                self.vault()
                    .absolute_for_relative(path)
                    .map_err(|error| error.to_string())?,
            ),
            None => None,
        };
        let mut verified_hash: Option<(String, u64)> = None;
        match std::fs::symlink_metadata(&destination_abs) {
            Ok(_) => {
                let (hash, size) = hash_file_bounded(&destination_abs, MAX_ASSET_BYTES)?;
                if let Some(expected) = import.observed_hash.as_deref()
                    && expected != hash
                {
                    import.state = "failed".to_owned();
                    import.error = Some(
                        "recovered destination bytes do not match the recorded import hash; left untouched"
                            .to_owned(),
                    );
                    import.updated_at = now.to_owned();
                    self.state()
                        .update_asset_import(import)
                        .map_err(|error| error.to_string())?;
                    return Ok(false);
                }
                verified_hash = Some((hash, size));
                if let Some(temp) = temp_abs.as_deref() {
                    let _ = std::fs::remove_file(temp);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(temp) = temp_abs.as_deref() {
                    if import.observed_hash.is_none() {
                        let _ = std::fs::remove_file(temp);
                        import.state = "failed".to_owned();
                        import.error = Some(
                            "staged import has no verified hash; temp bytes were discarded"
                                .to_owned(),
                        );
                        import.updated_at = now.to_owned();
                        self.state()
                            .update_asset_import(import)
                            .map_err(|error| error.to_string())?;
                        return Ok(false);
                    }
                    match hash_file_bounded(temp, MAX_ASSET_BYTES) {
                        Ok((hash, size)) => {
                            if let Some(expected) = import.observed_hash.as_deref()
                                && expected != hash
                            {
                                let _ = std::fs::remove_file(temp);
                                import.state = "failed".to_owned();
                                import.error = Some(
                                    "recovered temporary bytes do not match the recorded import hash"
                                        .to_owned(),
                                );
                                import.updated_at = now.to_owned();
                                self.state()
                                    .update_asset_import(import)
                                    .map_err(|error| error.to_string())?;
                                return Ok(false);
                            }
                            self.vault()
                                .ensure_parent_dirs(&destination_abs)
                                .map_err(|error| error.to_string())?;
                            std::fs::hard_link(temp, &destination_abs).map_err(|error| {
                                format!("recovered temp file could not be published: {error}")
                            })?;
                            let _ = crate::memory_engine::path_safety::sync_parent_dir(
                                &destination_abs,
                            );
                            let _ = std::fs::remove_file(temp);
                            verified_hash = Some((hash, size));
                        }
                        Err(error) => {
                            let _ = std::fs::remove_file(temp);
                            import.state = "failed".to_owned();
                            import.error = Some(format!(
                                "recovered temporary file failed verification: {error}"
                            ));
                            import.updated_at = now.to_owned();
                            self.state()
                                .update_asset_import(import)
                                .map_err(|error| error.to_string())?;
                            return Ok(false);
                        }
                    }
                }
            }
            Err(error) => return Err(format!("destination is unreadable: {error}")),
        }
        let Some((hash, size)) = verified_hash else {
            import.state = "failed".to_owned();
            import.error = Some(
                "interrupted import has no published or staged bytes; nothing was imported"
                    .to_owned(),
            );
            import.updated_at = now.to_owned();
            self.state()
                .update_asset_import(import)
                .map_err(|error| error.to_string())?;
            return Ok(false);
        };
        if self
            .state()
            .is_fingerprint_suppressed(&space_id, "asset_hash", &hash)
            .map_err(|error| error.to_string())?
        {
            import.state = "failed".to_owned();
            import.error = Some("asset content was forgotten before recovery".to_owned());
            import.updated_at = now.to_owned();
            self.state()
                .update_asset_import(import)
                .map_err(|error| error.to_string())?;
            return Ok(false);
        }
        let prefix = match std::fs::read(&destination_abs) {
            Ok(bytes) => bytes.into_iter().take(65_536).collect::<Vec<u8>>(),
            Err(error) => return Err(format!("recovered destination is unreadable: {error}")),
        };
        let (asset_kind, mime_type) =
            detect_kind(&import.original_filename, &prefix).map_err(|error| error.to_string())?;
        let mut asset = Asset {
            schema_version: ASSET_SCHEMA_VERSION,
            asset_id: asset_id.clone(),
            space_id: space_id.clone(),
            owner_id: self.space().owner_id.clone(),
            principal_id: self.space().principal_id.clone(),
            original_filename: import.original_filename.clone(),
            display_name: display_name_for(&import.original_filename),
            mime_type,
            asset_kind,
            size_bytes: size,
            content_hash: hash,
            storage_kind: AssetStorageKind::Managed,
            storage_path: Some(destination_rel),
            source_locator: json!({
                "kind": "recovered_import",
                "storage_kind": "managed",
                "import_id": import.import_id,
            }),
            import_id: Some(import.import_id.clone()),
            status: AssetStatus::Active,
            parse_status: ParseStatus::Pending,
            parser_name: None,
            parser_version: None,
            parse_error: None,
            storage_state: "present".to_owned(),
            index_state: "pending".to_owned(),
            metadata: json!({ "recovered": true }),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
            forgotten_at: None,
        };
        self.state()
            .insert_asset(&asset)
            .map_err(|error| error.to_string())?;
        import.state = "published".to_owned();
        import.expected_hash = Some(asset.content_hash.clone());
        import.observed_hash = Some(asset.content_hash.clone());
        import.size_bytes = Some(asset.size_bytes);
        import.updated_at = now.to_owned();
        self.state()
            .update_asset_import(import)
            .map_err(|error| error.to_string())?;
        let finalized = self
            .finalize_asset_parse(asset.clone(), import, now)
            .map_err(|error| error.to_string())?;
        asset = finalized.asset;
        let _ = asset;
        Ok(finalized.index_synced)
    }

    /// Metadata helper for projection: locate the asset carrying a Source.
    pub fn find_asset_by_source(&self, source_id: &str) -> MindSpaceResult<Option<Asset>> {
        self.state()
            .find_asset_by_source(&self.space().space_id, source_id)
    }
}

struct FinalizedAsset {
    asset: Asset,
    index_synced: bool,
    warnings: Vec<String>,
}

fn snippet(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let prefix: String = collapsed.chars().take(max_chars).collect();
    format!("{prefix}…")
}
