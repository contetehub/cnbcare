//! The admin routes of the skills plugin, under `/v1/plugins/skills`: list, create, change, the
//! versions of an item and going back to one, a dry-run check, the authoring chat, a preview of
//! what a channel/role/peer gets, per-contact personas, role policies, and reply drafts. Every
//! route answers 503 while the plugin's tables are missing.

use std::sync::{Arc, OnceLock};

use agent_proto::{valid_channel_name, OutboundMessage, Principal};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use core_context::{scan_for_threats, ThreatScope};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::check::check;
use crate::models::{Item, KINDS, STATUSES};
use crate::persona_store::{ContactPersona, ContactPersonaPatch, PersonaDraft, RolePolicy};
use crate::plugin::{render, SaveError, SkillsRuntime};
use crate::scope::{valid_peer_key, valid_role_name};
use crate::store::StoreError;
use crate::studio::{Known, Studio, StudioError, MAX_KNOWN};

const PERSONA_MODES: [&str; 4] = ["auto", "manual", "default", "off"];
const PERSONA_AUTONOMY_MODES: [&str; 4] = ["inherit", "auto", "draft_sensitive", "draft_all"];
const PERSONA_MEMORY_MODES: [&str; 5] = ["inherit", "full", "kb_only", "social_only", "none"];
const POLICY_AUTONOMY_MODES: [&str; 3] = ["auto", "draft_sensitive", "draft_all"];
const POLICY_MEMORY_MODES: [&str; 4] = ["full", "kb_only", "social_only", "none"];
const DRAFT_STATUSES: [&str; 3] = ["pending", "approved", "dismissed"];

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

fn check_threats(field: &str, text: &str) -> ApiResult<()> {
    let findings = scan_for_threats(text, ThreatScope::Strict);
    if !findings.is_empty() {
        return Err(invalid(format!(
            "{field} looks like an instruction injection ({}): write what to do plainly",
            findings.join(", ")
        )));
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
    group_role: Option<String>,
    user_id: Option<String>,
    conversation_id: Option<String>,
}

/// Query of `GET /personas`.
#[derive(Debug, Deserialize)]
struct PersonasQuery {
    channel: Option<String>,
    group_role: Option<String>,
    q: Option<String>,
}

/// Body of `POST /personas/clone`.
#[derive(Debug, Default, Deserialize)]
struct CloneBody {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    peer_id: Option<String>,
    #[serde(default)]
    force: Option<bool>,
}

/// Body of `PUT /policies/:group_role`.
#[derive(Debug, Default, Deserialize)]
struct PolicyBody {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    default_persona: Option<String>,
    #[serde(default)]
    memory_access: Option<String>,
    #[serde(default)]
    allow_agent_memory: Option<bool>,
    #[serde(default)]
    allow_user_memory: Option<bool>,
    #[serde(default)]
    allow_kb: Option<bool>,
    #[serde(default)]
    kb_doc_prefixes: Option<Vec<String>>,
    #[serde(default)]
    allow_scenarios: Option<bool>,
    #[serde(default)]
    autonomy: Option<String>,
    #[serde(default)]
    sensitive_keywords: Option<Vec<String>>,
}

/// Query of `GET /drafts`.
#[derive(Debug, Deserialize)]
struct DraftsQuery {
    status: Option<String>,
    limit: Option<i64>,
}

/// Body of `POST /drafts/:draft_id/approve`.
#[derive(Debug, Default, Deserialize)]
struct ApproveDraftBody {
    #[serde(default)]
    text: Option<String>,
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

/// What a question on `channel` carries: the items that apply across all 5 scope ranks,
/// the resolved contact persona, the memory/autonomy policy decision, and their rendered block.
async fn effective(
    State(app): State<SkillsApp>,
    Query(query): Query<EffectiveQuery>,
) -> ApiResult {
    ready(&app).await?;
    let _ = app.runtime.refresh().await.map_err(store_error)?;
    let channel = query
        .channel
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let group_role_override = query
        .group_role
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());
    let user_id = query
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty());
    let conversation_id = query
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let (applying, group_role, contact_persona, policy, peer_id) = app
        .runtime
        .preview_effective(channel, group_role_override, user_id, conversation_id);
    let items: Vec<Value> = applying
        .iter()
        .map(|(rank, i)| {
            json!({ "id": i.id, "kind": i.kind, "name": i.name, "rank": rank, "scopes": i.scopes })
        })
        .collect();
    Ok(Json(json!({
        "channel": channel,
        "plugin": channel.and_then(|c| app.runtime.plugin_of(c)),
        "group_role": group_role,
        "peer_id": peer_id,
        "policy": policy,
        "contact_persona": contact_persona.map(|p| p.shown()),
        "items": items,
        "text": render(&applying, app.runtime.index_chars, app.runtime.context_chars),
    })))
}

