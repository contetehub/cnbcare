//! Admin routes (`/v1/plugins/zalo/*`), admin bearer auth middleware, and open webhook routes
//! (`/v1/hooks/zalo/*`).

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{info, warn};
use zalo_bot_api::{tao_zalo_bot_client, unwrap_webhook_payload};
use zalo_bridge_api::{
    verify_bridge_signature, BridgeAccountApi, BridgeClient, BridgeQrStatus, BridgeStatus,
    ZaloBridgeError,
};
use zalo_channels::OaWebhookError;
use zalo_crypto_store::AgentLogins;
use zalo_domain::{
    is_reaction_icon_key, is_valid_account_id, is_valid_zalo_id, reaction_icons_ordered,
    AccountConfig, AccountCreate, AccountOut, AccountUpdate, BotTokenSet, ChannelKind, ContactOut,
    FriendDecision, FriendOut, FriendRequestOut, GroupMetaUpdate, GroupOut, MediaContentOut,
    MediaItemOut, MediaStatsOut, OaKeysSet, QrLoginState, QrLoginStatus, ReactionIconOut,
};
use zalo_persistence::AccountStoreError;

use crate::service::{is_locked_out, SyncGroupsError, ZaloService};

const MAX_NAMES: usize = 60;
const HOOK_REFUSED: &str = "Webhook bị từ chối.";
/// How far ahead of this machine's clock a webhook may be dated.
const OA_WEBHOOK_SKEW_S: i64 = 300;

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, detail)
    }

    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, detail)
    }

    pub fn unprocessable(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
    }

    pub fn bad_gateway(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, detail)
    }

    pub fn service_unavailable(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, detail)
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "detail": self.detail }))).into_response()
    }
}

fn bridge_err_to_api(err: ZaloBridgeError) -> ApiError {
    match err.kind.as_str() {
        "not_running" | "kill_switch" | "blocked" => ApiError::conflict(err.message),
        "rate_limited" => ApiError::new(StatusCode::TOO_MANY_REQUESTS, err.message),
        "bridge_disabled" => ApiError::service_unavailable(err.message),
        "zalo_rejected" | "transport" => ApiError::bad_gateway(err.message),
        "bad_request" => ApiError::unprocessable(err.message),
        _ => ApiError::unprocessable(err.message),
    }
}

fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body)
        .map_err(|err| ApiError::unprocessable(format!("Dữ liệu JSON không hợp lệ: {err}")))
}

fn parse_query<T>(res: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    res.map(|Query(q)| q)
        .map_err(|err| ApiError::unprocessable(format!("Tham số truy vấn không hợp lệ: {err}")))
}

fn validate_account_id_param(account_id: &str) -> Result<(), ApiError> {
    if !is_valid_account_id(account_id) {
        return Err(ApiError::unprocessable("Mã tài khoản không hợp lệ"));
    }
    Ok(())
}

fn validate_zalo_id_param(zalo_id: &str) -> Result<(), ApiError> {
    if !is_valid_zalo_id(zalo_id) {
        return Err(ApiError::unprocessable("Mã Zalo không hợp lệ"));
    }
    Ok(())
}

/// Admin bearer token middleware shared by `/v1/plugins/zalo/*` and `GET /v1/admin/ui`.
pub async fn require_admin_middleware(
    State(logins): State<AgentLogins>,
    request: Request,
    next: Next,
) -> Response {
    let raw_auth = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (scheme, token) = raw_auth.split_once(' ').unwrap_or(("", ""));
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return ApiError::unauthorized("Cần đăng nhập").into_response();
    }

    match logins.check(token).await {
        Err(_) => ApiError::service_unavailable("Không hỏi được agent để kiểm đăng nhập")
            .into_response(),
        Ok(None) => ApiError::unauthorized("Cần đăng nhập").into_response(),
        Ok(Some((_email, is_admin))) => {
            if !is_admin {
                return ApiError::forbidden("Cần quyền quản trị").into_response();
            }
            next.run(request).await
        }
    }
}

