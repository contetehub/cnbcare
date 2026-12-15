//! Admin HTTP routes for the `knowledge` plugin (axum 0.7), matching
//! `backend/apps/agent/plugins/knowledge/routes.py` 1:1.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use plugin_knowledge::{fold, new_id, EmbedState, EmbedStatus, KnowledgeRuntime, Service, Source};

use crate::ingest::{ConfirmError, IngestService, ADMIN};
use crate::models::{
    chunk_shown, event_shown, gap_shown, service_shown, source_shown, BulkBody, ChunkPatch,
    ConfirmBody, GapPatch, ImportBody, PreviewBody, RestoreBody, ServiceBody, ServicePatch,
    SourceFilter, SourcePatch, SplitBody, StructureBody, VALID_AUDIENCES, VALID_BULK_ACTIONS,
    VALID_GAP_STATES, VALID_LIFECYCLES, VALID_ON_SAME_CODE, VALID_PROCESSINGS,
};
use crate::settings::{
    save_settings, settings_with_counts, SettingsError, NO_SEALING_KEY, NORMALISED_WITHIN,
    TEST_EMBEDDING_TIMEOUT_S,
};
use crate::store::AdminKnowledgeStore;
use crate::text::{outline, sections, split_head, split_head_with_prefix, Section};

pub const PAGE_SIZE: usize = 30;
pub const CHUNK_PAGE: usize = 20;

fn id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+-[0-9a-f]{12}$").expect("valid id regex"))
}

fn chunk_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z]+-[0-9a-f]{12}-c\d{1,6}$").expect("valid chunk id regex"))
}

fn service_code_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Z0-9_]{1,40}$").expect("valid service code regex"))
}

fn table_separator_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\s|:-]+$").expect("valid table separator regex"))
}

#[derive(Clone)]
pub struct AdminState {
    pub runtime: Arc<KnowledgeRuntime>,
    pub store: AdminKnowledgeStore,
    pub ingest: Arc<IngestService>,
}

impl AdminState {
    pub fn new(runtime: Arc<KnowledgeRuntime>) -> Self {
        let store = AdminKnowledgeStore::new(runtime.store.clone());
        let ingest = Arc::new(IngestService::new(runtime.clone(), store.clone()));
        Self {
            runtime,
            store,
            ingest,
        }
    }
}

/// JSON error response matching FastAPI `{"detail": "..."}`.
struct ApiError {
    status: StatusCode,
    detail: String,
}

impl ApiError {
    fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, detail)
    }

    fn unprocessable(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
    }

    fn unavailable(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, detail)
    }

    fn internal(err: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "detail": self.detail }))).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

async fn require_ready(state: &AdminState) -> ApiResult<()> {
    state
        .store
        .require_ready()
        .await
        .map_err(|err| ApiError::unavailable(err.to_string()))
}

fn validate_id(id: &str) -> ApiResult<()> {
    if !id_regex().is_match(id) {
        return Err(ApiError::unprocessable("Mã định danh không hợp lệ."));
    }
    Ok(())
}

fn validate_chunk_id(id: &str) -> ApiResult<()> {
    if !chunk_id_regex().is_match(id) {
        return Err(ApiError::unprocessable("Mã đoạn không hợp lệ."));
    }
    Ok(())
}

async fn found_source(state: &AdminState, source_id: &str) -> ApiResult<Source> {
    state
        .store
        .get(source_id)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("Không có nguồn này."))
}

async fn current_space(runtime: &KnowledgeRuntime) -> ApiResult<Option<String>> {
    let config = runtime.embedding_config().await.map_err(ApiError::internal)?;
    if config.ready() {
        Ok(Some(config.space()))
    } else {
        Ok(None)
    }
}

fn attach_vector_counts(sources: Vec<Source>, counts: &HashMap<String, i64>) -> Vec<Source> {
    sources
        .into_iter()
        .map(|mut s| {
            s.embedded = counts.get(&s.id).copied().unwrap_or(0) as i32;
            s
        })
        .collect()
}

async fn with_vectors(state: &AdminState, sources: Vec<Source>) -> ApiResult<Vec<Source>> {
    let space = current_space(&state.runtime).await?;
    let counts = match space.as_deref() {
        Some(sp) => state
            .store
            .vector_counts(sp)
            .await
            .map_err(ApiError::internal)?,
        None => HashMap::new(),
    };
    Ok(attach_vector_counts(sources, &counts))
}

