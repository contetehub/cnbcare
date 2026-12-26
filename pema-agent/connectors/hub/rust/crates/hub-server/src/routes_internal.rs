use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::extract::{OriginalUri, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_pancake::SandboxInboundReq;
use hub_proto::{
    parse_account_key, ConnectorKind, HubError, HubProvider, OutboxRecord, PemaHubAccount,
    PemaHubConfig, PhotoQuery, PushPhotoReq,
};
use hub_store::ProviderConfig;
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::warn;

use crate::auth::verify_internal_sig;
use crate::error::InternalApiError;
use crate::state::AppState;
use crate::workers::unregister_channel;

const DEFAULT_VTTECH_SANDBOX_NAME: &str = "Nguyễn Thu Hà";
const DEFAULT_VTTECH_SANDBOX_TEXT: &str =
    "Em tên Nguyễn Thu Hà, sđt 0912 345 678, muốn đặt lịch khám da mụn chiều mai ạ.";
const FB_GRAPH_ME_URL: &str = "https://graph.facebook.com/v21.0/me?fields=id,name";

pub fn internal_router(state: AppState) -> Router {
    Router::new()
        .route("/state", get(handle_state))
        .route("/rpc", post(handle_rpc))
        .route("/photo", get(handle_photo))
        .route("/push-photo", post(handle_push_photo))
        .with_state(state)
}

fn check_internal_sig(
    state: &AppState,
    method: &Method,
    uri: &OriginalUri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), InternalApiError> {
    if !verify_internal_sig(&state.config.internal_key, method, uri, headers, body) {
        return Err(InternalApiError::unauthorized());
    }
    Ok(())
}

async fn handle_state(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Result<Json<Value>, InternalApiError> {
    check_internal_sig(&state, &method, &uri, &headers, &[])?;

    let raw_configs = state.store.list_configs().await?;
    let raw_accounts = state.store.list_accounts(None).await?;

    let configs: Vec<PemaHubConfig> = raw_configs
        .into_iter()
        .map(|cfg| PemaHubConfig {
            p: cfg.provider,
            id: cfg.id,
            origin: cfg.origin,
            auth_url: cfg.auth_url,
            verified: cfg.secret.is_some(),
        })
        .collect();

    let accounts: Vec<PemaHubAccount> = raw_accounts.iter().map(|acc| acc.view()).collect();

    Ok(Json(json!({
        "reachable": true,
        "setup": true,
        "unlocked": true,
        "accountsCount": accounts.len(),
        "accounts": accounts,
        "configs": configs,
        "publicUrl": state.config.public_url,
    })))
}

async fn handle_rpc(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, InternalApiError> {
    check_internal_sig(&state, &method, &uri, &headers, &body)?;

    let params: Value = serde_json::from_slice(&body)
        .map_err(|err| InternalApiError(HubError::invalid(format!("JSON RPC không hợp lệ: {err}"))))?;

    let rpc_method = params
        .get("op")
        .or_else(|| params.get("method"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| InternalApiError(HubError::invalid("Thiếu tên lệnh RPC (op/method).")))?;

    match rpc_method {
        "configure" => return handle_rpc_configure(&state, &params).await,
        "connect" => return handle_rpc_connect(&state, &params).await,
        "disconnect" => return handle_rpc_disconnect(&state, &params).await,
        "renameChannel" => return handle_rpc_rename(&state, &params).await,
        "outbox" => return handle_rpc_outbox(&state, &params).await,
        "status" => {
            let result = state.pancake.handle_rpc("status", params.clone()).await?;
            return Ok(Json(result));
        }
        "vttech" => return handle_rpc_vttech(&state, &params).await,
        _ => {}
    }

    let connector = resolve_rpc_connector(&state, rpc_method, &params).await?;
    let result = match connector {
        ConnectorKind::Pancake => state.pancake.handle_rpc(rpc_method, params.clone()).await?,
        ConnectorKind::Tiktok => state.tiktok.handle_rpc(rpc_method, params.clone()).await?,
    };

    if matches!(rpc_method, "connect" | "pickPage") {
        state.registrar_notify.notify_one();
    }

    Ok(Json(result))
}

async fn handle_rpc_vttech(
    state: &AppState,
    params: &Value,
) -> Result<Json<Value>, InternalApiError> {
    let customer_name = params
        .get("customerName")
        .or_else(|| params.get("customer_name"))
        .or_else(|| params.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VTTECH_SANDBOX_NAME);

    let text = params
        .get("text")
        .or_else(|| params.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VTTECH_SANDBOX_TEXT);

    let thread_id = params
        .get("threadId")
        .or_else(|| params.get("thread_id"))
        .or_else(|| params.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let customer_id = params
        .get("customerId")
        .or_else(|| params.get("customer_id"))
        .or_else(|| params.get("peer"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let images = params
        .get("images")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let req = SandboxInboundReq {
        thread_id,
        customer_name: Some(customer_name.to_string()),
        customer_id,
        text: text.to_string(),
        images,
    };
    let resp = state.pancake.simulate_inbound(&req).await?;
    state.registrar_notify.notify_one();

    Ok(Json(json!({
        "ok": true,
        "k": hub_proto::SANDBOX_ACCOUNT_KEY,
        "accountKey": hub_proto::SANDBOX_ACCOUNT_KEY,
        "threadId": resp.thread_id,
        "name": customer_name,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectRpcParams {
    p: HubProvider,
    #[serde(default)]
    id: Option<String>,
    token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FbPageIdentity {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

async fn fetch_facebook_page_identity(
    http: &reqwest::Client,
    token: &str,
) -> Result<(String, Option<String>), InternalApiError> {
    let resp = http
        .get(FB_GRAPH_ME_URL)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|err| {
            warn!(
                is_timeout = err.is_timeout(),
                is_connect = err.is_connect(),
                "facebook graph /me transport error"
            );
            InternalApiError(HubError::invalid(
                "Không kết nối được Facebook Graph API để xác minh token Fanpage.",
            ))
        })?;

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        warn!(http_status = code, "facebook graph /me returned error status");
        return Err(InternalApiError(HubError::invalid(format!(
            "Facebook Graph API từ chối token Fanpage (HTTP {code}). Vui lòng kiểm tra lại Page Access Token."
        ))));
    }

    let body: FbPageIdentity = resp.json().await.map_err(|_| {
        warn!("facebook graph /me returned invalid json");
        InternalApiError(HubError::invalid(
            "Phản hồi từ Facebook Graph API không hợp lệ.",
        ))
    })?;

    let page_id = body
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            InternalApiError(HubError::invalid(
                "Facebook Graph API không trả về mã Fanpage (id). Vui lòng kiểm tra lại Page Access Token.",
            ))
        })?;

    let page_name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Ok((page_id, page_name))
}

async fn handle_rpc_connect(
    state: &AppState,
    params: &Value,
) -> Result<Json<Value>, InternalApiError> {
    let parsed: ConnectRpcParams = serde_json::from_value(params.clone())
        .map_err(|err| InternalApiError(HubError::invalid(format!("Tham số connect sai: {err}"))))?;
    let connector = provider_to_connector(parsed.p)?;
    let token = parsed.token.trim();
    if token.is_empty() {
        return Err(InternalApiError(HubError::invalid("Thiếu token kết nối.")));
    }

    let (ext_id, graph_name) = match parsed
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => (id.to_string(), None),
        None if parsed.p == HubProvider::Facebook => {
            fetch_facebook_page_identity(&state.external_http, token).await?
        }
        None => {
            return Err(InternalApiError(HubError::invalid(
                "Thiếu mã trang / Business ID (id).",
            )));
        }
    };

    let key = hub_proto::account_key(parsed.p, &ext_id);
    let ch = hub_proto::channel_name(connector, &ext_id);
    let label = parsed
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(graph_name.as_deref())
        .unwrap_or(ext_id.as_str())
        .to_string();

    let acc = hub_store::StoredAccount {
        account_key: key.clone(),
        provider: parsed.p,
        id: ext_id,
        connector,
        channel_name: ch,
        name: label,
        alias: None,
        token: Some(token.to_string()),
        refresh: parsed
            .refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        expires_at: None,
        enabled: true,
        require_role: true,
        connected_at: hub_proto::now_ms(),
        meta: json!({}),
    };

    state.store.upsert_account(&acc).await?;
    state.registrar_notify.notify_one();
    Ok(Json(json!({ "ok": true, "k": key })))
}

async fn handle_rpc_outbox(
    state: &AppState,
    params: &Value,
) -> Result<Json<Value>, InternalApiError> {
    let key = extract_account_key(params);
    let limit = params
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(50)
        .clamp(1, 200);
    let offset = params
        .get("offset")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let status = params
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let raw_rows = state
        .store
        .list_outbox(None, key.as_deref(), status, limit, offset)
        .await?;

    let mut pairs: Vec<(OutboxRecord, Value)> = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        if let Ok(rec) = serde_json::from_value::<OutboxRecord>(raw.clone()) {
            pairs.push((rec, raw));
        }
    }

    let mut ids_by_account: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (rec, _) in &pairs {
        let entry = ids_by_account.entry(rec.account_key.clone()).or_default();
        if !rec.conversation_id.is_empty() && !entry.contains(&rec.conversation_id) {
            entry.push(rec.conversation_id.clone());
        }
        if let Some(uid) = rec
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !entry.iter().any(|existing| existing == uid) {
                entry.push(uid.to_string());
            }
        }
    }

    let mut names_by_account: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (acc_key, ids) in ids_by_account {
        match state.store.contact_names(&acc_key, &ids).await {
            Ok(map) => {
                names_by_account.insert(acc_key, map);
            }
            Err(err) => {
                warn!(account_key = %acc_key, %err, "failed to look up outbox contact names");
            }
        }
    }

    let items: Vec<Value> = pairs
        .into_iter()
        .map(|(rec, mut raw)| {
            let names = names_by_account.get(&rec.account_key);
            let peer_name = rec
                .user_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|uid| names.and_then(|m| m.get(uid)))
                .or_else(|| names.and_then(|m| m.get(&rec.conversation_id)))
                .cloned()
                .or_else(|| {
                    rec.metadata
                        .get("sender_name")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });

            if let Some(obj) = raw.as_object_mut() {
                obj.insert("threadId".to_string(), Value::String(rec.conversation_id));
                obj.insert(
                    "peerName".to_string(),
                    peer_name.map(Value::String).unwrap_or(Value::Null),
                );
            }
            raw
        })
        .collect();

    Ok(Json(json!({ "items": items })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigureRpcParams {
    p: HubProvider,
    id: String,
    origin: String,
    #[serde(default)]
    auth_url: String,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    verify: Option<String>,
    #[serde(default)]
    extra: Option<Value>,
}

async fn handle_rpc_configure(
    state: &AppState,
    params: &Value,
) -> Result<Json<Value>, InternalApiError> {
    let parsed: ConfigureRpcParams = serde_json::from_value(params.clone())
        .map_err(|err| InternalApiError(HubError::invalid(format!("Tham số configure sai: {err}"))))?;

    let cfg = ProviderConfig {
        provider: parsed.p,
        id: parsed.id.trim().to_string(),
        origin: parsed.origin.trim().to_string(),
        auth_url: parsed.auth_url.trim().to_string(),
        secret: parsed.secret.filter(|s| !s.trim().is_empty()),
        verify: parsed.verify.filter(|s| !s.trim().is_empty()),
        extra: parsed.extra.unwrap_or_else(|| json!({})),
    };
    state.store.upsert_config(&cfg).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn handle_rpc_disconnect(
    state: &AppState,
    params: &Value,
) -> Result<Json<Value>, InternalApiError> {
    let key = extract_account_key(params)
        .ok_or_else(|| InternalApiError(HubError::invalid("Thiếu mã tài khoản (k).")))?;

    let Some(acc) = state.store.get_account(&key).await? else {
        return Err(InternalApiError(HubError::not_found(
            "Không tìm thấy tài khoản cần ngắt kết nối.",
        )));
    };
    if acc.is_sandbox() {
        return Err(InternalApiError(HubError::refused(
            "Không thể ngắt kết nối trang giả lập có sẵn.",
        )));
    }

    state.store.delete_account(&acc.account_key).await?;
    unregister_channel(state, acc.connector, &acc.channel_name).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct RenameRpcParams {
    #[serde(alias = "account_key", alias = "accountKey")]
    k: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    previous: Option<Option<String>>,
}

async fn handle_rpc_rename(
    state: &AppState,
    params: &Value,
) -> Result<Json<Value>, InternalApiError> {
    let parsed: RenameRpcParams = serde_json::from_value(params.clone())
        .map_err(|err| InternalApiError(HubError::invalid(format!("Tham số renameChannel sai: {err}"))))?;

    let Some(mut acc) = state.store.get_account(parsed.k.trim()).await? else {
        return Err(InternalApiError(HubError::not_found(
            "Không tìm thấy tài khoản.",
        )));
    };

    if let Some(expected_prev) = parsed.previous {
        if acc.alias != expected_prev {
            return Err(InternalApiError(HubError::conflict(
                "CONFLICT",
                "Tên hiển thị đã thay đổi trước đó, vui lòng tải lại.",
            )));
        }
    }

    let next_alias = parsed
        .alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    acc.alias = next_alias.clone();

    // `set_account_enabled` nhận `Some("")` để xóa alias về NULL khi `next_alias` là `None`.
    let label_arg = next_alias.as_deref().unwrap_or("");
    let updated = state
        .store
        .set_account_enabled(&acc.account_key, Some(label_arg), None)
        .await?
        .unwrap_or(acc);

    Ok(Json(json!({
        "ok": true,
        "account": updated.view(),
    })))
}

async fn resolve_rpc_connector(
    state: &AppState,
    rpc_method: &str,
    params: &Value,
) -> Result<ConnectorKind, InternalApiError> {
    if let Some(key) = extract_account_key(params) {
        if let Some(acc) = state.store.get_account(&key).await? {
            return Ok(acc.connector);
        }
        if let Some((provider, _)) = parse_account_key(&key) {
            return provider_to_connector(provider);
        }
    }

    if let Some(raw_provider) = params
        .get("p")
        .or_else(|| params.get("provider"))
        .and_then(Value::as_str)
    {
        if let Some(provider) = HubProvider::parse(raw_provider.trim()) {
            return provider_to_connector(provider);
        }
    }

    match rpc_method {
        "vttech"
        | "sandbox"
        | "sandbox.ensure"
        | "ensure_sandbox_thread"
        | "sandbox.inbound"
        | "simulate_inbound"
        | "page_list"
        | "pageList"
        | "pickPage"
        | "generate_page_token"
        | "forgetPancakeUser"
        | "catalog"
        | "manage"
        | "contact_names"
        | "status" => Ok(ConnectorKind::Pancake),
        "subscribe"
        | "check_ready"
        | "account_ready"
        | "window"
        | "check_window"
        | "comment_reply"
        | "comment_to_message"
        | "send_image"
        | "send_media_ref" => Ok(ConnectorKind::Tiktok),
        _ => Err(InternalApiError(HubError::invalid(
            "Không xác định được nhà cung cấp cho lệnh RPC này.",
        ))),
    }
}

fn provider_to_connector(provider: HubProvider) -> Result<ConnectorKind, InternalApiError> {
    match provider {
        HubProvider::Facebook | HubProvider::Pancake => Ok(ConnectorKind::Pancake),
        HubProvider::Tiktok => Ok(ConnectorKind::Tiktok),
        HubProvider::Zalo => Err(InternalApiError(HubError::refused(
            "Nhà cung cấp Zalo được phục vụ bởi connector Zalo riêng.",
        ))),
    }
}

fn extract_account_key(params: &Value) -> Option<String> {
    params
        .get("k")
        .or_else(|| params.get("account_key"))
        .or_else(|| params.get("accountKey"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn handle_photo(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    Query(query): Query<PhotoQuery>,
) -> Result<Response, InternalApiError> {
    check_internal_sig(&state, &method, &uri, &headers, &[])?;

    let Some(acc) = state.store.get_account(&query.k).await? else {
        return Err(InternalApiError(HubError::not_found(
            "Không tìm thấy tài khoản chứa ảnh.",
        )));
    };

    let photo = match acc.connector {
        ConnectorKind::Pancake => state.pancake.fetch_photo(&acc, &query).await?,
        ConnectorKind::Tiktok => state.tiktok.fetch_photo(&acc, &query).await?,
    };

    let content_type = HeaderValue::from_str(&photo.mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let mut resp = (StatusCode::OK, photo.bytes).into_response();
    resp.headers_mut().insert(CONTENT_TYPE, content_type);
    resp.headers_mut().insert(
        CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    Ok(resp)
}

async fn handle_push_photo(
    State(state): State<AppState>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, InternalApiError> {
    check_internal_sig(&state, &method, &uri, &headers, &body)?;

    let req: PushPhotoReq = serde_json::from_slice(&body)
        .map_err(|err| InternalApiError(HubError::invalid(format!("Dữ liệu push-photo không hợp lệ: {err}"))))?;

    let Some(acc) = state.store.get_account(&req.account_key).await? else {
        return Err(InternalApiError(HubError::not_found(
            "Không tìm thấy tài khoản nhận ảnh.",
        )));
    };

    let resp = match acc.connector {
        ConnectorKind::Pancake => state.pancake.push_photo(&acc, &req).await?,
        ConnectorKind::Tiktok => state.tiktok.push_photo(&acc, &req).await?,
    };

    let val = serde_json::to_value(resp).map_err(|_| HubError::internal())?;
    Ok(Json(val))
}
