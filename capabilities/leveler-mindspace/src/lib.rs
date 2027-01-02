//! MindSpace knowledge foundation: MKP V1 objects, Obsidian-compatible Vault
//! consistency, revisions, proposals, forget and CJK lexical search.
//!
//! The crate is an optional capability. It depends only on `leveler-memory`
//! shared primitives; the generic Runtime and Coding Domain never depend on it.

pub mod asset;
pub mod asset_import;
pub mod backup;
pub mod blob_store;
pub mod config;
pub mod error;
pub mod exchange;
pub mod files;
pub mod forget;
pub mod health;
pub mod ids;
pub mod index;
pub mod layout;
pub mod markdown;
pub mod memory;
pub mod memory_engine;
pub mod model;
pub mod parse;
pub mod promotion;
pub mod proposal;
pub mod reconcile;
pub mod recovery;
pub mod secret;
pub mod local_embedding;
pub mod semantic_index;
pub mod service;
pub mod state;
pub mod user;
pub mod vault;
pub mod visual;

pub use asset::{
    Asset, AssetChunk, AssetForgetOutcome, AssetImport, AssetImportMode, AssetImportOutcome,
    AssetKind, AssetPreview, AssetSearchHit, AssetSearchResponse, AssetStatus, AssetStorageKind,
    ParseStatus,
};
pub use config::MindSpaceConfig;
pub use local_embedding::{CandleBertEmbedder, LocalEmbeddingIdentity, RetrievalMode};
pub use error::{MindSpaceError, MindSpaceResult};
pub use forget::{ForgetOutcome, ForgetReason, ForgetTarget};
pub use layout::{
    LayoutConflict, LayoutMigrationOutcome, LayoutMigrationPlan, LayoutRename, VaultLayout,
    VaultLayoutDetection, VaultSystemDir, detect_layout, migrate_layout, plan_layout_migration,
};
pub use model::*;
pub use promotion::{KnowledgePromotionOutcome, promote_memory_notes};
pub use reconcile::ReconcileReport;
pub use recovery::{MarkdownRecoveryReport, recover_markdown_only};
pub use service::{
    AutoCommitApplied, AutoCommitFailure, AutoCommitReport, MindSpaceService, RebuildReport,
    SearchOptions, SpaceStatusReport, StatusReport, init_space, rebuild_index_from_state, status,
};
pub use state::StateStore;
pub use state::{AuditEntry, IssueEvent, IssueKind, IssueStatus, IssueUserAction, KnowledgeIssue};
pub use user::{UserNoteDraft, UserNoteOutcome};
pub use visual::{
    VisualAnalysis, VisualAnalysisKind, VisualAnalysisStatus, VisualCompleteOutcome, VisualElement,
    VisualModelOutput, VisualOutputError, VisualRecoveryReport, VisualUsage,
};