/// Builds the full knowledge admin `axum::Router` bound to a shared `Arc<KnowledgeRuntime>`.
pub fn build_admin_router(runtime: Arc<KnowledgeRuntime>) -> Router {
    let state = AdminState::new(runtime);
    Router::new()
        .route("/status", get(get_status))
        .route("/sources", get(list_sources))
        .route("/sources/bulk", post(bulk_sources))
        .route("/sources/preview", post(preview_sources))
        .route("/sources/confirm", post(confirm_sources))
        .route(
            "/sources/:source_id",
            get(get_source).patch(patch_source).delete(delete_source),
        )
        .route("/sources/:source_id/reindex", post(reindex_source))
        .route("/sources/:source_id/approve", post(approve_source))
        .route("/sources/:source_id/unapprove", post(unapprove_source))
        .route("/sources/:source_id/expire", post(expire_source))
        .route("/sources/:source_id/split", post(split_source))
        .route("/sources/:source_id/restore", post(restore_source))
        .route(
            "/sources/:source_id/structure",
            get(get_structure).put(save_structure),
        )
        .route("/sources/:source_id/chunks", get(list_chunks))
        .route("/sources/:source_id/events", get(list_events))
        .route("/chunks/:chunk_id", patch(patch_chunk))
        .route("/services", get(list_services).post(create_service))
        .route("/services/import", post(import_services))
        .route(
            "/services/:service_id",
            patch(patch_service).delete(delete_service),
        )
        .route("/gaps", get(list_gaps))
        .route("/gaps/:gap_id", patch(patch_gap))
        .route("/settings", get(get_settings).patch(patch_settings))
        .route("/settings/test-embedding", post(test_embedding))
        .route("/settings/reembed", post(reembed))
        .with_state(state)
}

// ============================================================================
// Status
// ============================================================================

async fn get_status(State(state): State<AdminState>) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    let status = state
        .runtime
        .embedder
        .status()
        .await
        .map_err(ApiError::internal)?;
    let connected = matches!(status.state, EmbedState::Ok | EmbedState::Working);
    Ok(Json(json!({
        "embedding_connected": connected,
        "embedding_model": status.model,
        "queue": status.missing,
        "warnings": embed_warnings(&status),
    })))
}

// ============================================================================
// Sources
// ============================================================================

#[derive(Debug, Deserialize)]
struct SourcesQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    processing: Option<String>,
    #[serde(default)]
    audience: Option<String>,
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    lifecycle: Option<String>,
    #[serde(default)]
    approved: Option<bool>,
    #[serde(default = "default_page")]
    page: usize,
}

fn default_page() -> usize {
    1
}

fn non_empty_opt(v: Option<String>) -> Option<String> {
    v.and_then(|s| if s.is_empty() { None } else { Some(s) })
}

async fn list_sources(
    State(state): State<AdminState>,
    Query(params): Query<SourcesQuery>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;

    if params.q.chars().count() > 200 {
        return Err(ApiError::unprocessable("Từ khóa tìm kiếm tối đa 200 ký tự."));
    }
    let processing = non_empty_opt(params.processing);
    if let Some(ref p) = processing {
        if !VALID_PROCESSINGS.contains(&p.as_str()) {
            return Err(ApiError::unprocessable("Trạng thái xử lý không hợp lệ."));
        }
    }
    let audience = non_empty_opt(params.audience);
    if let Some(ref a) = audience {
        if !VALID_AUDIENCES.contains(&a.as_str()) {
            return Err(ApiError::unprocessable("Đối tượng phải là patient hoặc staff."));
        }
    }
    let service = non_empty_opt(params.service);
    if let Some(ref svc) = service {
        if svc.chars().count() > 40 {
            return Err(ApiError::unprocessable("Mã dịch vụ tối đa 40 ký tự."));
        }
    }
    let lifecycle = non_empty_opt(params.lifecycle);
    if let Some(ref lc) = lifecycle {
        if !VALID_LIFECYCLES.contains(&lc.as_str()) {
            return Err(ApiError::unprocessable("Vòng đời tài liệu không hợp lệ."));
        }
    }
    if !(1..=10_000).contains(&params.page) {
        return Err(ApiError::unprocessable("Số trang phải từ 1 đến 10000."));
    }

    let filter = SourceFilter {
        q: params.q,
        processing,
        audience,
        service,
        lifecycle,
        approved: params.approved,
        page: params.page,
        page_size: PAGE_SIZE,
    };

    let (items, total) = state
        .store
        .find(&filter)
        .await
        .map_err(ApiError::internal)?;
    let everything = state
        .store
        .all_sources()
        .await
        .map_err(ApiError::internal)?;
    let chunks: i64 = everything.iter().map(|s| s.chunk_count as i64).sum();
    let embed_status = state
        .runtime
        .embedder
        .status()
        .await
        .map_err(ApiError::internal)?;
    let space = current_space(&state.runtime).await?;
    let vector_counts = match space.as_deref() {
        Some(sp) => state
            .store
            .vector_counts(sp)
            .await
            .map_err(ApiError::internal)?,
        None => HashMap::new(),
    };
    let embedded: i64 = vector_counts.values().sum();
    let wanted = embedded + embed_status.missing;
    let embedded_percent = if wanted > 0 {
        ((embedded as f64) * 100.0 / (wanted as f64)).round() as i64
    } else {
        0
    };

    let ready_count = everything.iter().filter(|s| s.processing == "ready").count();
    let errors_count = everything.iter().filter(|s| s.processing == "error").count();
    let processing_count = everything
        .iter()
        .filter(|s| s.processing == "queued" || s.processing == "processing")
        .count();

    let summary = json!({
        "ready": ready_count,
        "chunks": chunks,
        "embedded_percent": embedded_percent,
        "errors": errors_count,
        "unapproved": 0,
        "processing": processing_count,
    });
    let warnings = if everything.is_empty() {
        Vec::new()
    } else {
        embed_warnings(&embed_status)
    };

    let items_with_vec = attach_vector_counts(items, &vector_counts);
    let shown_items: Vec<Value> = items_with_vec.iter().map(source_shown).collect();

    Ok(Json(json!({
        "items": shown_items,
        "total": total,
        "page": params.page,
        "page_size": PAGE_SIZE,
        "summary": summary,
        "warnings": warnings,
    })))
}