async fn list_personas(
    State(app): State<SkillsApp>,
    Query(query): Query<PersonasQuery>,
) -> ApiResult {
    ready(&app).await?;
    let channel = query
        .channel
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let group_role = query
        .group_role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let q = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let personas = app
        .runtime
        .persona_store
        .list_personas(channel, group_role, q)
        .await
        .map_err(store_error)?;
    let shown: Vec<Value> = personas.iter().map(ContactPersona::shown).collect();
    Ok(Json(json!({ "total": shown.len(), "personas": shown })))
}

async fn put_persona(
    State(app): State<SkillsApp>,
    Path((channel, peer_id)): Path<(String, String)>,
    Json(patch): Json<ContactPersonaPatch>,
) -> ApiResult {
    ready(&app).await?;
    if !valid_channel_name(&channel) {
        return Err(invalid(format!(
            "channel: {channel:?} is not a valid channel name"
        )));
    }
    if !valid_peer_key(&peer_id) {
        return Err(invalid(format!(
            "peer_id: {peer_id:?} is not a valid peer key"
        )));
    }
    if let Some(ref role) = patch.group_role {
        if !valid_role_name(role) {
            return Err(invalid(format!(
                "group_role: {role:?} is not a valid role name"
            )));
        }
    }
    if let Some(ref mode) = patch.persona_mode {
        one_of("persona_mode", mode, &PERSONA_MODES)?;
    }
    if let Some(ref autonomy) = patch.autonomy {
        one_of("autonomy", autonomy, &PERSONA_AUTONOMY_MODES)?;
    }
    if let Some(ref memory_access) = patch.memory_access {
        one_of("memory_access", memory_access, &PERSONA_MEMORY_MODES)?;
    }
    if let Some(ref summary) = patch.persona_summary {
        at_most("persona_summary", summary, 6_000)?;
        check_threats("persona_summary", summary)?;
    }
    if let Some(ref self_pronoun) = patch.self_pronoun {
        at_most("self_pronoun", self_pronoun, 64)?;
    }
    if let Some(ref peer_pronoun) = patch.peer_pronoun {
        at_most("peer_pronoun", peer_pronoun, 64)?;
    }
    if let Some(ref display_name) = patch.display_name {
        at_most("display_name", display_name, 200)?;
    }
    let saved = app
        .runtime
        .persona_store
        .upsert_persona_patch(&channel, &peer_id, &patch)
        .await
        .map_err(store_error)?;
    let _ = app.runtime.refresh().await.map_err(store_error)?;
    Ok(Json(json!({ "persona": saved.shown() })))
}

async fn delete_persona(
    State(app): State<SkillsApp>,
    Path((channel, peer_id)): Path<(String, String)>,
) -> ApiResult {
    ready(&app).await?;
    if !valid_channel_name(&channel) {
        return Err(invalid(format!(
            "channel: {channel:?} is not a valid channel name"
        )));
    }
    if !valid_peer_key(&peer_id) {
        return Err(invalid(format!(
            "peer_id: {peer_id:?} is not a valid peer key"
        )));
    }
    let deleted = app
        .runtime
        .persona_store
        .delete_persona(&channel, &peer_id)
        .await
        .map_err(store_error)?;
    let _ = app.runtime.refresh().await.map_err(store_error)?;
    Ok(Json(json!({ "deleted": deleted })))
}

async fn clone_personas(
    State(app): State<SkillsApp>,
    body: Option<Json<CloneBody>>,
) -> ApiResult {
    ready(&app).await?;
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let ch = body
        .channel
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let pid = body
        .peer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (ch, pid) {
        (Some(ch), Some(pid)) => {
            if !valid_channel_name(ch) {
                return Err(invalid(format!(
                    "channel: {ch:?} is not a valid channel name"
                )));
            }
            if !valid_peer_key(pid) {
                return Err(invalid(format!(
                    "peer_id: {pid:?} is not a valid peer key"
                )));
            }
            let persona = app
                .runtime
                .cloner
                .clone_one(ch, pid, body.force.unwrap_or(false))
                .await
                .map_err(|err| {
                    tracing::warn!(error = %err, channel = ch, peer_id = pid, "clone_one failed");
                    error(
                        StatusCode::BAD_GATEWAY,
                        format!("Không học lại được giọng điệu cho {pid}: {err}"),
                    )
                })?;
            let _ = app.runtime.refresh().await.map_err(store_error)?;
            let cloned = usize::from(persona.is_some());
            Ok(Json(json!({
                "cloned": cloned,
                "persona": persona.map(|p| p.shown()),
            })))
        }
        (Some(_), None) | (None, Some(_)) => Err(invalid(
            "channel and peer_id must either both be provided or both be omitted",
        )),
        (None, None) => {
            let cloned = app
                .runtime
                .cloner
                .clone_dirty_batch(10)
                .await
                .map_err(|err| {
                    tracing::warn!(error = %err, "clone_dirty_batch failed");
                    error(
                        StatusCode::BAD_GATEWAY,
                        format!("Không chạy được học giọng tự động: {err}"),
                    )
                })?;
            let _ = app.runtime.refresh().await.map_err(store_error)?;
            Ok(Json(json!({ "cloned": cloned })))
        }
    }
}