async fn account_out(
    service: &ZaloService,
    account: AccountConfig,
    mut warning: Option<String>,
) -> Result<AccountOut, ApiError> {
    if warning.is_none() && is_locked_out(service.state(&account.id).as_deref()) {
        warning = Some(
            "Zalo đã đăng xuất hoặc khóa tài khoản này - quét lại mã QR.".to_string(),
        );
    }
    if warning.is_none() {
        warning = service.start_error(&account.id);
    }
    let has_credentials = service
        .store()
        .has_secret(&account.id)
        .await
        .map_err(ApiError::internal)?;
    let running = service.running(&account.id);
    Ok(AccountOut {
        account,
        running,
        has_credentials,
        warning,
    })
}

fn bridge_client(service: &ZaloService) -> Result<BridgeClient, ApiError> {
    if let Some(client) = service.bridge().client() {
        return Ok(client);
    }
    if !service.bridge().installed() {
        return Err(ApiError::conflict(
            "Cài cầu nối Zalo cá nhân trước (mục Cầu nối)",
        ));
    }
    Err(ApiError::conflict(
        "Cầu nối Zalo đang khởi động - thử lại sau vài giây",
    ))
}

fn running_api(service: &ZaloService, account_id: &str) -> Result<BridgeAccountApi, ApiError> {
    service
        .personal_api(account_id)
        .ok_or_else(|| ApiError::conflict("Tài khoản chưa chạy hoặc là kênh bot"))
}

fn qr_out(found: BridgeQrStatus) -> QrLoginStatus {
    let state = match found.state.as_str() {
        "idle" => QrLoginState::Idle,
        "starting" | "waiting_scan" => QrLoginState::WaitingScan,
        "scanned" => QrLoginState::Scanned,
        "success" => QrLoginState::Success,
        "declined" | "error" => QrLoginState::Error,
        "timeout" => QrLoginState::Expired,
        _ => QrLoginState::Error,
    };
    let detail = if found.state == "declined" {
        Some("Đã từ chối trên điện thoại".to_string())
    } else {
        found.error
    };
    QrLoginStatus {
        state,
        qr_png_base64: found.qr_png_base64,
        detail,
    }
}

fn status_with_installing(status: BridgeStatus, installing: bool) -> Value {
    let mut val = status.to_json();
    if let Some(obj) = val.as_object_mut() {
        obj.insert("installing".to_string(), Value::Bool(installing));
    }
    val
}

// --- Account & Bridge handlers ---

async fn list_accounts(State(service): State<ZaloService>) -> Result<Json<Vec<AccountOut>>, ApiError> {
    let accounts = service.store().list().await.map_err(ApiError::internal)?;
    let mut out = Vec::with_capacity(accounts.len());
    for account in accounts {
        out.push(account_out(&service, account, None).await?);
    }
    Ok(Json(out))
}

async fn list_reaction_icons() -> Json<Vec<ReactionIconOut>> {
    Json(reaction_icons_ordered())
}

async fn create_account(
    State(service): State<ZaloService>,
    body: Bytes,
) -> Result<(StatusCode, Json<AccountOut>), ApiError> {
    let parsed: AccountCreate = parse_json(&body)?;
    let created = service.store().create(parsed).await.map_err(|err| match err {
        AccountStoreError::Exists(_) => ApiError::conflict("Account id đã tồn tại"),
        AccountStoreError::Validation(msg) => ApiError::unprocessable(msg),
        AccountStoreError::Storage(msg) => ApiError::internal(msg),
    })?;
    service.sync().await;
    Ok((StatusCode::CREATED, Json(account_out(&service, created, None).await?)))
}