async fn bulk_sources(
    State(state): State<AdminState>,
    Json(body): Json<BulkBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;

    if body.ids.is_empty() || body.ids.len() > 200 {
        return Err(ApiError::unprocessable("Danh sách nguồn phải có từ 1 đến 200 mục."));
    }
    if !VALID_BULK_ACTIONS.contains(&body.action.as_str()) {
        return Err(ApiError::unprocessable("Thao tác hàng loạt không hợp lệ."));
    }
    if let Some(ref aud) = body.audience {
        if !VALID_AUDIENCES.contains(&aud.as_str()) {
            return Err(ApiError::unprocessable("Đối tượng phải là patient hoặc staff."));
        }
    }

    let mut failed: Vec<Value> = Vec::new();
    let mut done: usize = 0;

    for source_id in &body.ids {
        let Some(source) = state
            .store
            .get(source_id)
            .await
            .map_err(ApiError::internal)?
        else {
            failed.push(json!({
                "id": source_id,
                "message": "Không có nguồn này.",
            }));
            continue;
        };
        bulk_one(&state, source, &body)
            .await
            .map_err(ApiError::internal)?;
        done += 1;
    }

    Ok(Json(json!({
        "done": done,
        "failed": failed,
    })))
}

async fn bulk_one(state: &AdminState, mut source: Source, body: &BulkBody) -> anyhow::Result<()> {
    let stamp = Utc::now();
    match body.action.as_str() {
        "delete" => {
            state.store.delete(&source.id).await?;
            state.runtime.changed();
        }
        "reindex" => {
            let services = state.store.services().await?;
            state.ingest.rechunk(&source, &services, None).await?;
            state.ingest.event(&source.id, "reindexed", "").await?;
        }
        "approve" => {
            source.approved = true;
            source.approved_by = Some(ADMIN.to_string());
            source.approved_at = Some(stamp);
            state.store.save(&source).await?;
        }
        "unapprove" => {
            source.approved = false;
            source.approved_by = None;
            source.approved_at = None;
            state.store.save(&source).await?;
        }
        _ => {
            if let Some(ref aud) = body.audience {
                source.audience = aud.clone();
                source.updated_at = Some(stamp);
                state.store.save(&source).await?;
            }
        }
    }
    Ok(())
}

async fn preview_sources(
    State(state): State<AdminState>,
    Json(body): Json<PreviewBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;

    if body.inputs.is_empty() || body.inputs.len() > 50 {
        return Err(ApiError::unprocessable("Số lượng tệp xem trước phải từ 1 đến 50."));
    }
    for item in &body.inputs {
        if !(1..=2000).contains(&item.key.chars().count()) {
            return Err(ApiError::unprocessable("key phải dài từ 1 đến 2000 ký tự."));
        }
        if !(1..=1000).contains(&item.name.chars().count()) {
            return Err(ApiError::unprocessable("name phải dài từ 1 đến 1000 ký tự."));
        }
        if item.kind != "file" && item.kind != "text" {
            return Err(ApiError::unprocessable("kind phải là file hoặc text."));
        }
        if item.size < 0 {
            return Err(ApiError::unprocessable("size không được âm."));
        }
        if let Some(ref b64) = item.base64 {
            if b64.len() > 40_000_000 {
                return Err(ApiError::unprocessable("base64 vượt quá giới hạn."));
            }
        }
    }

    let settings = state.runtime.settings().await.map_err(ApiError::internal)?;
    let benchmark = settings
        .get("benchmark_mode")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let result = state
        .ingest
        .preview(&body.inputs, benchmark)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(result))
}