async fn list_policies(State(app): State<SkillsApp>) -> ApiResult {
    ready(&app).await?;
    let policies = app
        .runtime
        .persona_store
        .list_policies()
        .await
        .map_err(store_error)?;
    let shown: Vec<Value> = policies.iter().map(RolePolicy::shown).collect();
    Ok(Json(json!({ "policies": shown })))
}

async fn put_policy(
    State(app): State<SkillsApp>,
    Path(group_role): Path<String>,
    Json(body): Json<PolicyBody>,
) -> ApiResult {
    ready(&app).await?;
    if !valid_role_name(&group_role) {
        return Err(invalid(format!(
            "group_role: {group_role:?} is not a valid role name"
        )));
    }
    let existing = app
        .runtime
        .persona_store
        .list_policies()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|p| p.group_role == group_role);
    let mut policy = match existing {
        Some(mut current) => {
            if let Some(label) = body.label {
                current.label = label;
            }
            if let Some(default_persona) = body.default_persona {
                current.default_persona = default_persona;
            }
            if let Some(memory_access) = body.memory_access {
                current.memory_access = memory_access;
            }
            if let Some(allow_agent_memory) = body.allow_agent_memory {
                current.allow_agent_memory = allow_agent_memory;
            }
            if let Some(allow_user_memory) = body.allow_user_memory {
                current.allow_user_memory = allow_user_memory;
            }
            if let Some(allow_kb) = body.allow_kb {
                current.allow_kb = allow_kb;
            }
            if let Some(kb_doc_prefixes) = body.kb_doc_prefixes {
                current.kb_doc_prefixes = kb_doc_prefixes;
            }
            if let Some(allow_scenarios) = body.allow_scenarios {
                current.allow_scenarios = allow_scenarios;
            }
            if let Some(autonomy) = body.autonomy {
                current.autonomy = autonomy;
            }
            if let Some(sensitive_keywords) = body.sensitive_keywords {
                current.sensitive_keywords = sensitive_keywords;
            }
            current
        }
        None => RolePolicy {
            group_role: group_role.clone(),
            label: body.label.unwrap_or_else(|| group_role.clone()),
            default_persona: body.default_persona.unwrap_or_default(),
            memory_access: body.memory_access.unwrap_or_else(|| "kb_only".to_string()),
            allow_agent_memory: body.allow_agent_memory.unwrap_or(false),
            allow_user_memory: body.allow_user_memory.unwrap_or(true),
            allow_kb: body.allow_kb.unwrap_or(true),
            kb_doc_prefixes: body.kb_doc_prefixes.unwrap_or_default(),
            allow_scenarios: body.allow_scenarios.unwrap_or(false),
            autonomy: body
                .autonomy
                .unwrap_or_else(|| "draft_sensitive".to_string()),
            sensitive_keywords: body.sensitive_keywords.unwrap_or_default(),
            updated_at: None,
        },
    };
    policy.label = policy.label.trim().to_string();
    at_most("label", &policy.label, 100)?;
    at_most("default_persona", &policy.default_persona, 6_000)?;
    check_threats("default_persona", &policy.default_persona)?;
    one_of("memory_access", &policy.memory_access, &POLICY_MEMORY_MODES)?;
    one_of("autonomy", &policy.autonomy, &POLICY_AUTONOMY_MODES)?;
    if policy.kb_doc_prefixes.len() > 100 {
        return Err(invalid("kb_doc_prefixes: at most 100"));
    }
    if policy.sensitive_keywords.len() > 200 {
        return Err(invalid("sensitive_keywords: at most 200"));
    }
    let saved = app
        .runtime
        .persona_store
        .save_policy(&policy)
        .await
        .map_err(store_error)?;
    let _ = app.runtime.refresh().await.map_err(store_error)?;
    Ok(Json(json!({ "policy": saved.shown() })))
}

