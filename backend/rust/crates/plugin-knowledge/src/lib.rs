//! Retrieval, hybrid RAG search (Postgres BM25 `tsvector` + pgvector cosine + RRF + JEV judging),
//! OpenAI-compatible `EmbeddingService`, background chunk embedder, `kb_search`/`kb_read` tools,
//! prompt sections, and checked-numbers `TurnGraphSpec` for the `knowledge` plugin.

pub mod answer_graph;
pub mod embedder;
pub mod embedding;
pub mod fusion;
pub mod judging;
pub mod models;
pub mod plugin;
pub mod search;
pub mod section;
pub mod store;
pub mod text;

pub use answer_graph::{
    answer_graph, asked, day_text, drafted_numbers, numbers, AnswerState, MAX_NODES, REVISIONS,
    REWRITES, SHORT_WORDS, SYSTEM_NOTE_PREFIX, UNSURE_REPLY,
};
pub use embedder::{
    EmbedJobRunner, EmbedState, EmbedStatus, Embedder, EmbeddingConfigProvider, SharedEmbeddings,
    BACKOFF_S, CLEANUP_EVERY_S, DOCUMENT_TIMEOUT_S, IDLE_S, KEY_BROKEN, NOT_CONNECTED,
    NOT_READY_S, QUERY_CACHE, STOP_S,
};
pub use embedding::{
    format_seconds, EmbeddingClient, EmbeddingConfig, EmbeddingError, EmbeddingErrorKind, Probe,
    BODY_LOOKED_AT, EMBED_BATCH, EMBED_MAX_CHARS, TEST_TEXT,
};
pub use fusion::{rank_fusion, vector_first, KEYWORD_SHARE, RRF_K};
pub use judging::{
    default_questions, judge_hits, level_floor, reasons, state_of, JudgeOutcome, JudgePlan,
    JudgeReason, Verdict, DEFAULT_LEVEL, JUDGED, KEEP_SHARE, NOT_ON, PASSAGE_CHARS, RANK,
};
pub use models::{CatalogEntry, Chunk, Gap, Hit, SearchDebugRequest, Service, Source, new_id};
pub use plugin::{
    default_settings, search_debug_router, search_debug_router_for_runtime, KbReadTool,
    KbSearchTool, KnowledgeCatalogSection, KnowledgeGuidanceSection, KnowledgePlugin,
    KnowledgeRuntime, SettingsLoader, CATALOG_HEAD, CATALOG_MAX_DOCS, CATALOG_REFRESH_S,
    GAP_MIN_CHARS, GUIDANCE, KEY_RECORD, MAX_CHAR_BUDGET, PLUGIN_NAME, READ_CHARS, SETTINGS_KEY,
};
pub use search::{
    debug_view, tool_detail, tool_text, SearchResult, Searcher, VectorPlan, CANDIDATES,
    EXCERPT_CHARS, MAX_QUERIES, NO_VECTOR, PER_DOCUMENT, SERVICE_BOOST, VECTOR_FAILED,
};
pub use section::{in_section, parent_of, widen, MAX_SECTION_CHARS, MIN_DEPTH, SEPARATOR};
pub use store::{vector_literal, PostgresKnowledgeStore, BM25_B, BM25_K1};
pub use text::{
    embed_text_of, fold, fold_collapsed, query_terms, recognise, terms, text_hash, truncate_chars,
    words, MAX_QUERY_TERMS,
};