async fn confirm_sources(
    State(state): State<AdminState>,
    Json(body): Json<ConfirmBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;

    if !(1..=100).contains(&body.preview_id.chars().count()) {
        return Err(ApiError::unprocessable("preview_id phải dài từ 1 đến 100 ký tự."));
    }
    if body.items.is_empty() || body.items.len() > 50 {
        return Err(ApiError::unprocessable("Số mục xác nhận phải từ 1 đến 50."));
    }
    for item in &body.items {
        if !(1..=2000).contains(&item.key.chars().count()) {
            return Err(ApiError::unprocessable("key phải dài từ 1 đến 2000 ký tự."));
        }
        if !(1..=300).contains(&item.title.chars().count()) {
            return Err(ApiError::unprocessable("Tiêu đề phải dài từ 1 đến 300 ký tự."));
        }
        if let Some(ref code) = item.doc_code {
            if code.chars().count() > 120 {
                return Err(ApiError::unprocessable("doc_code tối đa 120 ký tự."));
            }
        }
        if !VALID_AUDIENCES.contains(&item.audience.as_str()) {
            return Err(ApiError::unprocessable("Đối tượng phải là patient hoặc staff."));
        }
        if item.services.len() > 50 {
            return Err(ApiError::unprocessable("services tối đa 50 phần tử."));
        }
        if !VALID_LIFECYCLES.contains(&item.lifecycle.as_str()) {
            return Err(ApiError::unprocessable("Vòng đời tài liệu không hợp lệ."));
        }
        if let Some(ref ver) = item.version {
            if ver.chars().count() > 40 {
                return Err(ApiError::unprocessable("version tối đa 40 ký tự."));
            }
        }
        if let Some(ref sup) = item.supersedes {
            if sup.chars().count() > 100 {
                return Err(ApiError::unprocessable("supersedes tối đa 100 ký tự."));
            }
        }
        if item.note.chars().count() > 2000 {
            return Err(ApiError::unprocessable("Ghi chú tối đa 2000 ký tự."));
        }
        if !VALID_ON_SAME_CODE.contains(&item.on_same_code.as_str()) {
            return Err(ApiError::unprocessable("on_same_code phải là version hoặc skip."));
        }
    }

    let settings = state.runtime.settings().await.map_err(ApiError::internal)?;
    let benchmark = settings
        .get("benchmark_mode")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let services = state.store.services().await.map_err(ApiError::internal)?;

    match state
        .ingest
        .confirm(&body.preview_id, &body.items, &services, benchmark)
        .await
    {
        Ok(val) => Ok(Json(val)),
        Err(ConfirmError::NotFound(msg)) => Err(ApiError::not_found(msg)),
        Err(ConfirmError::Internal(err)) => Err(ApiError::internal(err)),
    }
}

async fn get_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let source = found_source(&state, &source_id).await?;
    let mut enriched = with_vectors(&state, vec![source]).await?;
    let source = enriched.remove(0);
    Ok(Json(source_shown(&source)))
}

async fn patch_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
    Json(body): Json<SourcePatch>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;

    let mut source = found_source(&state, &source_id).await?;
    let mut changed_fields: Vec<&'static str> = Vec::new();

    if let Some(title) = body.title {
        if !(1..=300).contains(&title.chars().count()) {
            return Err(ApiError::unprocessable("Tiêu đề phải dài từ 1 đến 300 ký tự."));
        }
        source.title = title;
        changed_fields.push("title");
    }
    if let Some(audience) = body.audience {
        if !VALID_AUDIENCES.contains(&audience.as_str()) {
            return Err(ApiError::unprocessable("Đối tượng phải là patient hoặc staff."));
        }
        source.audience = audience;
        changed_fields.push("audience");
    }
    if let Some(services) = body.services {
        if services.len() > 50 {
            return Err(ApiError::unprocessable("services tối đa 50 phần tử."));
        }
        source.services = services;
        changed_fields.push("services");
    }
    if let Some(effective_from) = body.effective_from {
        source.effective_from = effective_from;
        changed_fields.push("effective_from");
    }
    if let Some(effective_to) = body.effective_to {
        source.effective_to = effective_to;
        changed_fields.push("effective_to");
    }
    if let Some(note) = body.note {
        if note.chars().count() > 2000 {
            return Err(ApiError::unprocessable("Ghi chú tối đa 2000 ký tự."));
        }
        source.note = note;
        changed_fields.push("note");
    }

    source.updated_at = Some(Utc::now());
    state.store.save(&source).await.map_err(ApiError::internal)?;
    state
        .ingest
        .event(&source_id, "edited", &changed_fields.join(", "))
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(source_shown(&source)))
}

async fn delete_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<StatusCode> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let deleted = state
        .store
        .delete(&source_id)
        .await
        .map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::not_found("Không có nguồn này."));
    }
    state.runtime.changed();
    Ok(StatusCode::NO_CONTENT)
}