async fn list_drafts(
    State(app): State<SkillsApp>,
    Query(query): Query<DraftsQuery>,
) -> ApiResult {
    ready(&app).await?;
    let status = match query.status.as_deref().map(str::trim) {
        None => Some("pending"),
        Some("") => None,
        Some(s) if s.eq_ignore_ascii_case("all") => None,
        Some(s) => {
            one_of("status", s, &DRAFT_STATUSES)?;
            Some(s)
        }
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let drafts = app
        .runtime
        .persona_store
        .list_drafts(status, limit)
        .await
        .map_err(store_error)?;
    let shown: Vec<Value> = drafts.iter().map(PersonaDraft::shown).collect();
    Ok(Json(json!({ "total": shown.len(), "drafts": shown })))
}

async fn approve_draft(
    State(app): State<SkillsApp>,
    Path(draft_id): Path<String>,
    body: Option<Json<ApproveDraftBody>>,
) -> ApiResult {
    ready(&app).await?;
    if draft_id.trim().is_empty() || draft_id.chars().count() > 80 {
        return Err(invalid("draft_id: invalid"));
    }
    let Some(draft) = app
        .runtime
        .persona_store
        .get_draft(&draft_id)
        .await
        .map_err(store_error)?
    else {
        return Err(error(StatusCode::NOT_FOUND, "Không có bản nháp này."));
    };
    if draft.status != "pending" {
        return Err(draft_taken());
    }
    let override_text = body
        .and_then(|Json(b)| b.text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let final_text = override_text.unwrap_or_else(|| draft.draft_reply.trim().to_string());
    if final_text.is_empty() {
        return Err(invalid("text: cannot be empty"));
    }
    at_most("text", &final_text, 20_000)?;

    // Claim before sending: of several approvals at once, only one gets the draft back.
    let Some(claimed) = app
        .runtime
        .persona_store
        .resolve_draft(&draft_id, "approved", Some(&final_text))
        .await
        .map_err(store_error)?
    else {
        return Err(draft_taken());
    };
    let shown = claimed.shown();
    let channel = claimed.channel.clone();

    // A task of its own: a browser that disconnects must not leave a claimed draft unsent.
    let runtime = Arc::clone(&app.runtime);
    let sent = tokio::spawn(async move {
        let outbound = OutboundMessage {
            conversation_id: claimed.conversation_id,
            text: final_text,
            user_id: (!claimed.user_id.is_empty()).then_some(claimed.user_id),
            reply_to: claimed.reply_to,
            part: 1,
            parts: 1,
            metadata: claimed.metadata,
        };
        let Err(err) = runtime
            .channels()
            .send_outbound(&claimed.channel, outbound)
            .await
        else {
            return Ok(());
        };
        tracing::warn!(
            error = %err,
            draft_id = %claimed.id,
            channel = %claimed.channel,
            "failed to deliver approved draft"
        );
        if let Err(reopen) = runtime.persona_store.reopen_draft(&claimed.id).await {
            tracing::error!(error = %reopen, draft_id = %claimed.id, "failed to reopen unsent draft");
            return Err(format!("{err} (bản nháp chưa trở lại trạng thái chờ duyệt được)"));
        }
        Err(err.to_string())
    })
    .await
    .unwrap_or_else(|join| Err(join.to_string()));

    match sent {
        Ok(()) => Ok(Json(json!({ "draft": shown }))),
        Err(err) => Err(error(
            StatusCode::BAD_GATEWAY,
            format!("Không gửi được phản hồi qua kênh {channel}: {err}"),
        )),
    }
}

fn draft_taken() -> ApiError {
    error(
        StatusCode::CONFLICT,
        "Bản nháp đã được duyệt hoặc bỏ qua trước đó, tải lại danh sách.",
    )
}

async fn dismiss_draft(
    State(app): State<SkillsApp>,
    Path(draft_id): Path<String>,
) -> ApiResult {
    ready(&app).await?;
    if draft_id.trim().is_empty() || draft_id.chars().count() > 80 {
        return Err(invalid("draft_id: invalid"));
    }
    let Some(resolved) = app
        .runtime
        .persona_store
        .resolve_draft(&draft_id, "dismissed", None)
        .await
        .map_err(store_error)?
    else {
        let exists = app
            .runtime
            .persona_store
            .get_draft(&draft_id)
            .await
            .map_err(store_error)?
            .is_some();
        return Err(if exists {
            draft_taken()
        } else {
            error(StatusCode::NOT_FOUND, "Không có bản nháp này.")
        });
    };
    Ok(Json(json!({ "draft": resolved.shown() })))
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
        .route("/personas", get(list_personas))
        .route("/personas/clone", post(clone_personas))
        .route(
            "/personas/:channel/:peer_id",
            put(put_persona).delete(delete_persona),
        )
        .route("/policies", get(list_policies))
        .route("/policies/:group_role", put(put_policy))
        .route("/drafts", get(list_drafts))
        .route("/drafts/:draft_id/approve", post(approve_draft))
        .route("/drafts/:draft_id/dismiss", post(dismiss_draft))
        .with_state(SkillsApp { runtime, studio })
}
