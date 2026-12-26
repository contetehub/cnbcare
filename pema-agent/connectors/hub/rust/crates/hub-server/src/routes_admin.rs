use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use hub_proto::{
    account_key, channel_name, AdminUiManifest, ConnectorKind, HubError, HubProvider,
    OutboxRecord, OutboxStatus,
};
use hub_store::StoredAccount;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::require_admin_middleware;
use crate::error::AdminApiError;
use crate::state::{short_account_id, AppState};
use crate::workers::unregister_channel;

const MAX_CONTACT_IDS: usize = 60;
const DEFAULT_OUTBOX_LIMIT: i64 = 50;
const MAX_OUTBOX_LIMIT: i64 = 200;

#[derive(Clone)]
struct AdminRouteState {
    app: AppState,
    connector: ConnectorKind,
}

/// Khớp 100% `Account` trong `connectors/hub/ui/src/types.ts`.
#[derive(Debug, Serialize)]
struct AdminAccount {
    id: String,
    page_id: String,
    label: String,
    channel: String,
    builtin: bool,
    enabled: bool,
    running: bool,
    has_credentials: bool,
    warning: Option<String>,
}

/// Khớp 100% `OutboxItem` trong `connectors/hub/ui/src/types.ts`.
#[derive(Debug, Serialize)]
struct AdminOutboxItem {
    id: String,
    account_id: String,
    conversation_id: String,
    user_name: Option<String>,
    text: String,
    status: &'static str,
    attempts: i32,
    last_error: Option<String>,
    created_at: String,
    next_attempt_at: Option<String>,
    sent_at: Option<String>,
}

pub fn admin_ui_router(app: AppState, connector: ConnectorKind) -> Router {
    let state = AdminRouteState {
        app: app.clone(),
        connector,
    };
    Router::new()
        .route("/v1/admin/ui", get(handle_admin_ui))
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            app.admin_auth,
            require_admin_middleware,
        ))
}

pub fn admin_plugin_router(app: AppState, connector: ConnectorKind) -> Router {
    let state = AdminRouteState {
        app: app.clone(),
        connector,
    };
    let mut router = Router::new()
        .route("/accounts", get(list_accounts).post(create_account))
        .route(
            "/accounts/:id",
            patch(update_account).delete(delete_account),
        )
        .route("/accounts/:id/token", put(set_account_token))
        .route("/contacts/names", get(get_contact_names))
        .route("/outbox", get(list_outbox));

    if connector == ConnectorKind::Pancake {
        router = router.route("/sandbox/inbound", post(sandbox_inbound));
    }

    router
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            app.admin_auth,
            require_admin_middleware,
        ))
}

async fn handle_admin_ui(State(state): State<AdminRouteState>) -> Json<AdminUiManifest> {
    Json(AdminUiManifest::for_connector(state.connector))
}

fn to_admin_account(state: &AdminRouteState, acc: &StoredAccount) -> AdminAccount {
    let view = acc.view();
    let builtin = acc.is_sandbox();
    let has_credentials = builtin || acc.token.as_deref().is_some_and(|t| !t.is_empty());

    let mut warning = if !builtin && !has_credentials {
        Some("Chưa nhập token truy cập.".to_string())
    } else if !builtin && view.expired {
        Some("Token đã hết hạn, vui lòng cập nhật lại.".to_string())
    } else {
        None
    };

    if warning.is_none() && acc.connector == ConnectorKind::Tiktok {
        if let Err(err) = state.app.tiktok.check_account_ready(acc) {
            warning = Some(err.message);
        }
    }

    let running = acc.enabled && (builtin || (has_credentials && !view.expired));

    AdminAccount {
        id: short_account_id(acc),
        page_id: acc.id.clone(),
        label: view.name,
        channel: acc.account_key.clone(),
        builtin,
        enabled: acc.enabled,
        running,
        has_credentials,
        warning,
    }
}

async fn list_accounts(
    State(state): State<AdminRouteState>,
) -> Result<Json<Vec<AdminAccount>>, AdminApiError> {
    let accounts = state.app.store.list_accounts(Some(state.connector)).await?;
    let rows = accounts
        .iter()
        .map(|acc| to_admin_account(&state, acc))
        .collect();
    Ok(Json(rows))
}