async fn update_account(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Result<Json<AccountOut>, ApiError> {
    let parsed: AccountUpdate = parse_json(&body)?;
    if let Some(ref icon) = parsed.auto_react_icon {
        if !is_reaction_icon_key(icon.trim()) {
            return Err(ApiError::unprocessable("Icon reaction không hợp lệ"));
        }
    }
    let updated = service
        .store()
        .update(&account_id, parsed)
        .await
        .map_err(|_| ApiError::unprocessable("Cấu hình tài khoản không hợp lệ"))?;
    let Some(updated) = updated else {
        return Err(ApiError::not_found("Account không tồn tại"));
    };
    service.sync().await;
    Ok(Json(account_out(&service, updated, None).await?))
}

async fn delete_account(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let deleted = service
        .store()
        .delete(&account_id)
        .await
        .map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::not_found("Account không tồn tại"));
    }
    service.sync().await;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_bot_token(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Result<Json<AccountOut>, ApiError> {
    let parsed: BotTokenSet = parse_json(&body)?;
    let token = parsed.validate().map_err(ApiError::unprocessable)?;
    let Some(account) = service
        .store()
        .get(&account_id)
        .await
        .map_err(ApiError::internal)?
    else {
        return Err(ApiError::not_found("Account không tồn tại"));
    };
    if account.channel != ChannelKind::ZaloBot {
        return Err(ApiError::unprocessable("Chỉ tài khoản loại bot mới nhận token"));
    }

    let client = match tao_zalo_bot_client(&token, None, None) {
        Ok(c) => c,
        Err(err) => {
            info!(
                "bot token of {} refused ({:?}, HTTP {:?})",
                account_id, err.ma_loi, err.http_status
            );
            return Err(ApiError::unprocessable(
                "Zalo không chấp nhận token này hoặc không kiểm tra được",
            ));
        }
    };
    if let Err(err) = client.get_me().await {
        info!(
            "bot token of {} refused ({:?}, HTTP {:?})",
            account_id, err.ma_loi, err.http_status
        );
        return Err(ApiError::unprocessable(
            "Zalo không chấp nhận token này hoặc không kiểm tra được",
        ));
    }

    service
        .store()
        .set_secret(&account_id, Some(&token))
        .await
        .map_err(ApiError::internal)?;
    service.sync().await;
    Ok(Json(account_out(&service, account, None).await?))
}

async fn set_oa_keys(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Result<Json<AccountOut>, ApiError> {
    let parsed: OaKeysSet = parse_json(&body)?;
    let normalized = parsed.normalized().map_err(ApiError::unprocessable)?;
    let Some(account) = service
        .store()
        .get(&account_id)
        .await
        .map_err(ApiError::internal)?
    else {
        return Err(ApiError::not_found("Account không tồn tại"));
    };
    if account.channel != ChannelKind::ZaloOa {
        return Err(ApiError::unprocessable(
            "Chỉ tài khoản Zalo OA mới nhận khóa OA",
        ));
    }
    let creds = zalo_oa_api::OaStoredCredentials::from_oa_keys(&normalized, now_unix_secs())
        .map_err(ApiError::unprocessable)?;
    let serialized = serde_json::to_string(&creds)
        .map_err(|err| ApiError::internal(format!("failed to serialize OA keys: {err}")))?;
    service
        .store()
        .set_secret(&account_id, Some(&serialized))
        .await
        .map_err(ApiError::internal)?;
    service.sync().await;
    Ok(Json(account_out(&service, account, None).await?))
}

async fn start_qr_login(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
) -> Result<(StatusCode, Json<QrLoginStatus>), ApiError> {
    let Some(account) = service
        .store()
        .get(&account_id)
        .await
        .map_err(ApiError::internal)?
    else {
        return Err(ApiError::not_found("Account không tồn tại"));
    };
    if account.channel != ChannelKind::ZaloPersonal {
        return Err(ApiError::unprocessable(
            "Chỉ tài khoản cá nhân đăng nhập bằng mã QR",
        ));
    }
    let client = bridge_client(&service)?;
    let qr = client.start_qr_login(&account_id).await.map_err(|err| {
        ApiError::bad_gateway(format!("Cầu nối Zalo từ chối ({})", err.kind))
    })?;
    Ok((StatusCode::ACCEPTED, Json(qr_out(qr))))
}

async fn qr_login_status(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
) -> Result<Json<QrLoginStatus>, ApiError> {
    let client = bridge_client(&service)?;
    let qr = client.get_qr_login(&account_id).await.map_err(|err| {
        ApiError::bad_gateway(format!("Cầu nối Zalo từ chối ({})", err.kind))
    })?;
    Ok(Json(qr_out(qr)))
}

async fn bridge_status(State(service): State<ZaloService>) -> Json<Value> {
    Json(service.bridge().status().to_json())
}

async fn install_bridge(
    State(service): State<ZaloService>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let now = service.bridge().status();
    if now.version.as_deref() == Some("external") {
        return Err(ApiError::conflict(
            "Cầu nối chạy ngoài connector, không cài ở đây",
        ));
    }
    if now.bundled {
        return Ok((StatusCode::OK, Json(status_with_installing(now, false))));
    }
    if !service.start_install() {
        return Err(ApiError::conflict("Đang cài cầu nối"));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(status_with_installing(service.bridge().status(), true)),
    ))
}

async fn uninstall_bridge(State(service): State<ZaloService>) -> Result<Json<Value>, ApiError> {
    let status_after = service
        .bridge()
        .uninstall()
        .await
        .map_err(ApiError::conflict)?;
    service.sync().await;
    Ok(Json(status_after.to_json()))
}

// --- Friends, Contacts, Groups, Media handlers ---

async fn list_friend_requests(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
) -> Result<Json<Vec<FriendRequestOut>>, ApiError> {
    validate_account_id_param(&account_id)?;
    let items = service
        .friend_requests()
        .list(&account_id)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(items))
}

