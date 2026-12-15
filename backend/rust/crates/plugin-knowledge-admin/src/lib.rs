//! Pure-Rust admin & ingest layer for the `knowledge` plugin, built on top of
//! `plugin-knowledge` retrieval/RAG primitives.

pub mod ingest;
pub mod models;
pub mod plugin;
pub mod routes;
pub mod settings;
pub mod store;
pub mod text;

pub use ingest::{
    labels_of, make_chunks, ConfirmError, IngestService, Parsed, ADMIN, MAX_PREVIEWS,
    MAX_TEXT_CHARS, NOT_YET, PREVIEW_TTL_S,
};
pub use models::{
    chunk_shown, event_shown, gap_shown, service_shown, source_shown, BulkBody, ChunkPatch,
    ConfirmBody, ConfirmItem, Event, GapPatch, ImportBody, PreviewBody, PreviewInput, RestoreBody,
    ServiceBody, ServicePatch, SourceFilter, SourcePatch, SplitBody, StructureBody,
};
pub use plugin::{
    knowledge_admin_router, knowledge_admin_router_for_runtime, FullKnowledgePlugin,
};
pub use routes::{
    build_admin_router, embed_warnings, parse_service_table, split_markdown, AdminState,
    CHUNK_PAGE, PAGE_SIZE,
};
pub use settings::{
    save_settings, settings_with_counts, validate_settings, SettingsError,
    DERIVED_EMBEDDING_FIELDS, JUDGE_LEVELS, NORMALISED_WITHIN, NO_SEALING_KEY,
    TEST_EMBEDDING_TIMEOUT_S,
};
pub use store::{chunk_terms, matches_filter, AdminKnowledgeStore, HEADING_WEIGHT};
pub use text::{
    chunk, content_hash, content_warnings, count_tables, outline, sections, split_head,
    split_head_with_prefix, ContentWarning, Head, OutlineNode, Piece, Section, LIFECYCLES,
    MAX_CHUNK_CHARS, MIN_CHUNK_CHARS,
};