async fn reindex_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let source = found_source(&state, &source_id).await?;
    let services = state.store.services().await.map_err(ApiError::internal)?;
    let changed = state
        .ingest
        .rechunk(&source, &services, None)
        .await
        .map_err(ApiError::internal)?;
    state
        .ingest
        .event(&source_id, "reindexed", "")
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(source_shown(&changed)))
}

async fn approve_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let mut source = found_source(&state, &source_id).await?;
    source.approved = true;
    source.approved_by = Some(ADMIN.to_string());
    source.approved_at = Some(Utc::now());
    state.store.save(&source).await.map_err(ApiError::internal)?;
    state
        .ingest
        .event(&source_id, "approved", "")
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(source_shown(&source)))
}

async fn unapprove_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let mut source = found_source(&state, &source_id).await?;
    source.approved = false;
    source.approved_by = None;
    source.approved_at = None;
    state.store.save(&source).await.map_err(ApiError::internal)?;
    state
        .ingest
        .event(&source_id, "unapproved", "")
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(source_shown(&source)))
}

async fn expire_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let mut source = found_source(&state, &source_id).await?;
    source.lifecycle = "expired".to_string();
    source.updated_at = Some(Utc::now());
    state.store.save(&source).await.map_err(ApiError::internal)?;
    state
        .ingest
        .event(&source_id, "expired", "")
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(source_shown(&source)))
}

async fn get_structure(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let source = found_source(&state, &source_id).await?;
    let (_, body) = split_head(&source.markdown);
    Ok(Json(json!({
        "markdown": source.markdown,
        "outline": outline(&body),
    })))
}

async fn save_structure(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
    Json(body): Json<StructureBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let md_len = body.markdown.chars().count();
    if !(1..=1_000_000).contains(&md_len) {
        return Err(ApiError::unprocessable(
            "Nội dung Markdown phải dài từ 1 đến 1,000,000 ký tự.",
        ));
    }
    let source = found_source(&state, &source_id).await?;
    let services = state.store.services().await.map_err(ApiError::internal)?;
    let changed = state
        .ingest
        .rechunk(&source, &services, Some(&body.markdown))
        .await
        .map_err(ApiError::internal)?;
    state
        .ingest
        .event(&source_id, "edited", "Sửa bản dựng cấu trúc")
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(source_shown(&changed)))
}

async fn split_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
    Json(body): Json<SplitBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    if body.sections.is_empty() || body.sections.len() > 200 {
        return Err(ApiError::unprocessable("Danh sách mục tách phải có từ 1 đến 200 mục."));
    }
    if !(1..=300).contains(&body.title.chars().count()) {
        return Err(ApiError::unprocessable("Tiêu đề phải dài từ 1 đến 300 ký tự."));
    }

    let source = found_source(&state, &source_id).await?;
    let chosen: HashSet<usize> = body.sections.iter().copied().collect();
    let (kept, moved) = split_markdown(&source.markdown, &chosen);
    if moved.trim().is_empty() {
        return Err(ApiError::bad_request("Chưa chọn mục nào để tách."));
    }

    let services = state.store.services().await.map_err(ApiError::internal)?;
    state
        .ingest
        .rechunk(&source, &services, Some(&kept))
        .await
        .map_err(ApiError::internal)?;

    let created_at = Utc::now();
    let mut new_source = source.clone();
    new_source.id = new_id("src");
    new_source.title = body.title.clone();
    new_source.doc_code = None;
    new_source.version = None;
    new_source.supersedes = None;
    new_source.created_at = Some(created_at);
    new_source.updated_at = Some(created_at);

    let new_markdown = format!("# {}\n\n{}", body.title, moved);
    let made = state
        .ingest
        .rechunk(&new_source, &services, Some(&new_markdown))
        .await
        .map_err(ApiError::internal)?;

    state
        .ingest
        .event(&source_id, "edited", &format!("Tách mục sang \"{}\"", body.title))
        .await
        .map_err(ApiError::internal)?;
    state
        .ingest
        .event(&made.id, "uploaded", &format!("Tách từ \"{}\"", source.title))
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(source_shown(&made)))
}

#[derive(Debug, Deserialize)]
struct ChunksQuery {
    #[serde(default)]
    q: String,
    #[serde(default = "default_page")]
    page: usize,
}