async fn list_friends(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
) -> Result<Json<Vec<FriendOut>>, ApiError> {
    validate_account_id_param(&account_id)?;
    let api = running_api(&service, &account_id)?;
    let friends = api.get_all_friends().await.map_err(|err| {
        warn!("friends of {} not listed ({})", account_id, err.kind);
        ApiError::service_unavailable("Không lấy được danh sách bạn")
    })?;
    let out = friends
        .into_iter()
        .filter_map(|f| {
            let user_id = f
                .get("userId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?
                .to_string();
            let display_name = f
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    f.get("zaloName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
                .to_string();
            Some(FriendOut {
                user_id,
                display_name,
                avatar_url: None,
            })
        })
        .collect();
    Ok(Json(out))
}

async fn decide_friend(
    service: &ZaloService,
    account_id: &str,
    body: &[u8],
    accept: bool,
) -> Result<StatusCode, ApiError> {
    validate_account_id_param(account_id)?;
    let parsed: FriendDecision = parse_json(body)?;
    parsed.validate().map_err(ApiError::unprocessable)?;
    let uid = parsed.uid.trim();
    let api = running_api(service, account_id)?;
    let res = if accept {
        api.accept_friend_request(uid).await
    } else {
        api.reject_friend_request(uid).await
    };
    if let Err(err) = res {
        warn!("friend request of {} not decided ({})", account_id, err.kind);
        return Err(ApiError::service_unavailable(
            "Thao tác thất bại, thử lại sau",
        ));
    }
    let _ = service.friend_requests().delete(account_id, uid).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn accept_friend(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    decide_friend(&service, &account_id, &body, true).await
}

async fn reject_friend(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    decide_friend(&service, &account_id, &body, false).await
}

#[derive(Debug, Deserialize)]
struct ContactsQuery {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

async fn list_contacts(
    State(service): State<ZaloService>,
    query: Result<Query<ContactsQuery>, QueryRejection>,
) -> Result<Json<Vec<ContactOut>>, ApiError> {
    let query = parse_query(query)?;
    let account_id = query.account_id.filter(|s| !s.is_empty());
    if let Some(ref acc) = account_id {
        validate_account_id_param(acc)?;
    }
    let q = query.q.unwrap_or_default();
    if q.chars().count() > 120 {
        return Err(ApiError::unprocessable("Từ khóa tìm kiếm tối đa 120 ký tự"));
    }
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::unprocessable("limit phải nằm trong 1..=200"));
    }
    let offset = query.offset.unwrap_or(0);
    let items = service
        .contacts()
        .list(account_id.as_deref(), &q, limit, offset)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(items))
}

#[derive(Debug, Deserialize)]
struct ContactNamesQuery {
    account_id: String,
    #[serde(default)]
    ids: Option<String>,
}

async fn contact_names(
    State(service): State<ZaloService>,
    query: Result<Query<ContactNamesQuery>, QueryRejection>,
) -> Result<Json<HashMap<String, String>>, ApiError> {
    let query = parse_query(query)?;
    validate_account_id_param(&query.account_id)?;
    let ids = query.ids.unwrap_or_default();
    if ids.chars().count() > 3000 {
        return Err(ApiError::unprocessable("Danh sách ids quá dài"));
    }
    let wanted: Vec<&str> = ids
        .split(',')
        .filter(|uid| is_valid_zalo_id(uid))
        .take(MAX_NAMES)
        .collect();
    let map = service
        .contacts()
        .names(&query.account_id, wanted)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(map))
}

