//! The admin routes of the skills plugin, under `/v1/plugins/skills`: list, create, change, the
//! versions of an item and going back to one, a dry-run check, the authoring chat and a preview of
//! what a channel gets. Every route answers 503 while the plugin's tables are missing.

use std::sync::{Arc, OnceLock};

use agent_proto::Principal;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::check::check;
use crate::models::{Item, KINDS, STATUSES};
use crate::plugin::{render, SaveError, SkillsRuntime};
use crate::store::StoreError;
use crate::studio::{Known, Studio, StudioError, MAX_KNOWN};

type ApiError = (StatusCode, Json<Value>);
type ApiResult<T = Json<Value>> = Result<T, ApiError>;

/// State of the admin routes.
#[derive(Clone)]
pub struct SkillsApp {
    runtime: Arc<SkillsRuntime>,
    studio: Arc<Studio>,
}

fn error(status: StatusCode, detail: impl Into<String>) -> ApiError {
    (status, Json(json!({ "detail": detail.into() })))
}

fn invalid(detail: impl Into<String>) -> ApiError {
    error(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

fn store_error(err: StoreError) -> ApiError {
    match err {
        StoreError::NotReady => error(StatusCode::SERVICE_UNAVAILABLE, err.to_string()),
        StoreError::NameTaken { .. } => error(StatusCode::CONFLICT, err.to_string()),
        StoreError::Database(db) => {
            tracing::warn!(error = %db, "skills admin route failed");
            error(StatusCode::INTERNAL_SERVER_ERROR, "Không đọc được dữ liệu kỹ năng.")
        }
    }
}

fn pattern(cell: &'static OnceLock<Regex>, source: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(source).expect("valid route pattern"))
}

fn item_id_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^itm-[a-z0-9]{1,40}$")
}

fn conversation_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^[a-z0-9-]{8,64}$")
}

fn checked_id(item_id: &str) -> ApiResult<()> {
    if item_id_pattern().is_match(item_id) {
        Ok(())
    } else {
        Err(invalid("item_id: must match ^itm-[a-z0-9]{1,40}$"))
    }
}

fn one_of(field: &str, value: &str, allowed: &[&str]) -> ApiResult<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(invalid(format!("{field} must be one of {}", allowed.join(", "))))
    }
}

fn at_most(field: &str, value: &str, most: usize) -> ApiResult<()> {
    if value.chars().count() > most {
        return Err(invalid(format!("{field}: at most {most} characters")));
    }
    Ok(())
}

/// Who acts: the authenticated principal, `admin` when none is known.
fn actor(principal: Option<Extension<Principal>>) -> String {
    principal
        .map(|Extension(p)| p.subject)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "admin".to_string())
}

async fn ready(app: &SkillsApp) -> ApiResult<()> {
    app.runtime.store.require_ready().await.map_err(store_error)
}

async fn found(app: &SkillsApp, item_id: &str) -> ApiResult<Item> {
    checked_id(item_id)?;
    app.runtime
        .store
        .get(item_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Không có mục này."))
}

async fn save(app: &SkillsApp, item: Item, by: &str, reason: &str) -> ApiResult {
    match app.runtime.save_item(item, by, reason).await {
        Ok((saved, checked)) => Ok(Json(
            json!({ "item": saved.shown(), "warnings": checked.warnings }),
        )),
        Err(SaveError::Item(err)) => Err(invalid(err.0)),
        Err(SaveError::Store(err)) => Err(store_error(err)),
    }
}

/// Body of `POST /items` and `POST /check`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemBody {
    kind: String,
    name: String,
    description: String,
    body: String,
    #[serde(default = "active")]
    status: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    meta: Map<String, Value>,
}

fn active() -> String {
    "active".to_string()
}

impl ItemBody {
    fn item(self) -> ApiResult<Item> {
        one_of("kind", &self.kind, &KINDS)?;
        one_of("status", &self.status, &STATUSES)?;
        at_most("name", &self.name, 64)?;
        at_most("description", &self.description, 2000)?;
        at_most("body", &self.body, 100_000)?;
        if self.scopes.len() > 100 {
            return Err(invalid("scopes: at most 100"));
        }
        let mut item = Item::new(
            self.kind,
            self.name.trim(),
            self.description.trim(),
            self.body,
        );
        item.status = self.status;
        item.scopes = self.scopes;
        item.meta = self.meta;
        Ok(item)
    }
}