async fn list_chunks(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
    Query(params): Query<ChunksQuery>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    if params.q.chars().count() > 200 {
        return Err(ApiError::unprocessable("Từ khóa tìm kiếm tối đa 200 ký tự."));
    }
    if !(1..=10_000).contains(&params.page) {
        return Err(ApiError::unprocessable("Số trang phải từ 1 đến 10000."));
    }

    let _ = found_source(&state, &source_id).await?;
    let space = current_space(&state.runtime).await?;
    let (items, total) = state
        .store
        .chunks(
            &source_id,
            &params.q,
            params.page,
            CHUNK_PAGE,
            space.as_deref(),
        )
        .await
        .map_err(ApiError::internal)?;
    let shown: Vec<Value> = items.iter().map(chunk_shown).collect();

    Ok(Json(json!({
        "items": shown,
        "total": total,
        "page": params.page,
        "page_size": CHUNK_PAGE,
    })))
}

async fn patch_chunk(
    State(state): State<AdminState>,
    Path(chunk_id): Path<String>,
    Json(body): Json<ChunkPatch>,
) -> ApiResult<StatusCode> {
    require_ready(&state).await?;
    validate_chunk_id(&chunk_id)?;

    if let Some(ref svcs) = body.services {
        if svcs.len() > 50 {
            return Err(ApiError::unprocessable("services tối đa 50 phần tử."));
        }
    }
    if let Some(ref kind) = body.kind {
        if kind.chars().count() > 40 {
            return Err(ApiError::unprocessable("kind tối đa 40 ký tự."));
        }
    }

    let updated = state
        .store
        .update_chunk(&chunk_id, body.services.as_deref(), body.kind.as_deref())
        .await
        .map_err(ApiError::internal)?;
    if !updated {
        return Err(ApiError::not_found("Không có đoạn này."));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn list_events(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    let _ = found_source(&state, &source_id).await?;
    let events = state
        .store
        .events(&source_id)
        .await
        .map_err(ApiError::internal)?;
    let shown: Vec<Value> = events.iter().map(event_shown).collect();
    Ok(Json(Value::Array(shown)))
}

async fn restore_source(
    State(state): State<AdminState>,
    Path(source_id): Path<String>,
    Json(body): Json<RestoreBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&source_id)?;
    if !(1..=100).contains(&body.event.chars().count()) {
        return Err(ApiError::unprocessable("Mã sự kiện phải dài từ 1 đến 100 ký tự."));
    }
    let _ = found_source(&state, &source_id).await?;
    Err(ApiError::conflict(
        "Bản này chưa giữ các phiên bản cũ để khôi phục.",
    ))
}

// ============================================================================
// Services
// ============================================================================

async fn list_services(State(state): State<AdminState>) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    let counts = state
        .store
        .service_chunks()
        .await
        .map_err(ApiError::internal)?;
    let services = state.store.services().await.map_err(ApiError::internal)?;
    let shown: Vec<Value> = services
        .iter()
        .map(|s| service_shown(s, counts.get(&s.code).copied().unwrap_or(0)))
        .collect();
    Ok(Json(Value::Array(shown)))
}

async fn create_service(
    State(state): State<AdminState>,
    Json(body): Json<ServiceBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_ready(&state).await?;

    if !service_code_regex().is_match(&body.code) {
        return Err(ApiError::unprocessable(
            "Mã dịch vụ chỉ gồm chữ hoa, số và dấu gạch dưới (1-40 ký tự).",
        ));
    }
    if !(1..=200).contains(&body.name.chars().count()) {
        return Err(ApiError::unprocessable("Tên dịch vụ phải dài từ 1 đến 200 ký tự."));
    }
    if body.aliases.len() > 50 {
        return Err(ApiError::unprocessable("Tên gọi khác tối đa 50 mục."));
    }
    if body.description.chars().count() > 2000 {
        return Err(ApiError::unprocessable("Mô tả tối đa 2000 ký tự."));
    }
    if body.branches.len() > 20 {
        return Err(ApiError::unprocessable("Chi nhánh tối đa 20 mục."));
    }

    let existing = state.store.services().await.map_err(ApiError::internal)?;
    if existing.iter().any(|s| s.code == body.code) {
        return Err(ApiError::conflict(format!(
            "Đã có dịch vụ mã {}.",
            body.code
        )));
    }

    let service = Service {
        id: new_id("svc"),
        code: body.code,
        name: body.name,
        aliases: body.aliases,
        description: body.description,
        branches: body.branches,
        enabled: body.enabled,
    };
    state
        .store
        .save_service(&service)
        .await
        .map_err(ApiError::internal)?;
    Ok((StatusCode::CREATED, Json(service_shown(&service, 0))))
}