#[derive(Debug, Deserialize)]
struct CreateAccountBody {
    page_id: String,
    label: String,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
}

async fn create_account(
    State(state): State<AdminRouteState>,
    Json(body): Json<CreateAccountBody>,
) -> Result<Json<AdminAccount>, AdminApiError> {
    let page_id = body.page_id.trim();
    let label = body.label.trim();
    let access_token = body.access_token.trim();
    if page_id.is_empty() {
        return Err(AdminApiError(HubError::invalid("Thiếu mã trang (page_id).")));
    }
    if label.is_empty() {
        return Err(AdminApiError(HubError::invalid("Thiếu tên hiển thị (label).")));
    }
    if access_token.is_empty() {
        return Err(AdminApiError(HubError::invalid("Thiếu access_token.")));
    }

    let provider = match state.connector {
        ConnectorKind::Pancake => HubProvider::Pancake,
        ConnectorKind::Tiktok => HubProvider::Tiktok,
    };
    let key = account_key(provider, page_id);
    let ch = channel_name(state.connector, page_id);
    let refresh = body
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let acc = StoredAccount {
        account_key: key.clone(),
        provider,
        id: page_id.to_string(),
        connector: state.connector,
        channel_name: ch,
        name: label.to_string(),
        alias: None,
        token: Some(access_token.to_string()),
        refresh,
        expires_at: None,
        enabled: true,
        require_role: true,
        connected_at: hub_proto::now_ms(),
        meta: json!({}),
    };

    state.app.store.upsert_account(&acc).await?;
    state.app.registrar_notify.notify_one();

    let saved = state.app.store.get_account(&key).await?.unwrap_or(acc);
    Ok(Json(to_admin_account(&state, &saved)))
}

