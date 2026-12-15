//! Admin HTTP routes for the conversations plugin under `/v1/plugins/conversations`.
//!
//! 1:1 port of `plugins/conversations/routes.py` using Axum 0.7.

use std::collections::HashSet;
use std::sync::Arc;

use agent_proto::valid_channel_name;
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::models::Conversation;
use crate::plugin::ConversationsRuntime;
use crate::scenario_models::Reach;
use crate::scenarios::EmbedError;
use crate::settings::Settings;

pub const MAX_DELETE: usize = 100;

#[derive(Debug)]
pub enum ApiError {
    ServiceUnavailable(String),
    NotFound(String),
    Unprocessable(String),
    Internal(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, detail) = match self {
            Self::ServiceUnavailable(msg) => (StatusCode::SERVICE_UNAVAILABLE, msg),
            Self::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            Self::Unprocessable(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg),
            Self::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg),
        };
        (status, Json(json!({ "detail": detail }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err.to_string())
    }
}

fn is_valid_prefixed_hex20(id: &str, prefix: &str) -> bool {
    let Some(hex_part) = id.strip_prefix(prefix) else {
        return false;
    };
    hex_part.len() == 20
        && hex_part
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_valid_conversation_id(id: &str) -> bool {
    is_valid_prefixed_hex20(id, "cv-")
}

pub fn is_valid_episode_id(id: &str) -> bool {
    is_valid_prefixed_hex20(id, "ep-")
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExcludeBody {
    pub excluded: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteBody {
    pub ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnableBody {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrySearchBody {
    pub query: String,
    #[serde(default)]
    pub channel: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    pub channel: Option<String>,
    #[serde(default)]
    pub q: String,
    #[serde(default = "default_list_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_list_limit() -> i64 {
    30
}

#[derive(Debug, Deserialize)]
pub struct MessagesQuery {
    #[serde(default = "default_messages_limit")]
    pub limit: i64,
}

fn default_messages_limit() -> i64 {
    300
}

#[derive(Debug, Deserialize)]
pub struct PeopleQuery {
    pub channel: String,
}

async fn require_ready(
    State(runtime): State<Arc<ConversationsRuntime>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    runtime.ready().await.map_err(ApiError::ServiceUnavailable)?;
    Ok(next.run(request).await)
}

async fn find_conversation(
    runtime: &ConversationsRuntime,
    conversation_id: &str,
) -> Result<Conversation, ApiError> {
    if !is_valid_conversation_id(conversation_id) {
        return Err(ApiError::Unprocessable(
            "Mã cuộc trò chuyện không hợp lệ.".to_string(),
        ));
    }
    runtime
        .store
        .get(conversation_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Không có cuộc trò chuyện này.".to_string()))
}

async fn forget_conversations(
    runtime: &ConversationsRuntime,
    conversation_ids: &[String],
) -> Result<Value, ApiError> {
    let scenarios = runtime
        .episodes
        .delete_of_conversations(conversation_ids)
        .await?;
    let deleted = runtime.store.delete_many(conversation_ids).await?;
    Ok(json!({ "deleted": deleted, "scenarios": scenarios }))
}

fn validate_list_query(q: &ListQuery) -> Result<(), ApiError> {
    if let Some(ref ch) = q.channel {
        if ch.len() > 64 || !valid_channel_name(ch) {
            return Err(ApiError::Unprocessable("Tên kênh không đúng.".to_string()));
        }
    }
    if q.q.chars().count() > 200 {
        return Err(ApiError::Unprocessable(
            "Từ khóa tìm kiếm tối đa 200 ký tự.".to_string(),
        ));
    }
    if !(1..=100).contains(&q.limit) {
        return Err(ApiError::Unprocessable(
            "limit phải nằm trong khoảng 1..100.".to_string(),
        ));
    }
    if q.offset < 0 {
        return Err(ApiError::Unprocessable("offset phải >= 0.".to_string()));
    }
    Ok(())
}

async fn get_settings(
    State(runtime): State<Arc<ConversationsRuntime>>,
) -> Result<Json<Settings>, ApiError> {
    Ok(Json(runtime.settings().await?))
}

async fn put_settings(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Json(body): Json<Settings>,
) -> Result<Json<Settings>, ApiError> {
    let validated = body
        .validate_and_normalize()
        .map_err(ApiError::Unprocessable)?;
    let saved = runtime.save_settings(validated).await?;
    Ok(Json(saved))
}

async fn list_conversations(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    validate_list_query(&query)?;
    let (rows, total) = runtime
        .store
        .conversations(query.channel.as_deref(), &query.q, query.limit, query.offset)
        .await?;
    let items: Vec<Value> = rows.iter().map(Conversation::shown).collect();
    Ok(Json(json!({ "conversations": items, "total": total })))
}

async fn get_conversation(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Path(conversation_id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Value>, ApiError> {
    if !(1..=1000).contains(&query.limit) {
        return Err(ApiError::Unprocessable(
            "limit phải nằm trong khoảng 1..1000.".to_string(),
        ));
    }
    let conversation = find_conversation(&runtime, &conversation_id).await?;
    let messages = runtime.store.messages(&conversation_id, query.limit).await?;
    let shown_msgs: Vec<Value> = messages.iter().map(|m| m.shown()).collect();
    Ok(Json(json!({
        "conversation": conversation.shown(),
        "messages": shown_msgs,
    })))
}

async fn change_conversation(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Path(conversation_id): Path<String>,
    Json(body): Json<ExcludeBody>,
) -> Result<Json<Value>, ApiError> {
    let _ = find_conversation(&runtime, &conversation_id).await?;
    runtime
        .store
        .set_excluded(&conversation_id, body.excluded)
        .await?;
    let updated = find_conversation(&runtime, &conversation_id).await?;
    Ok(Json(updated.shown()))
}

async fn delete_conversation(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Path(conversation_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = find_conversation(&runtime, &conversation_id).await?;
    let _ = forget_conversations(&runtime, &[conversation_id]).await?;
    Ok(Json(json!({ "deleted": true })))
}

async fn delete_conversations(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Json(body): Json<DeleteBody>,
) -> Result<Json<Value>, ApiError> {
    if body.ids.is_empty() || body.ids.len() > MAX_DELETE {
        return Err(ApiError::Unprocessable(format!(
            "ids phải có từ 1 đến {MAX_DELETE} phần tử."
        )));
    }
    let mut seen = HashSet::with_capacity(body.ids.len());
    let mut unique = Vec::with_capacity(body.ids.len());
    for id in body.ids {
        if !is_valid_conversation_id(&id) {
            return Err(ApiError::Unprocessable(format!(
                "Mã cuộc trò chuyện không hợp lệ: {id}"
            )));
        }
        if seen.insert(id.clone()) {
            unique.push(id);
        }
    }
    let result = forget_conversations(&runtime, &unique).await?;
    Ok(Json(result))
}

async fn list_people(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Query(query): Query<PeopleQuery>,
) -> Result<Json<Value>, ApiError> {
    if query.channel.len() > 64 || !valid_channel_name(&query.channel) {
        return Err(ApiError::Unprocessable("Tên kênh không đúng.".to_string()));
    }
    let rows = runtime.store.people(&query.channel).await?;
    let items: Vec<Value> = rows.iter().map(|p| p.shown()).collect();
    Ok(Json(json!({ "people": items })))
}

async fn list_scenarios(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    validate_list_query(&query)?;
    let (rows, total) = runtime
        .episodes
        .episodes(query.channel.as_deref(), &query.q, query.limit, query.offset)
        .await?;
    let items: Vec<Value> = rows.iter().map(|e| e.shown()).collect();
    Ok(Json(json!({ "scenarios": items, "total": total })))
}

async fn scenarios_status(
    State(runtime): State<Arc<ConversationsRuntime>>,
) -> Result<Json<Value>, ApiError> {
    let (counts, connected) = runtime.scenarios.counts().await?;
    Ok(Json(json!({
        "scenarios": counts.episodes,
        "without_vector": counts.without_vector,
        "embedding_connected": connected,
        "embedding_error": runtime.scenarios.embedding_error(),
    })))
}

async fn refresh_scenarios(
    State(runtime): State<Arc<ConversationsRuntime>>,
) -> Result<Json<Value>, ApiError> {
    let cut = runtime.scenarios.cut_once(Some(0.0)).await?;
    match runtime.scenarios.embed_once().await {
        Ok(_) | Err(EmbedError::Unavailable(_)) => {}
        Err(EmbedError::Other(err)) => return Err(ApiError::from(err)),
    }
    Ok(Json(json!({
        "conversations": cut.conversations,
        "new": cut.episodes,
        "joined": cut.joined,
    })))
}

async fn try_search(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Json(body): Json<TrySearchBody>,
) -> Result<Json<Value>, ApiError> {
    let qlen = body.query.chars().count();
    if !(3..=300).contains(&qlen) {
        return Err(ApiError::Unprocessable(
            "query phải có độ dài từ 3 đến 300 ký tự.".to_string(),
        ));
    }
    if let Some(ref ch) = body.channel {
        if ch.len() > 64 || !valid_channel_name(ch) {
            return Err(ApiError::Unprocessable("Tên kênh không đúng.".to_string()));
        }
    }
    let settings = runtime.settings().await?.scenarios;
    let reach = runtime
        .scenarios
        .reach_of(body.channel.as_deref(), &settings)
        .unwrap_or_else(|| Reach {
            channel: Some(String::new()),
            plugin: None,
        });
    let hits = runtime
        .scenarios
        .search(&body.query, &reach, &settings)
        .await?;
    let shown_hits: Vec<Value> = hits.iter().map(|h| h.shown()).collect();
    Ok(Json(json!({
        "hits": shown_hits,
        "scope": settings.scope.as_str(),
    })))
}

async fn change_scenario(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Path(episode_id): Path<String>,
    Json(body): Json<EnableBody>,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_episode_id(&episode_id) {
        return Err(ApiError::Unprocessable(
            "Mã kịch bản không hợp lệ.".to_string(),
        ));
    }
    if !runtime.episodes.set_enabled(&episode_id, body.enabled).await? {
        return Err(ApiError::NotFound("Không có kịch bản này.".to_string()));
    }
    let found = runtime.episodes.get(&episode_id).await?;
    Ok(Json(found.map(|e| e.shown()).unwrap_or_else(|| json!({}))))
}

async fn delete_scenario(
    State(runtime): State<Arc<ConversationsRuntime>>,
    Path(episode_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_episode_id(&episode_id) {
        return Err(ApiError::Unprocessable(
            "Mã kịch bản không hợp lệ.".to_string(),
        ));
    }
    if !runtime.episodes.delete(&episode_id).await? {
        return Err(ApiError::NotFound("Không có kịch bản này.".to_string()));
    }
    Ok(Json(json!({ "deleted": true })))
}

pub fn conversations_routes(runtime: Arc<ConversationsRuntime>) -> Router {
    Router::new()
        .route("/settings", get(get_settings).put(put_settings))
        .route("/conversations", get(list_conversations))
        .route("/conversations/delete", post(delete_conversations))
        .route(
            "/conversations/:conversation_id",
            get(get_conversation)
                .patch(change_conversation)
                .delete(delete_conversation),
        )
        .route(
            "/conversations/:conversation_id/exclude",
            post(change_conversation).patch(change_conversation),
        )
        .route("/people", get(list_people))
        .route("/scenarios", get(list_scenarios))
        .route("/scenarios/status", get(scenarios_status))
        .route("/scenarios/refresh", post(refresh_scenarios))
        .route("/scenarios/cut", post(refresh_scenarios))
        .route("/scenarios/search", post(try_search))
        .route(
            "/scenarios/:episode_id",
            patch(change_scenario).delete(delete_scenario),
        )
        .layer(middleware::from_fn_with_state(
            Arc::clone(&runtime),
            require_ready,
        ))
        .with_state(runtime)
}