async fn patch_service(
    State(state): State<AdminState>,
    Path(service_id): Path<String>,
    Json(body): Json<ServicePatch>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&service_id)?;

    let services = state.store.services().await.map_err(ApiError::internal)?;
    let mut current = services
        .iter()
        .find(|s| s.id == service_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("Không có dịch vụ này."))?;

    if let Some(code) = body.code {
        if !service_code_regex().is_match(&code) {
            return Err(ApiError::unprocessable(
                "Mã dịch vụ chỉ gồm chữ hoa, số và dấu gạch dưới (1-40 ký tự).",
            ));
        }
        if services.iter().any(|s| s.code == code && s.id != service_id) {
            return Err(ApiError::conflict(format!("Đã có dịch vụ mã {code}.")));
        }
        current.code = code;
    }
    if let Some(name) = body.name {
        if !(1..=200).contains(&name.chars().count()) {
            return Err(ApiError::unprocessable("Tên dịch vụ phải dài từ 1 đến 200 ký tự."));
        }
        current.name = name;
    }
    if let Some(aliases) = body.aliases {
        if aliases.len() > 50 {
            return Err(ApiError::unprocessable("Tên gọi khác tối đa 50 mục."));
        }
        current.aliases = aliases;
    }
    if let Some(description) = body.description {
        if description.chars().count() > 2000 {
            return Err(ApiError::unprocessable("Mô tả tối đa 2000 ký tự."));
        }
        current.description = description;
    }
    if let Some(branches) = body.branches {
        if branches.len() > 20 {
            return Err(ApiError::unprocessable("Chi nhánh tối đa 20 mục."));
        }
        current.branches = branches;
    }
    if let Some(enabled) = body.enabled {
        current.enabled = enabled;
    }

    state
        .store
        .save_service(&current)
        .await
        .map_err(ApiError::internal)?;
    let counts = state
        .store
        .service_chunks()
        .await
        .map_err(ApiError::internal)?;
    let count = counts.get(&current.code).copied().unwrap_or(0);
    Ok(Json(service_shown(&current, count)))
}

async fn delete_service(
    State(state): State<AdminState>,
    Path(service_id): Path<String>,
) -> ApiResult<StatusCode> {
    require_ready(&state).await?;
    validate_id(&service_id)?;
    let deleted = state
        .store
        .delete_service(&service_id)
        .await
        .map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::not_found("Không có dịch vụ này."));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn import_services(
    State(state): State<AdminState>,
    Json(body): Json<ImportBody>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    let tlen = body.text.chars().count();
    if !(1..=200_000).contains(&tlen) {
        return Err(ApiError::unprocessable(
            "Nội dung nhập phải dài từ 1 đến 200,000 ký tự.",
        ));
    }
    let parsed = parse_service_table(&body.text);
    let shown: Vec<Value> = parsed.iter().map(|s| service_shown(s, 0)).collect();
    Ok(Json(Value::Array(shown)))
}

// ============================================================================
// Gaps
// ============================================================================

#[derive(Debug, Deserialize)]
struct GapsQuery {
    #[serde(default = "default_gap_state")]
    state: String,
}

fn default_gap_state() -> String {
    "open".to_string()
}

async fn list_gaps(
    State(state): State<AdminState>,
    Query(params): Query<GapsQuery>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    if !VALID_GAP_STATES.contains(&params.state.as_str()) {
        return Err(ApiError::unprocessable(
            "Trạng thái phải là open, ignored hoặc answered.",
        ));
    }
    let gaps = state
        .store
        .gaps(&params.state)
        .await
        .map_err(ApiError::internal)?;
    let shown: Vec<Value> = gaps.iter().map(gap_shown).collect();
    Ok(Json(Value::Array(shown)))
}

async fn patch_gap(
    State(state): State<AdminState>,
    Path(gap_id): Path<String>,
    Json(body): Json<GapPatch>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    validate_id(&gap_id)?;
    if !VALID_GAP_STATES.contains(&body.state.as_str()) {
        return Err(ApiError::unprocessable(
            "Trạng thái phải là open, ignored hoặc answered.",
        ));
    }
    let gap = state
        .store
        .set_gap(&gap_id, &body.state)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("Không có câu hỏi này."))?;
    Ok(Json(gap_shown(&gap)))
}

// ============================================================================
// Settings
// ============================================================================

async fn get_settings(State(state): State<AdminState>) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    let settings = settings_with_counts(&state.runtime)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(settings))
}

async fn patch_settings(
    State(state): State<AdminState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    match save_settings(&state.runtime, &body).await {
        Ok(settings) => Ok(Json(settings)),
        Err(SettingsError::Validation(msg)) => Err(ApiError::unprocessable(msg)),
        Err(SettingsError::NoSealingKey) => Err(ApiError::conflict(NO_SEALING_KEY)),
        Err(SettingsError::Internal(err)) => Err(ApiError::internal(err)),
    }
}