async fn delete_contact(
    State(service): State<ZaloService>,
    Path((account_id, user_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    validate_account_id_param(&account_id)?;
    validate_zalo_id_param(&user_id)?;
    let _ = service
        .contacts()
        .delete(&account_id, &user_id)
        .await
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct AccountFilterQuery {
    #[serde(default)]
    account_id: Option<String>,
}

async fn list_groups(
    State(service): State<ZaloService>,
    query: Result<Query<AccountFilterQuery>, QueryRejection>,
) -> Result<Json<Vec<GroupOut>>, ApiError> {
    let query = parse_query(query)?;
    let account_id = query.account_id.filter(|s| !s.is_empty());
    if let Some(ref acc) = account_id {
        validate_account_id_param(acc)?;
    }
    let items = service
        .groups()
        .list(account_id.as_deref(), false)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(items))
}

async fn sync_groups(
    State(service): State<ZaloService>,
    query: Result<Query<AccountFilterQuery>, QueryRejection>,
) -> Result<Json<Vec<GroupOut>>, ApiError> {
    let query = parse_query(query)?;
    let account_id = query.account_id.filter(|s| !s.is_empty());
    if let Some(ref acc) = account_id {
        validate_account_id_param(acc)?;
    }
    let items = service
        .sync_groups(account_id.as_deref())
        .await
        .map_err(|err| match err {
            SyncGroupsError::NotRunning => {
                ApiError::conflict("Tài khoản chưa chạy hoặc là kênh bot")
            }
            SyncGroupsError::Bridge(bridge_err) => {
                warn!(
                    "groups of {} not synced ({})",
                    account_id.as_deref().unwrap_or("all"),
                    bridge_err.kind
                );
                ApiError::service_unavailable("Không đồng bộ được danh sách nhóm từ Zalo")
            }
            SyncGroupsError::Storage(msg) => ApiError::internal(msg),
        })?;
    Ok(Json(items))
}

async fn update_group_meta(
    State(service): State<ZaloService>,
    Path((account_id, thread_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<GroupOut>, ApiError> {
    validate_account_id_param(&account_id)?;
    validate_zalo_id_param(&thread_id)?;
    let parsed: GroupMetaUpdate = parse_json(&body)?;
    parsed.validate().map_err(ApiError::unprocessable)?;
    let updated = service
        .groups()
        .update_meta(
            &account_id,
            &thread_id,
            parsed.description.as_deref(),
            parsed.report_enabled,
        )
        .await
        .map_err(ApiError::internal)?;
    let Some(updated) = updated else {
        return Err(ApiError::not_found("Nhóm không tồn tại"));
    };
    Ok(Json(updated))
}

async fn media_stats(State(service): State<ZaloService>) -> Json<MediaStatsOut> {
    Json(service.media().stats().await)
}

#[derive(Debug, Deserialize)]
struct MediaListQuery {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

async fn list_media(
    State(service): State<ZaloService>,
    query: Result<Query<MediaListQuery>, QueryRejection>,
) -> Result<Json<Vec<MediaItemOut>>, ApiError> {
    let query = parse_query(query)?;
    let account_id = query.account_id.filter(|s| !s.is_empty());
    if let Some(ref acc) = account_id {
        validate_account_id_param(acc)?;
    }
    let thread_id = query.thread_id.unwrap_or_default();
    if thread_id.chars().count() > 100 {
        return Err(ApiError::unprocessable("thread_id tối đa 100 ký tự"));
    }
    let q = query.q.unwrap_or_default();
    if q.chars().count() > 120 {
        return Err(ApiError::unprocessable("Từ khóa tìm kiếm tối đa 120 ký tự"));
    }
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::unprocessable("limit phải nằm trong 1..=200"));
    }
    let offset = query.offset.unwrap_or(0);
    let tid_opt = if thread_id.is_empty() {
        None
    } else {
        Some(thread_id.as_str())
    };
    Ok(Json(
        service
            .media()
            .list(account_id.as_deref(), tid_opt, &q, limit, offset)
            .await,
    ))
}

async fn media_content(
    State(service): State<ZaloService>,
    Path(media_id): Path<String>,
) -> Result<Json<MediaContentOut>, ApiError> {
    let Some((item, path)) = service.media().get_file(&media_id).await else {
        return Err(ApiError::not_found("Tệp không tồn tại"));
    };
    let raw = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Tệp không tồn tại"))?;
    let data_base64 = BASE64_STANDARD.encode(&raw);
    Ok(Json(MediaContentOut { item, data_base64 }))
}

async fn download_media(
    State(service): State<ZaloService>,
    Path(media_id): Path<String>,
) -> Result<Response, ApiError> {
    let Some((item, path)) = service.media().get_file(&media_id).await else {
        return Err(ApiError::not_found("Tệp không tồn tại"));
    };
    let raw = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Tệp không tồn tại"))?;

    let mut headers = HeaderMap::new();
    let content_type = HeaderValue::from_str(&item.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    headers.insert(CONTENT_TYPE, content_type);

    let safe_name: String = item
        .filename
        .chars()
        .filter(|&c| c != '"' && c != '\r' && c != '\n' && c != '\\')
        .collect();
    let disposition = format!("attachment; filename=\"{safe_name}\"");
    if let Ok(val) = HeaderValue::from_str(&disposition) {
        headers.insert(CONTENT_DISPOSITION, val);
    }

    Ok((StatusCode::OK, headers, raw).into_response())
}

async fn delete_media(
    State(service): State<ZaloService>,
    Path(media_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !service.media().delete(&media_id).await {
        return Err(ApiError::not_found("Tệp không tồn tại"));
    }
    Ok(StatusCode::NO_CONTENT)
}

// --- Actions & Events handlers ---

#[derive(Debug, Deserialize)]
struct AdminActionBody {
    action: String,
    #[serde(default)]
    args: Vec<Value>,
    #[serde(default)]
    proactive: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn get_action_catalog(State(service): State<ZaloService>) -> Result<Json<Value>, ApiError> {
    let payload = service.action_catalog().await.map_err(bridge_err_to_api)?;
    Ok(Json(payload))
}

async fn post_account_action(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    validate_account_id_param(&account_id)?;
    let body: AdminActionBody = parse_json(&body)?;
    let action = body.action.trim();
    if action.is_empty() || action.chars().count() > 80 {
        return Err(ApiError::unprocessable("Tên hành động không hợp lệ"));
    }
    if body.args.len() > 20 {
        return Err(ApiError::unprocessable(
            "Quá nhiều tham số hành động (tối đa 20)",
        ));
    }
    let payload = service
        .execute_action(
            Some(&account_id),
            action,
            &body.args,
            body.proactive.unwrap_or(false),
        )
        .await
        .map_err(bridge_err_to_api)?;
    Ok(Json(payload))
}

async fn get_events(
    State(service): State<ZaloService>,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let query = parse_query(query)?;
    let account_id = query
        .account_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref acc) = account_id {
        validate_account_id_param(acc)?;
    }
    let kind = query
        .kind
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref k) = kind {
        if k.chars().count() > 64 {
            return Err(ApiError::unprocessable("Loại sự kiện không hợp lệ"));
        }
    }
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let payload = service
        .recent_events(account_id.as_deref(), kind.as_deref(), limit)
        .await
        .map_err(bridge_err_to_api)?;
    Ok(Json(payload))
}

pub fn account_routes(service: ZaloService) -> Router {
    Router::new()
        // Static paths placed before `:account_id` / `:media_id` routes.
        .route("/actions/catalog", get(get_action_catalog))
        .route("/events", get(get_events))
        .route("/accounts/reaction-icons", get(list_reaction_icons))
        .route("/accounts", get(list_accounts).post(create_account))
        .route(
            "/accounts/:account_id",
            patch(update_account).delete(delete_account),
        )
        .route("/accounts/:account_id/bot-token", put(set_bot_token))
        .route("/accounts/:account_id/oa-keys", put(set_oa_keys))
        .route("/accounts/:account_id/login", post(start_qr_login))
        .route("/accounts/:account_id/login/status", get(qr_login_status))
        .route("/accounts/:account_id/actions", post(post_account_action))
        .route("/bridge", get(bridge_status).delete(uninstall_bridge))
        .route("/bridge/install", post(install_bridge))
        .route("/friends/:account_id/requests", get(list_friend_requests))
        .route("/friends/:account_id/list", get(list_friends))
        .route("/friends/:account_id/accept", post(accept_friend))
        .route("/friends/:account_id/reject", post(reject_friend))
        .route("/contacts/names", get(contact_names))
        .route("/contacts", get(list_contacts))
        .route("/contacts/:account_id/:user_id", delete(delete_contact))
        .route("/groups/sync", post(sync_groups))
        .route("/groups", get(list_groups))
        .route("/groups/:account_id/:thread_id", patch(update_group_meta))
        .route("/media/stats", get(media_stats))
        .route("/media", get(list_media))
        .route("/media/:media_id/content", get(media_content))
        .route("/media/:media_id/download", get(download_media))
        .route("/media/:media_id", delete(delete_media))
        .with_state(service)
}

// --- Open webhook routes (/v1/hooks/zalo) ---

async fn bot_webhook(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Some(channel) = service.bot_channel(&account_id) else {
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    };
    if !channel.verify_webhook(&headers) {
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("Nội dung webhook không hợp lệ"))?;
    let update = unwrap_webhook_payload(&payload)
        .map_err(|_| ApiError::bad_request("Nội dung webhook không hợp lệ"))?;
    channel.handle(update).await;
    Ok(Json(json!({ "ok": true })))
}

async fn oa_webhook(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Some(channel) = service.oa_channel(&account_id) else {
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    };
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("Nội dung webhook không hợp lệ"))?;
    let Some(ts) = zalo_oa_api::extract_oa_webhook_timestamp(&payload) else {
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    };
    if !channel.verify_webhook(&headers, &body, &ts) {
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    }
    // Only after the signature: before it the time is anybody's claim.
    let max_age_s = service.config().oa_webhook_max_age_s;
    let age_s = zalo_oa_api::oa_timestamp_age_s(&ts);
    if !age_s.is_some_and(|age| age >= -OA_WEBHOOK_SKEW_S && age <= max_age_s as i64) {
        warn!(
            "oa {}: webhook refused, its time is out of range (age {:?} s, limit {} s)",
            account_id, age_s, max_age_s
        );
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    }
    service.record_oa_event(&account_id, payload.clone());
    // A task of its own: Zalo closing a slow request must not stop a message halfway.
    tokio::spawn(async move { channel.handle_webhook(&payload).await })
        .await
        .map_err(|err| ApiError::internal(format!("webhook task failed: {err}")))?
        .map_err(|err| match err {
            OaWebhookError::Invalid(detail) => ApiError::bad_request(detail),
            OaWebhookError::Unavailable(detail) => {
                warn!("oa {}: message not stored, Zalo has to send it again ({})", account_id, detail);
                ApiError::service_unavailable("Chưa lưu được tin, hãy gửi lại")
            }
        })?;
    Ok(Json(json!({ "ok": true })))
}

async fn bridge_events(
    State(service): State<ZaloService>,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let secret = service.bridge().secret();
    let valid = secret
        .as_deref()
        .is_some_and(|s| verify_bridge_signature(s, &headers, &body, now_unix_secs()));
    if !valid {
        return Err(ApiError::unauthorized(HOOK_REFUSED));
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("Nội dung sự kiện không hợp lệ"))?;
    let Value::Object(map) = payload else {
        return Err(ApiError::bad_request("Nội dung sự kiện không hợp lệ"));
    };
    service.bridge_event(&account_id, &map).await;
    Ok(Json(json!({ "ok": true })))
}

pub fn hook_routes(service: ZaloService) -> Router {
    Router::new()
        .route("/bot/:account_id", post(bot_webhook))
        .route("/oa/:account_id", post(oa_webhook))
        .route("/webhooks/zalo-bridge/:account_id", post(bridge_events))
        .with_state(service)
}