/// Body of `PATCH /items/:id`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemPatch {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    meta: Option<Map<String, Value>>,
    #[serde(default)]
    reason: String,
}

/// Body of `POST /items/:id/restore`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreBody {
    version: i32,
}

/// Body of `POST /author/chat`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatBody {
    conversation_id: String,
    text: String,
    #[serde(default)]
    channels: Vec<String>,
    #[serde(default)]
    plugins: Vec<String>,
}

/// Query of `GET /items`.
#[derive(Debug, Deserialize)]
struct ListQuery {
    kind: Option<String>,
    item_status: Option<String>,
}

/// Query of `GET /effective`.
#[derive(Debug, Deserialize)]
struct EffectiveQuery {
    channel: Option<String>,
}

async fn list_items(State(app): State<SkillsApp>, Query(query): Query<ListQuery>) -> ApiResult {
    ready(&app).await?;
    if let Some(kind) = &query.kind {
        one_of("kind", kind, &KINDS)?;
    }
    if let Some(status) = &query.item_status {
        one_of("item_status", status, &STATUSES)?;
    }
    let items = app
        .runtime
        .store
        .list(query.kind.as_deref(), query.item_status.as_deref())
        .await
        .map_err(store_error)?;
    let shown: Vec<Value> = items.iter().map(Item::shown).collect();
    Ok(Json(json!({ "total": shown.len(), "items": shown })))
}

async fn create_item(
    State(app): State<SkillsApp>,
    principal: Option<Extension<Principal>>,
    Json(body): Json<ItemBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    ready(&app).await?;
    let item = body.item()?;
    let saved = save(&app, item, &actor(principal), "created").await?;
    Ok((StatusCode::CREATED, saved))
}

async fn get_item(State(app): State<SkillsApp>, Path(item_id): Path<String>) -> ApiResult {
    ready(&app).await?;
    Ok(Json(found(&app, &item_id).await?.shown()))
}

async fn change_item(
    State(app): State<SkillsApp>,
    Path(item_id): Path<String>,
    principal: Option<Extension<Principal>>,
    Json(body): Json<ItemPatch>,
) -> ApiResult {
    ready(&app).await?;
    let mut item = found(&app, &item_id).await?;
    at_most("reason", &body.reason, 300)?;
    if let Some(name) = body.name {
        at_most("name", &name, 64)?;
        item.name = name.trim().to_string();
    }
    if let Some(description) = body.description {
        at_most("description", &description, 2000)?;
        item.description = description.trim().to_string();
    }
    if let Some(text) = body.body {
        at_most("body", &text, 100_000)?;
        item.body = text;
    }
    if let Some(status) = body.status {
        one_of("status", &status, &STATUSES)?;
        item.status = status;
    }
    if let Some(scopes) = body.scopes {
        if scopes.len() > 100 {
            return Err(invalid("scopes: at most 100"));
        }
        item.scopes = scopes;
    }
    if let Some(meta) = body.meta {
        item.meta = meta;
    }
    save(&app, item, &actor(principal), &body.reason).await
}

async fn item_versions(State(app): State<SkillsApp>, Path(item_id): Path<String>) -> ApiResult {
    ready(&app).await?;
    found(&app, &item_id).await?;
    let versions = app
        .runtime
        .store
        .versions(&item_id)
        .await
        .map_err(store_error)?;
    let shown: Vec<Value> = versions.iter().map(|v| v.shown()).collect();
    Ok(Json(json!({ "versions": shown })))
}