async fn test_embedding(State(state): State<AdminState>) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    let config = state
        .runtime
        .embedding_config()
        .await
        .map_err(ApiError::internal)?;
    match state
        .runtime
        .client
        .probe(&config, TEST_EMBEDDING_TIMEOUT_S)
        .await
    {
        Ok(probe) => Ok(Json(json!({
            "ok": true,
            "dimensions": probe.dimensions,
            "normalised": (probe.norm - 1.0).abs() < NORMALISED_WITHIN,
            "ms": probe.ms.round() as i64,
            "message": "Kết nối tốt",
        }))),
        Err(err) => Ok(Json(json!({
            "ok": false,
            "dimensions": Value::Null,
            "normalised": Value::Null,
            "ms": Value::Null,
            "message": err.message,
        }))),
    }
}

async fn reembed(State(state): State<AdminState>) -> ApiResult<Json<Value>> {
    require_ready(&state).await?;
    let Some(space) = current_space(&state.runtime).await? else {
        return Err(ApiError::conflict("Chưa kết nối embedding."));
    };
    state
        .store
        .clear_vectors(&space)
        .await
        .map_err(ApiError::internal)?;
    let queued = state
        .store
        .missing_count(&space)
        .await
        .map_err(ApiError::internal)?;
    state.runtime.embedder.wake();
    Ok(Json(json!({ "queued": queued })))
}

// ============================================================================
// Pure Helpers (Markdown splitting, service table parsing, embed warnings)
// ============================================================================

/// Splits `markdown` into `(kept, moved)` by 0-based outline section indices.
/// Preserves any YAML frontmatter head on `kept`.
pub fn split_markdown(markdown: &str, chosen: &HashSet<usize>) -> (String, String) {
    let (head_prefix, _, body) = split_head_with_prefix(markdown);
    let cut: Vec<Section> = sections(&body)
        .into_iter()
        .filter(|s| s.level > 0 || !s.text().is_empty())
        .collect();

    let render = |section: &Section| -> String {
        let body_text = section.text();
        if section.level > 0 {
            let hashes = "#".repeat(section.level);
            format!("{hashes} {}\n{body_text}", section.title)
                .trim()
                .to_string()
        } else {
            body_text
        }
    };

    let mut kept_parts = Vec::new();
    let mut moved_parts = Vec::new();
    let mut headed_idx = 0usize;

    for section in &cut {
        let is_picked = if section.level > 0 {
            let picked = chosen.contains(&headed_idx);
            headed_idx += 1;
            picked
        } else {
            false
        };
        if is_picked {
            moved_parts.push(render(section));
        } else {
            kept_parts.push(render(section));
        }
    }

    let kept = format!("{head_prefix}{}", kept_parts.join("\n\n"));
    let moved = moved_parts.join("\n\n");
    (kept, moved)
}

/// Parses services from a pasted CSV or Markdown table (`code | name | aliases (;) | description`).
pub fn parse_service_table(raw: &str) -> Vec<Service> {
    let sep_re = table_separator_regex();
    let code_re = service_code_regex();
    let rows: Vec<Vec<String>> = raw
        .lines()
        .filter(|line| !line.trim().is_empty() && !sep_re.is_match(line))
        .map(parse_cells)
        .collect();

    let start = if let Some(first_row) = rows.first() {
        let first_cell = first_row.first().map(String::as_str).unwrap_or("");
        if matches!(fold(first_cell).as_str(), "code" | "ma" | "ma dich vu") {
            1
        } else {
            0
        }
    } else {
        0
    };

    let mut found = Vec::new();
    for cells in rows.into_iter().skip(start) {
        let code = cells
            .first()
            .map(|c| c.trim().to_uppercase())
            .unwrap_or_default();
        let name = cells
            .get(1)
            .map(|c| c.trim().to_string())
            .unwrap_or_default();
        if !code_re.is_match(&code) || name.is_empty() {
            continue;
        }
        let aliases: Vec<String> = cells
            .get(2)
            .map(|raw_aliases| {
                raw_aliases
                    .split(';')
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let description = cells
            .get(3)
            .map(|c| c.trim().to_string())
            .unwrap_or_default();
        found.push(Service {
            id: new_id("svc"),
            code,
            name,
            aliases,
            description,
            branches: Vec::new(),
            enabled: true,
        });
    }
    found
}

fn parse_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let stripped = trimmed.trim_matches('|');
    let sep = if line.contains('|') { '|' } else { ',' };
    stripped.split(sep).map(|c| c.trim().to_string()).collect()
}

pub fn embed_warnings(status: &EmbedStatus) -> Vec<String> {
    match status.state {
        EmbedState::Off => status.message.clone().into_iter().collect(),
        EmbedState::Error => {
            let msg = status.message.as_deref().unwrap_or("");
            vec![format!(
                "Embedding đang lỗi: {msg} Các đoạn chưa có vector chỉ được tìm bằng từ khóa."
            )]
        }
        EmbedState::Working if status.missing > 0 => {
            vec![format!("Đang nhúng: còn {} đoạn chưa có vector.", status.missing)]
        }
        _ => Vec::new(),
    }
}