#[derive(Debug, Deserialize)]
struct UpdateAccountBody {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn update_account(
    State(state): State<AdminRouteState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateAccountBody>,
) -> Result<Json<AdminAccount>, AdminApiError> {
    let acc = state
        .app
        .resolve_account(state.connector, &id)
        .await?
        .ok_or_else(|| AdminApiError(HubError::not_found("Không tìm thấy trang.")))?;

    let updated = state
        .app
        .store
        .set_account_enabled(&acc.account_key, body.label.as_deref(), body.enabled)
        .await?
        .ok_or_else(|| AdminApiError(HubError::not_found("Không tìm thấy trang.")))?;

    if body.enabled == Some(false) {
        unregister_channel(&state.app, state.connector, &updated.channel_name).await;
    } else {
        state.app.registrar_notify.notify_one();
    }

    Ok(Json(to_admin_account(&state, &updated)))
}

async fn delete_account(
    State(state): State<AdminRouteState>,
    Path(id): Path<String>,
) -> Result<StatusCode, AdminApiError> {
    let acc = state
        .app
        .resolve_account(state.connector, &id)
        .await?
        .ok_or_else(|| AdminApiError(HubError::not_found("Không tìm thấy trang.")))?;

    if acc.is_sandbox() {
        return Err(AdminApiError(HubError::refused(
            "Không thể xóa trang giả lập có sẵn.",
        )));
    }

    let deleted = state.app.store.delete_account(&acc.account_key).await?;
    if !deleted {
        return Err(AdminApiError(HubError::not_found("Không tìm thấy trang.")));
    }

    unregister_channel(&state.app, state.connector, &acc.channel_name).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct SetTokenBody {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<i64>,
}

async fn set_account_token(
    State(state): State<AdminRouteState>,
    Path(id): Path<String>,
    Json(body): Json<SetTokenBody>,
) -> Result<Json<AdminAccount>, AdminApiError> {
    let acc = state
        .app
        .resolve_account(state.connector, &id)
        .await?
        .ok_or_else(|| AdminApiError(HubError::not_found("Không tìm thấy trang.")))?;

    if acc.is_sandbox() {
        return Err(AdminApiError(HubError::refused(
            "Trang giả lập không sử dụng token.",
        )));
    }

    let token = body.access_token.trim();
    if token.is_empty() {
        return Err(AdminApiError(HubError::invalid("Thiếu access_token.")));
    }
    let refresh = body
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let updated = state
        .app
        .store
        .set_account_tokens(&acc.account_key, token, refresh, body.expires_at)
        .await?
        .ok_or_else(|| AdminApiError(HubError::not_found("Không tìm thấy trang.")))?;

    state.app.registrar_notify.notify_one();
    Ok(Json(to_admin_account(&state, &updated)))
}

#[derive(Debug, Deserialize)]
struct ContactNamesQuery {
    #[serde(default)]
    account_id: String,
    #[serde(default)]
    ids: String,
}

async fn get_contact_names(
    State(state): State<AdminRouteState>,
    Query(query): Query<ContactNamesQuery>,
) -> Result<Json<BTreeMap<String, String>>, AdminApiError> {
    let ids: Vec<String> = query
        .ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(MAX_CONTACT_IDS)
        .map(str::to_string)
        .collect();
    if ids.is_empty() || query.account_id.trim().is_empty() {
        return Ok(Json(BTreeMap::new()));
    }

    let Some(acc) = state
        .app
        .resolve_account(state.connector, &query.account_id)
        .await?
    else {
        return Ok(Json(BTreeMap::new()));
    };

    let names = state.app.store.contact_names(&acc.account_key, &ids).await?;
    Ok(Json(names))
}

#[derive(Debug, Deserialize)]
struct OutboxQuery {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

async fn list_outbox(
    State(state): State<AdminRouteState>,
    Query(query): Query<OutboxQuery>,
) -> Result<Json<Vec<AdminOutboxItem>>, AdminApiError> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_OUTBOX_LIMIT)
        .clamp(1, MAX_OUTBOX_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);

    let accounts = state.app.store.list_accounts(Some(state.connector)).await?;
    let short_by_key: HashMap<String, String> = accounts
        .iter()
        .map(|acc| (acc.account_key.clone(), short_account_id(acc)))
        .collect();

    let account_key_filter = match query
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let Some(acc) = state.app.resolve_account(state.connector, raw).await? else {
                return Ok(Json(Vec::new()));
            };
            Some(acc.account_key)
        }
        None => None,
    };

    let raw_rows = fetch_outbox_rows(
        &state,
        account_key_filter.as_deref(),
        query.status.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        limit,
        offset,
    )
    .await?;

    let mut records = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        if let Ok(rec) = serde_json::from_value::<OutboxRecord>(raw) {
            records.push(rec);
        }
    }

    // Lấy tên hiển thị người nhận theo từng tài khoản để UI hiện thay vì chỉ conversation_id.
    let mut ids_by_account: HashMap<String, Vec<String>> = HashMap::new();
    for rec in &records {
        let entry = ids_by_account.entry(rec.account_key.clone()).or_default();
        if !entry.contains(&rec.conversation_id) {
            entry.push(rec.conversation_id.clone());
        }
        if let Some(uid) = rec.user_id.as_ref() {
            if !entry.contains(uid) {
                entry.push(uid.clone());
            }
        }
    }

    let mut names_by_account: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    for (acc_key, ids) in ids_by_account {
        if let Ok(map) = state.app.store.contact_names(&acc_key, &ids).await {
            names_by_account.insert(acc_key, map);
        }
    }

    let items = records
        .into_iter()
        .map(|rec| {
            let names = names_by_account.get(&rec.account_key);
            let user_name = rec
                .user_id
                .as_deref()
                .and_then(|uid| names.and_then(|m| m.get(uid)))
                .or_else(|| names.and_then(|m| m.get(&rec.conversation_id)))
                .cloned()
                .or_else(|| rec.metadata.get("sender_name").cloned());

            let account_id = short_by_key
                .get(&rec.account_key)
                .cloned()
                .unwrap_or_else(|| rec.account_key.clone());

            let ui_status = match rec.status {
                OutboxStatus::Queued | OutboxStatus::Sending => "pending",
                OutboxStatus::Sent => "sent",
                OutboxStatus::Failed | OutboxStatus::Unknown => "failed",
            };
            let created_iso = ms_to_iso(rec.created_at);
            let sent_at = (ui_status == "sent").then(|| created_iso.clone());

            AdminOutboxItem {
                id: rec.id.to_string(),
                account_id,
                conversation_id: rec.conversation_id,
                user_name,
                text: rec.text.unwrap_or_default(),
                status: ui_status,
                attempts: rec.attempts,
                last_error: rec.error,
                created_at: created_iso,
                next_attempt_at: None,
                sent_at,
            }
        })
        .collect();

    Ok(Json(items))
}