async fn restore_item(
    State(app): State<SkillsApp>,
    Path(item_id): Path<String>,
    principal: Option<Extension<Principal>>,
    Json(body): Json<RestoreBody>,
) -> ApiResult {
    ready(&app).await?;
    if body.version < 1 {
        return Err(invalid("version: at least 1"));
    }
    let item = found(&app, &item_id).await?;
    let versions = app
        .runtime
        .store
        .versions(&item_id)
        .await
        .map_err(store_error)?;
    let Some(old) = versions.into_iter().find(|v| v.version == body.version) else {
        return Err(error(StatusCode::NOT_FOUND, "Không có phiên bản này."));
    };
    let snap = &old.snapshot;
    let text = |key: &str, fallback: &str| {
        snap.get(key)
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| fallback.to_string())
    };
    let restored = Item {
        name: text("name", &item.name),
        description: text("description", &item.description),
        body: text("body", &item.body),
        status: text("status", &item.status),
        scopes: snap
            .get("scopes")
            .and_then(Value::as_array)
            .map(|all| {
                all.iter()
                    .map(|s| s.as_str().map_or_else(|| s.to_string(), str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        meta: snap
            .get("meta")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        ..item
    };
    let reason = format!("restored version {}", body.version);
    save(&app, restored, &actor(principal), &reason).await
}

/// Dry run of a save: the cleaned scopes and the warnings, or 422 with the problem.
async fn check_item(State(app): State<SkillsApp>, Json(body): Json<ItemBody>) -> ApiResult {
    ready(&app).await?;
    let item = body.item()?;
    match check(&item) {
        Ok(checked) => Ok(Json(json!({
            "ok": true,
            "scopes": checked.scopes,
            "warnings": checked.warnings,
        }))),
        Err(err) => Err(invalid(err.0)),
    }
}

/// One turn of the chat that helps staff write items; the items it saved come back with it.
async fn author_chat(
    State(app): State<SkillsApp>,
    principal: Option<Extension<Principal>>,
    Json(body): Json<ChatBody>,
) -> ApiResult {
    ready(&app).await?;
    if !conversation_pattern().is_match(&body.conversation_id) {
        return Err(invalid("conversation_id: must match ^[a-z0-9-]{8,64}$"));
    }
    let length = body.text.chars().count();
    if !(1..=8000).contains(&length) {
        return Err(invalid("text: 1-8000 characters"));
    }
    if body.channels.len() > MAX_KNOWN || body.plugins.len() > MAX_KNOWN {
        return Err(invalid(format!("channels, plugins: at most {MAX_KNOWN}")));
    }
    let known = Known {
        channels: body.channels,
        plugins: body.plugins,
    };
    let reply = app
        .studio
        .chat(&body.conversation_id, &body.text, &known, &actor(principal))
        .await
        .map_err(|err| match err {
            StudioError::Model(err) => error(
                StatusCode::BAD_GATEWAY,
                format!("Chưa gọi được model ({}): {}", err.kind, err),
            ),
            StudioError::NotReady(message) => error(StatusCode::SERVICE_UNAVAILABLE, message),
        })?;
    let items: Vec<Value> = reply
        .touched
        .iter()
        .map(|t| json!({ "item": t.item.shown(), "before_version": t.before_version }))
        .collect();
    Ok(Json(json!({
        "reply": reply.text,
        "stop": reply.stop,
        "items": items,
    })))
}

/// What a question on `channel` carries: the items that apply, broad first, and their block.
async fn effective(
    State(app): State<SkillsApp>,
    Query(query): Query<EffectiveQuery>,
) -> ApiResult {
    ready(&app).await?;
    app.runtime.refresh().await.map_err(store_error)?;
    let channel = query.channel.as_deref().filter(|c| !c.is_empty());
    let applying = app.runtime.applicable(channel);
    let items: Vec<Value> = applying
        .iter()
        .map(|(rank, i)| {
            json!({ "id": i.id, "kind": i.kind, "name": i.name, "rank": rank, "scopes": i.scopes })
        })
        .collect();
    Ok(Json(json!({
        "channel": channel,
        "plugin": channel.and_then(|c| app.runtime.plugin_of(c)),
        "items": items,
        "text": render(&applying, app.runtime.index_chars, app.runtime.context_chars),
    })))
}

/// The admin router of the plugin.
pub fn skills_routes(runtime: Arc<SkillsRuntime>, studio: Arc<Studio>) -> Router {
    Router::new()
        .route("/items", get(list_items).post(create_item))
        .route("/items/:item_id", get(get_item).patch(change_item))
        .route("/items/:item_id/versions", get(item_versions))
        .route("/items/:item_id/restore", post(restore_item))
        .route("/check", post(check_item))
        .route("/author/chat", post(author_chat))
        .route("/effective", get(effective))
        .with_state(SkillsApp { runtime, studio })
}