async fn fetch_outbox_rows(
    state: &AdminRouteState,
    account_key: Option<&str>,
    ui_status: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>, AdminApiError> {
    let statuses: Option<&[&str]> = match ui_status {
        None => None,
        Some("pending") => Some(&["queued", "sending"]),
        Some("failed") => Some(&["failed", "unknown"]),
        Some("sent") => Some(&["sent"]),
        Some(other) => {
            let rows = state
                .app
                .store
                .list_outbox(Some(state.connector), account_key, Some(other), limit, offset)
                .await?;
            return Ok(rows);
        }
    };

    let Some(group) = statuses else {
        let rows = state
            .app
            .store
            .list_outbox(Some(state.connector), account_key, None, limit, offset)
            .await?;
        return Ok(rows);
    };

    if group.len() == 1 {
        let rows = state
            .app
            .store
            .list_outbox(
                Some(state.connector),
                account_key,
                Some(group[0]),
                limit,
                offset,
            )
            .await?;
        return Ok(rows);
    }

    let fetch_each = limit.saturating_add(offset);
    let mut merged = Vec::new();
    for st in group {
        let part = state
            .app
            .store
            .list_outbox(Some(state.connector), account_key, Some(st), fetch_each, 0)
            .await?;
        merged.extend(part);
    }
    merged.sort_by(|a, b| {
        let aid = a.get("id").and_then(Value::as_i64).unwrap_or(0);
        let bid = b.get("id").and_then(Value::as_i64).unwrap_or(0);
        bid.cmp(&aid)
    });
    let start = usize::try_from(offset).unwrap_or(0);
    let take = usize::try_from(limit).unwrap_or(0);
    Ok(merged.into_iter().skip(start).take(take).collect())
}

#[derive(Debug, Deserialize)]
struct SandboxInboundBody {
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default, alias = "customer_id")]
    user_id: String,
    #[serde(default, alias = "customer_name")]
    user_name: String,
    text: String,
    #[serde(default)]
    images: Vec<String>,
}

async fn sandbox_inbound(
    State(state): State<AdminRouteState>,
    Json(body): Json<SandboxInboundBody>,
) -> Result<Json<Value>, AdminApiError> {
    if state.connector != ConnectorKind::Pancake {
        return Err(AdminApiError(HubError::not_found(
            "Chỉ kênh Pancake mới có chế độ giả lập.",
        )));
    }
    let text = body.text.trim();
    if text.is_empty() && body.images.is_empty() {
        return Err(AdminApiError(HubError::invalid("Thiếu nội dung tin giả lập.")));
    }

    let customer_id = if body.user_id.trim().is_empty() {
        "sandbox-khach-1".to_string()
    } else {
        body.user_id.trim().to_string()
    };
    let customer_name = if body.user_name.trim().is_empty() {
        "Khách thử".to_string()
    } else {
        body.user_name.trim().to_string()
    };
    let thread_id = body
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| customer_id.clone());

    let req = hub_pancake::SandboxInboundReq {
        thread_id: Some(thread_id),
        customer_name: Some(customer_name),
        customer_id: Some(customer_id),
        text: text.to_string(),
        images: body.images,
    };

    let resp = state.app.pancake.simulate_inbound(&req).await?;
    Ok(Json(json!({
        "ok": resp.ok,
        "account_key": resp.account_key,
        "thread_id": resp.thread_id,
        "message_id": resp.message_id,
        "queued": resp.queued,
    })))
}

fn ms_to_iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string())
}
