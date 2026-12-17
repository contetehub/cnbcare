//! Staff authentication, session lifecycle, password management, staff CRUD, and audit writer.
//!
//! 1:1 Rust port of:
//! - `pema/api/dashboard_session_store.py`
//! - `pema/api/dashboard_password_store.py`
//! - `pema/api/dashboard_staff_store.py`
//! - `pema/api/dashboard_auth.py`
//! - `pema/clinic/audit/recorder.py`
//!
//! All SQL queries use runtime `sqlx::query` / `sqlx::query_as` / `sqlx::query_scalar` (no macros).

use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{Executor, FromRow, Postgres, Row};
use uuid::Uuid;

use crm_contracts::auth::{
    AuthenticatedUser, LoginRequest, StaffUserCreate, StaffUserOut, StaffUserUpdate,
};
use crm_contracts::{
    require, to_vn, ActionContext, ActionSource, ActorType, DomainError, DomainResult, ErrorCode,
    JsonObject, Page, Permission, Role,
};
use crm_crypto::{
    burn_verification_time, decode_session_jwt, encode_session_jwt, fingerprint, hash_password,
    needs_rehash, verify_password, SessionJwtClaims, MIN_PASSWORD_LENGTH,
};

use crate::state::CrmHttpState;

pub const BAD_CREDENTIALS_MESSAGE: &str = "Email hoặc mật khẩu không đúng.";
pub const NOT_SIGNED_IN_MESSAGE: &str = "Cần đăng nhập.";
pub const SESSION_ENDED_MESSAGE: &str = "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại.";
pub const LOGIN_RATE_LIMITED_MESSAGE: &str =
    "Thử đăng nhập quá nhiều lần. Vui lòng đợi một phút.";
pub const WRONG_CURRENT_PASSWORD_MESSAGE: &str = "Mật khẩu hiện tại không đúng.";
pub const TOO_SHORT_NEW_PASSWORD_MESSAGE: &str = "Mật khẩu mới cần ít nhất 8 ký tự.";
pub const TOO_SHORT_PASSWORD_MESSAGE: &str = "Mật khẩu cần ít nhất 8 ký tự.";
pub const SAME_AS_OLD_PASSWORD_MESSAGE: &str = "Mật khẩu mới phải khác mật khẩu hiện tại.";
pub const RESET_OWN_PASSWORD_MESSAGE: &str = "Hãy dùng chức năng đổi mật khẩu của chính bạn.";
pub const USER_NOT_FOUND_MESSAGE: &str = "Không tìm thấy tài khoản.";
pub const DUPLICATE_EMAIL_MESSAGE: &str =
    "Email đăng nhập này đã được dùng trong phòng khám. Hãy chọn email khác.";
pub const NOT_A_STAFF_ROLE_MESSAGE: &str = "Vai trò này không dành cho nhân viên.";
pub const CANNOT_CHANGE_OWN_ACCESS_MESSAGE: &str =
    "Bạn không thể tự khóa hoặc tự đổi vai trò của chính mình.";
pub const LAST_OWNER_MESSAGE: &str =
    "Phòng khám phải luôn có ít nhất một chủ phòng khám đang hoạt động.";
pub const NOTHING_TO_CHANGE_MESSAGE: &str = "Không có thay đổi nào để lưu.";
pub const VERSION_CONFLICT_MESSAGE: &str =
    "Bản ghi đã được người khác thay đổi. Hãy tải lại rồi thử lại.";
pub const VALIDATION_FAILED_MESSAGE: &str = "Dữ liệu gửi lên không hợp lệ.";

const STAFF_ROLE_NAMES: &[&str] = &[
    "owner",
    "manager",
    "doctor",
    "cs_staff",
    "reception",
    "accountant",
];

/// Keys forbidden inside `clinic.audit_log.details` so PII or secrets can never be written.
pub const FORBIDDEN_AUDIT_DETAIL_KEYS: &[&str] = &[
    "text",
    "body",
    "content",
    "message",
    "draft_text",
    "final_text",
    "note",
    "reason_text",
    "full_name",
    "name",
    "display_name",
    "phone",
    "email",
    "address",
    "birth_date",
    "password",
    "token",
];

/// Successful login or session refresh output used by the router to set the session cookie.
#[derive(Debug, Clone)]
pub struct LoginResult {
    pub token: String,
    pub user: AuthenticatedUser,
    pub max_age_seconds: i64,
}

struct PrincipalRow {
    session_id: Uuid,
    user_id: Uuid,
    clinic_id: Uuid,
    expires_at: DateTime<Utc>,
    absolute_expires_at: DateTime<Utc>,
    password_fingerprint: String,
    role: String,
    display_name: String,
    password_hash: Option<String>,
    clinic_name: String,
}

impl<'r> FromRow<'r, PgRow> for PrincipalRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            session_id: row.try_get("session_id")?,
            user_id: row.try_get("user_id")?,
            clinic_id: row.try_get("clinic_id")?,
            expires_at: row.try_get("expires_at")?,
            absolute_expires_at: row.try_get("absolute_expires_at")?,
            password_fingerprint: row.try_get("password_fingerprint")?,
            role: row.try_get("role")?,
            display_name: row.try_get("display_name")?,
            password_hash: row.try_get("password_hash")?,
            clinic_name: row.try_get("clinic_name")?,
        })
    }
}

struct LoginUserRow {
    id: Uuid,
    display_name: String,
    role: String,
    password_hash: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for LoginUserRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            display_name: row.try_get("display_name")?,
            role: row.try_get("role")?,
            password_hash: row.try_get("password_hash")?,
        })
    }
}

struct StaffRow {
    id: Uuid,
    display_name: String,
    email: String,
    role: String,
    active: bool,
    last_login_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for StaffRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            display_name: row.try_get("display_name")?,
            email: row.try_get("email")?,
            role: row.try_get("role")?,
            active: row.try_get("active")?,
            last_login_at: row.try_get("last_login_at")?,
            created_at: row.try_get("created_at")?,
            version: row.try_get("version")?,
        })
    }
}

impl StaffRow {
    fn into_out(self) -> DomainResult<StaffUserOut> {
        let role = Role::from_str(&self.role)
            .map_err(|_| DomainError::internal("Vai trò người dùng trong dữ liệu không hợp lệ."))?;
        Ok(StaffUserOut {
            id: self.id,
            display_name: self.display_name,
            email: self.email,
            role,
            active: self.active,
            last_login_at: self.last_login_at.map(to_vn),
            created_at: to_vn(self.created_at),
            version: self.version,
        })
    }
}

/// Write one append-only row into `clinic.audit_log` inside the caller's transaction/pool.
///
/// Rejects any `details` key in [`FORBIDDEN_AUDIT_DETAIL_KEYS`] so PII or secrets can never
/// enter the audit log.
pub async fn record_audit<'e, E>(
    executor: E,
    ctx: &ActionContext,
    action: &str,
    entity_type: &str,
    entity_id: Option<&str>,
    details: Option<JsonObject>,
) -> DomainResult<i64>
where
    E: Executor<'e, Database = Postgres>,
{
    let mut merged = details.unwrap_or_default();
    for key in merged.keys() {
        let lower = key.to_ascii_lowercase();
        if FORBIDDEN_AUDIT_DETAIL_KEYS.contains(&lower.as_str()) {
            return Err(DomainError::internal(
                "Chi tiết nhật ký kiểm toán chứa trường không hợp lệ.",
            ));
        }
    }
    if let Some(ref idem) = ctx.idempotency_key {
        merged
            .entry("idempotency_key".to_string())
            .or_insert_with(|| json!(idem));
    }
    if ctx.source != ActionSource::Ui {
        merged
            .entry("source".to_string())
            .or_insert_with(|| json!(ctx.source.as_str()));
    }
    let payload = if merged.is_empty() {
        None
    } else {
        Some(Json(merged))
    };

    let audit_id: i64 = sqlx::query_scalar(
        "INSERT INTO clinic.audit_log \
            (clinic_id, actor_type, actor_user_id, actor_role, action, entity_type, entity_id, request_id, details) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         RETURNING id",
    )
    .bind(ctx.clinic_id)
    .bind(ctx.actor_type.as_str())
    .bind(ctx.actor_user_id)
    .bind(ctx.actor_role.map(Role::as_str))
    .bind(action)
    .bind(entity_type)
    .bind(entity_id)
    .bind(ctx.request_id.as_deref())
    .bind(payload)
    .fetch_one(executor)
    .await
    .map_err(map_db_err)?;

    Ok(audit_id)
}

/// Verify the `pema_session` HS256 JWT cookie against `clinic.auth_session`, `clinic.user_account`,
/// and `clinic.clinic`.
///
/// Enforces:
/// - HS256 signature + zero-leeway expiry + L2 rejection of `aud == "pema-agent"` (via `decode_session_jwt`)
/// - Session row exists and neither `expires_at` nor `absolute_expires_at` (SEC-24) has elapsed
/// - User and clinic are both `active = TRUE`
/// - `password_fingerprint` matches current `user_account.password_hash`
/// - User role is a valid staff role (never `patient`)
pub async fn verify_session_token(
    state: &CrmHttpState,
    token: Option<&str>,
) -> DomainResult<Option<AuthenticatedUser>> {
    let Some(raw) = token.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let secret = state.jwt_secret()?;
    let now_utc = Utc::now();

    let claims = match decode_session_jwt(secret, raw, now_utc) {
        Ok(c) => c,
        Err(_) => return Ok(None),
    };

    let principal: Option<PrincipalRow> = sqlx::query_as(
        "SELECT \
            s.id AS session_id, \
            s.user_id, \
            s.clinic_id, \
            s.expires_at, \
            s.absolute_expires_at, \
            s.password_fingerprint, \
            u.role, \
            u.display_name, \
            u.password_hash, \
            c.name AS clinic_name \
         FROM clinic.auth_session s \
         JOIN clinic.user_account u \
           ON u.id = s.user_id AND u.clinic_id = s.clinic_id \
         JOIN clinic.clinic c \
           ON c.id = s.clinic_id \
         WHERE s.id = $1 \
           AND s.expires_at > $2 \
           AND s.absolute_expires_at > $2 \
           AND u.active = TRUE \
           AND c.active = TRUE",
    )
    .bind(claims.sid)
    .bind(now_utc)
    .fetch_optional(&state.pool)
    .await
    .map_err(map_db_err)?;

    let Some(row) = principal else {
        return Ok(None);
    };
    if row.user_id != claims.sub {
        return Ok(None);
    }
    if fingerprint(row.password_hash.as_deref()) != row.password_fingerprint {
        return Ok(None);
    }
    let Ok(role) = Role::from_str(&row.role) else {
        return Ok(None);
    };
    if !role.is_staff() {
        return Ok(None);
    }

    let effective_expires = std::cmp::min(row.expires_at, row.absolute_expires_at);
    Ok(Some(AuthenticatedUser {
        user_id: row.user_id,
        clinic_id: row.clinic_id,
        role,
        display_name: row.display_name,
        clinic_name: row.clinic_name,
        session_id: row.session_id,
        expires_at: to_vn(effective_expires),
        absolute_expires_at: to_vn(row.absolute_expires_at),
    }))
}

/// Authenticate a staff member by email and password, create a two-clock `clinic.auth_session`
/// row (SEC-24), rehash Argon2id when parameters upgraded, and audit the outcome.
pub async fn login(
    state: &CrmHttpState,
    body: LoginRequest,
    client_ip: &str,
    request_id: Option<String>,
) -> DomainResult<LoginResult> {
    if body.email.len() < 3 || body.email.len() > 254 || body.password.len() > 1024 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let email = body.email.trim().to_lowercase();
    let ip_key = format!("ip:{client_ip}");
    let account_key = format!("acct:{email}");
    if !state.login_rate_limiter.allow(&ip_key) || !state.login_rate_limiter.allow(&account_key) {
        return Err(DomainError::new(
            ErrorCode::RateLimited,
            LOGIN_RATE_LIMITED_MESSAGE,
        ));
    }

    let secret = state.jwt_secret()?;
    let clinic_id = state.clinic_id;
    let stamp = Utc::now();
    let absolute_expires_at =
        stamp + Duration::days(i64::from(state.settings.session_absolute_days));
    let sliding_expires_at = stamp + Duration::minutes(state.settings.session_ttl_minutes as i64);
    let expires_at = std::cmp::min(sliding_expires_at, absolute_expires_at);

    let user: Option<LoginUserRow> = sqlx::query_as(
        "SELECT id, display_name, role, password_hash \
         FROM clinic.user_account \
         WHERE clinic_id = $1 AND email = $2 AND active = TRUE",
    )
    .bind(clinic_id)
    .bind(&email)
    .fetch_optional(&state.pool)
    .await
    .map_err(map_db_err)?;

    let plain = body.password;
    let stored_hash_opt = user.as_ref().and_then(|u| u.password_hash.clone());
    let user_exists = user.is_some();

    let (valid, upgraded_hash) = verify_and_maybe_rehash(user_exists, stored_hash_opt, plain).await?;

    let role = user
        .as_ref()
        .and_then(|u| Role::from_str(&u.role).ok())
        .filter(|r| r.is_staff());

    let authed_opt = if let (Some(u), true, Some(staff_role)) = (user, valid, role) {
        let mut tx = state.pool.begin().await.map_err(map_db_err)?;

        let clinic_name: Option<String> = sqlx::query_scalar(
            "SELECT name FROM clinic.clinic WHERE id = $1 AND active = TRUE",
        )
        .bind(clinic_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if let Some(c_name) = clinic_name {
            let effective_hash = if let Some(new_hash) = upgraded_hash {
                sqlx::query(
                    "UPDATE clinic.user_account SET password_hash = $1 WHERE id = $2 AND clinic_id = $3",
                )
                .bind(&new_hash)
                .bind(u.id)
                .bind(clinic_id)
                .execute(&mut *tx)
                .await
                .map_err(map_db_err)?;
                Some(new_hash)
            } else {
                u.password_hash
            };

            let fp = fingerprint(effective_hash.as_deref());
            let session_id = Uuid::new_v4();

            // Prune expired or stale-fingerprint sessions for this user.
            sqlx::query(
                "DELETE FROM clinic.auth_session \
                 WHERE user_id = $1 \
                   AND (expires_at <= $2 OR absolute_expires_at <= $2 OR password_fingerprint <> $3)",
            )
            .bind(u.id)
            .bind(stamp)
            .bind(&fp)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;

            // Insert new session row.
            sqlx::query(
                "INSERT INTO clinic.auth_session \
                    (id, clinic_id, user_id, password_fingerprint, created_at, expires_at, absolute_expires_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(session_id)
            .bind(clinic_id)
            .bind(u.id)
            .bind(&fp)
            .bind(stamp)
            .bind(expires_at)
            .bind(absolute_expires_at)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;

            // Update last_login_at WITHOUT bumping `version` (avoids spurious 409 on admin edits).
            sqlx::query(
                "UPDATE clinic.user_account SET last_login_at = $1 WHERE id = $2 AND clinic_id = $3",
            )
            .bind(stamp)
            .bind(u.id)
            .bind(clinic_id)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;

            let ctx = ActionContext {
                clinic_id,
                actor_type: ActorType::User,
                actor_user_id: Some(u.id),
                actor_role: Some(staff_role),
                source: ActionSource::Ui,
                request_id: request_id.clone(),
                idempotency_key: None,
            };
            let mut details = JsonObject::new();
            details.insert("session_id".to_string(), json!(session_id.to_string()));
            let user_id_str = u.id.to_string();
            record_audit(
                &mut *tx,
                &ctx,
                "auth.login",
                "user_account",
                Some(&user_id_str),
                Some(details),
            )
            .await?;

            tx.commit().await.map_err(map_db_err)?;

            Some(AuthenticatedUser {
                user_id: u.id,
                clinic_id,
                role: staff_role,
                display_name: u.display_name,
                clinic_name: c_name,
                session_id,
                expires_at: to_vn(expires_at),
                absolute_expires_at: to_vn(absolute_expires_at),
            })
        } else {
            None
        }
    } else {
        None
    };

    let Some(authed) = authed_opt else {
        let mut tx = state.pool.begin().await.map_err(map_db_err)?;
        let sys_ctx = ActionContext {
            clinic_id,
            actor_type: ActorType::System,
            actor_user_id: None,
            actor_role: None,
            source: ActionSource::Ui,
            request_id,
            idempotency_key: None,
        };
        record_audit(
            &mut *tx,
            &sys_ctx,
            "auth.login_failed",
            "user_account",
            None,
            None,
        )
        .await?;
        tx.commit().await.map_err(map_db_err)?;
        return Err(DomainError::unauthenticated(BAD_CREDENTIALS_MESSAGE));
    };

    state.login_rate_limiter.clear(&account_key);

    let claims = SessionJwtClaims::new(authed.user_id, authed.session_id, stamp, expires_at);
    let token = encode_session_jwt(secret, &claims)
        .map_err(|_| DomainError::internal("Không thể ký token phiên đăng nhập."))?;

    Ok(LoginResult {
        token,
        user: authed,
        max_age_seconds: max_age_seconds(stamp, expires_at),
    })
}

/// Slide `expires_at` forward while respecting the hard `absolute_expires_at` ceiling (SEC-24).
pub async fn refresh(
    state: &CrmHttpState,
    user: &AuthenticatedUser,
    request_id: Option<String>,
) -> DomainResult<LoginResult> {
    let stamp = Utc::now();
    let abs_utc = user.absolute_expires_at.with_timezone(&Utc);
    if abs_utc <= stamp {
        return Err(DomainError::unauthenticated(SESSION_ENDED_MESSAGE));
    }

    let secret = state.jwt_secret()?;
    let wanted = std::cmp::min(
        stamp + Duration::minutes(state.settings.session_ttl_minutes as i64),
        abs_utc,
    );

    let mut tx = state.pool.begin().await.map_err(map_db_err)?;
    let stored_expires: Option<DateTime<Utc>> = sqlx::query_scalar(
        "UPDATE clinic.auth_session \
         SET expires_at = LEAST($1, absolute_expires_at) \
         WHERE id = $2 AND absolute_expires_at > $3 \
         RETURNING expires_at",
    )
    .bind(wanted)
    .bind(user.session_id)
    .bind(stamp)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let Some(expires_at) = stored_expires else {
        return Err(DomainError::unauthenticated(SESSION_ENDED_MESSAGE));
    };

    let ctx = user.action_context(request_id, None);
    let user_id_str = user.user_id.to_string();
    record_audit(
        &mut *tx,
        &ctx,
        "auth.refresh",
        "user_account",
        Some(&user_id_str),
        None,
    )
    .await?;
    tx.commit().await.map_err(map_db_err)?;

    let renewed = AuthenticatedUser {
        user_id: user.user_id,
        clinic_id: user.clinic_id,
        role: user.role,
        display_name: user.display_name.clone(),
        clinic_name: user.clinic_name.clone(),
        session_id: user.session_id,
        expires_at: to_vn(expires_at),
        absolute_expires_at: user.absolute_expires_at,
    };

    let claims = SessionJwtClaims::new(user.user_id, user.session_id, stamp, expires_at);
    let token = encode_session_jwt(secret, &claims)
        .map_err(|_| DomainError::internal("Không thể ký token phiên đăng nhập."))?;

    Ok(LoginResult {
        token,
        user: renewed,
        max_age_seconds: max_age_seconds(stamp, expires_at),
    })
}

/// Revoke the current session row on logout and record `auth.logout` in the same transaction.
pub async fn revoke_session(
    state: &CrmHttpState,
    user: &AuthenticatedUser,
    request_id: Option<String>,
) -> DomainResult<()> {
    let mut tx = state.pool.begin().await.map_err(map_db_err)?;
    sqlx::query("DELETE FROM clinic.auth_session WHERE id = $1")
        .bind(user.session_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let ctx = user.action_context(request_id, None);
    let user_id_str = user.user_id.to_string();
    record_audit(
        &mut *tx,
        &ctx,
        "auth.logout",
        "user_account",
        Some(&user_id_str),
        None,
    )
    .await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(())
}

/// Signed-in staff member changes their own password: keeps `keep_session_id` alive by rebinding
/// its `password_fingerprint` and revokes every other session of this user.
pub async fn change_password(
    state: &CrmHttpState,
    ctx: &ActionContext,
    current_password: &str,
    new_password: &str,
    keep_session_id: Option<Uuid>,
) -> DomainResult<()> {
    if ctx.actor_type != ActorType::User {
        return Err(DomainError::unauthenticated(NOT_SIGNED_IN_MESSAGE));
    }
    let Some(actor_id) = ctx.actor_user_id else {
        return Err(DomainError::unauthenticated(NOT_SIGNED_IN_MESSAGE));
    };
    if current_password.len() > 1024 || new_password.len() > 1024 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let stored_opt: Option<Option<String>> = sqlx::query_scalar(
        "SELECT password_hash FROM clinic.user_account WHERE id = $1 AND clinic_id = $2",
    )
    .bind(actor_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(map_db_err)?;

    let user_exists = stored_opt.is_some();
    let stored_hash = stored_opt.flatten();

    let current_ok = verify_password_blocking(
        user_exists,
        stored_hash.clone(),
        current_password.to_string(),
    )
    .await?;
    if !user_exists || !current_ok {
        return Err(DomainError::unauthenticated(WRONG_CURRENT_PASSWORD_MESSAGE));
    }

    if new_password.len() < MIN_PASSWORD_LENGTH {
        return Err(DomainError::validation_failed(
            TOO_SHORT_NEW_PASSWORD_MESSAGE,
        ));
    }

    let same_as_old =
        verify_password_blocking(true, stored_hash, new_password.to_string()).await?;
    if same_as_old {
        return Err(DomainError::validation_failed(SAME_AS_OLD_PASSWORD_MESSAGE));
    }

    let new_hash = hash_password_blocking(new_password.to_string()).await?;
    let new_fp = fingerprint(Some(&new_hash));

    let mut tx = state.pool.begin().await.map_err(map_db_err)?;
    sqlx::query(
        "UPDATE clinic.user_account \
         SET password_hash = $1, version = version + 1 \
         WHERE id = $2 AND clinic_id = $3",
    )
    .bind(&new_hash)
    .bind(actor_id)
    .bind(ctx.clinic_id)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if let Some(keep) = keep_session_id {
        sqlx::query("DELETE FROM clinic.auth_session WHERE user_id = $1 AND id <> $2")
            .bind(actor_id)
            .bind(keep)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;

        sqlx::query("UPDATE clinic.auth_session SET password_fingerprint = $1 WHERE id = $2")
            .bind(&new_fp)
            .bind(keep)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;
    } else {
        sqlx::query("DELETE FROM clinic.auth_session WHERE user_id = $1")
            .bind(actor_id)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;
    }

    let actor_id_str = actor_id.to_string();
    record_audit(
        &mut *tx,
        ctx,
        "auth.change_password",
        "user_account",
        Some(&actor_id_str),
        None,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(())
}

/// Owner resets another staff account's password (`admin.users`) and revokes ALL of that user's sessions.
pub async fn set_password(
    state: &CrmHttpState,
    ctx: &ActionContext,
    user_id: Uuid,
    new_password: &str,
) -> DomainResult<()> {
    require(ctx, Permission::AdminUsers)?;
    if ctx.actor_user_id == Some(user_id) {
        return Err(DomainError::validation_failed(RESET_OWN_PASSWORD_MESSAGE));
    }
    if new_password.len() > 1024 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if new_password.len() < MIN_PASSWORD_LENGTH {
        return Err(DomainError::validation_failed(
            TOO_SHORT_NEW_PASSWORD_MESSAGE,
        ));
    }

    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM clinic.user_account \
         WHERE id = $1 AND clinic_id = $2 AND role = ANY($3)",
    )
    .bind(user_id)
    .bind(ctx.clinic_id)
    .bind(STAFF_ROLE_NAMES)
    .fetch_optional(&state.pool)
    .await
    .map_err(map_db_err)?;

    if exists.is_none() {
        return Err(DomainError::not_found(USER_NOT_FOUND_MESSAGE));
    }

    let new_hash = hash_password_blocking(new_password.to_string()).await?;

    let mut tx = state.pool.begin().await.map_err(map_db_err)?;
    let updated = sqlx::query(
        "UPDATE clinic.user_account \
         SET password_hash = $1, version = version + 1 \
         WHERE id = $2 AND clinic_id = $3 AND role = ANY($4)",
    )
    .bind(&new_hash)
    .bind(user_id)
    .bind(ctx.clinic_id)
    .bind(STAFF_ROLE_NAMES)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if updated.rows_affected() == 0 {
        return Err(DomainError::not_found(USER_NOT_FOUND_MESSAGE));
    }

    sqlx::query("DELETE FROM clinic.auth_session WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

    let user_id_str = user_id.to_string();
    record_audit(
        &mut *tx,
        ctx,
        "auth.reset_password",
        "user_account",
        Some(&user_id_str),
        None,
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    Ok(())
}

/// List staff accounts of the caller's clinic (`admin.users.read`), ordered A-Z by `display_name`.
pub async fn list_staff(
    state: &CrmHttpState,
    ctx: &ActionContext,
    q: Option<&str>,
    role: Option<Role>,
    active: Option<bool>,
    limit: i64,
    offset: i64,
) -> DomainResult<Page<StaffUserOut>> {
    require(ctx, Permission::AdminUsersRead)?;

    if !(1..=200).contains(&limit) || offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(raw_q) = q {
        if raw_q.chars().count() > 100 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }

    let role_filter = role.map(Role::as_str);
    let needle = q.map(str::trim).filter(|s| !s.is_empty());
    let like_pattern = needle.map(|s| format!("%{}%", escape_like(s)));

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM clinic.user_account \
         WHERE clinic_id = $1 \
           AND role = ANY($2) \
           AND ($3::text IS NULL OR role = $3) \
           AND ($4::boolean IS NULL OR active = $4) \
           AND ($5::text IS NULL OR display_name ILIKE $5 ESCAPE '\\' OR email ILIKE $5 ESCAPE '\\')",
    )
    .bind(ctx.clinic_id)
    .bind(STAFF_ROLE_NAMES)
    .bind(role_filter)
    .bind(active)
    .bind(like_pattern.as_deref())
    .fetch_one(&state.pool)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<StaffRow> = sqlx::query_as(
        "SELECT id, display_name, email, role, active, last_login_at, created_at, version \
         FROM clinic.user_account \
         WHERE clinic_id = $1 \
           AND role = ANY($2) \
           AND ($3::text IS NULL OR role = $3) \
           AND ($4::boolean IS NULL OR active = $4) \
           AND ($5::text IS NULL OR display_name ILIKE $5 ESCAPE '\\' OR email ILIKE $5 ESCAPE '\\') \
         ORDER BY lower(display_name), id \
         LIMIT $6 OFFSET $7",
    )
    .bind(ctx.clinic_id)
    .bind(STAFF_ROLE_NAMES)
    .bind(role_filter)
    .bind(active)
    .bind(like_pattern.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await
    .map_err(map_db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(row.into_out()?);
    }
    Ok(Page::new(items, total, limit, offset))
}

/// Owner creates a new staff account (`admin.users`).
pub async fn create_staff(
    state: &CrmHttpState,
    ctx: &ActionContext,
    payload: StaffUserCreate,
) -> DomainResult<StaffUserOut> {
    require(ctx, Permission::AdminUsers)?;

    let display_len = payload.display_name.chars().count();
    if display_len == 0 || display_len > 120 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if !is_valid_email(&payload.email) || payload.password.len() > 1024 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if !payload.role.is_staff() {
        return Err(DomainError::validation_failed(NOT_A_STAFF_ROLE_MESSAGE));
    }
    if payload.password.len() < MIN_PASSWORD_LENGTH {
        return Err(DomainError::validation_failed(TOO_SHORT_PASSWORD_MESSAGE));
    }

    let email = payload.email.to_lowercase();
    let password_hash = hash_password_blocking(payload.password).await?;

    let mut tx = state.pool.begin().await.map_err(map_db_err)?;
    let inserted = sqlx::query_as::<_, StaffRow>(
        "INSERT INTO clinic.user_account \
            (clinic_id, email, display_name, role, password_hash, active) \
         VALUES ($1, $2, $3, $4, $5, TRUE) \
         RETURNING id, display_name, email, role, active, last_login_at, created_at, version",
    )
    .bind(ctx.clinic_id)
    .bind(&email)
    .bind(&payload.display_name)
    .bind(payload.role.as_str())
    .bind(&password_hash)
    .fetch_one(&mut *tx)
    .await;

    let row = match inserted {
        Ok(r) => r,
        Err(err) if is_unique_violation(&err) => {
            return Err(DomainError::invalid_state(DUPLICATE_EMAIL_MESSAGE));
        }
        Err(err) => return Err(map_db_err(err)),
    };

    let mut details = JsonObject::new();
    details.insert("role".to_string(), json!(row.role.as_str()));
    let row_id_str = row.id.to_string();
    record_audit(
        &mut *tx,
        ctx,
        "user.create",
        "user_account",
        Some(&row_id_str),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    row.into_out()
}

/// Owner renames, re-roles, locks, or unlocks a staff account (`admin.users`).
///
/// Guards:
/// - Optimistic locking by `version` (409 `version_conflict`)
/// - Owner cannot lock or re-role their own account (422)
/// - Active owners are locked `FOR UPDATE` in deterministic `id` order so the clinic can never
///   lose its last active owner (422)
/// - Locking or changing a role revokes all sessions of that user in the same transaction
pub async fn update_staff(
    state: &CrmHttpState,
    ctx: &ActionContext,
    user_id: Uuid,
    payload: StaffUserUpdate,
) -> DomainResult<StaffUserOut> {
    require(ctx, Permission::AdminUsers)?;

    if payload.version < 1 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref name) = payload.display_name {
        let len = name.chars().count();
        if len == 0 || len > 120 {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if payload.display_name.is_none() && payload.role.is_none() && payload.active.is_none() {
        return Err(DomainError::validation_failed(NOTHING_TO_CHANGE_MESSAGE));
    }
    if let Some(role) = payload.role {
        if !role.is_staff() {
            return Err(DomainError::validation_failed(NOT_A_STAFF_ROLE_MESSAGE));
        }
    }

    let mut tx = state.pool.begin().await.map_err(map_db_err)?;

    let active_owners: Vec<Uuid> = if payload.role.is_some() || payload.active.is_some() {
        sqlx::query_scalar(
            "SELECT id FROM clinic.user_account \
             WHERE clinic_id = $1 AND role = 'owner' AND active = TRUE \
             ORDER BY id \
             FOR UPDATE",
        )
        .bind(ctx.clinic_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_db_err)?
    } else {
        Vec::new()
    };

    let row: Option<StaffRow> = sqlx::query_as(
        "SELECT id, display_name, email, role, active, last_login_at, created_at, version \
         FROM clinic.user_account \
         WHERE id = $1 AND clinic_id = $2 AND role = ANY($3) \
         FOR UPDATE",
    )
    .bind(user_id)
    .bind(ctx.clinic_id)
    .bind(STAFF_ROLE_NAMES)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let Some(row) = row else {
        return Err(DomainError::not_found(USER_NOT_FOUND_MESSAGE));
    };

    if row.version != payload.version {
        return Err(DomainError::version_conflict(VERSION_CONFLICT_MESSAGE)
            .with_detail("current_version", json!(row.version)));
    }

    let mut next_display_name = row.display_name.clone();
    let mut next_role = Role::from_str(&row.role)
        .map_err(|_| DomainError::internal("Vai trò người dùng trong dữ liệu không hợp lệ."))?;
    let mut next_active = row.active;

    let mut changed: Vec<&'static str> = Vec::new();
    let mut details = JsonObject::new();
    let mut revoke = false;

    if let Some(ref wanted_name) = payload.display_name {
        if wanted_name != &row.display_name {
            next_display_name = wanted_name.clone();
            changed.push("display_name");
        }
    }
    if let Some(wanted_role) = payload.role {
        if wanted_role != next_role {
            if ctx.actor_user_id == Some(row.id) {
                return Err(DomainError::validation_failed(
                    CANNOT_CHANGE_OWN_ACCESS_MESSAGE,
                ));
            }
            details.insert("role_from".to_string(), json!(next_role.as_str()));
            details.insert("role_to".to_string(), json!(wanted_role.as_str()));
            next_role = wanted_role;
            changed.push("role");
            revoke = true;
        }
    }
    if let Some(wanted_active) = payload.active {
        if wanted_active != row.active {
            if ctx.actor_user_id == Some(row.id) && !wanted_active {
                return Err(DomainError::validation_failed(
                    CANNOT_CHANGE_OWN_ACCESS_MESSAGE,
                ));
            }
            next_active = wanted_active;
            details.insert("active".to_string(), json!(wanted_active));
            changed.push("active");
            if !wanted_active {
                revoke = true;
            }
        }
    }

    if changed.is_empty() {
        tx.commit().await.map_err(map_db_err)?;
        return row.into_out();
    }

    let stays_owner = next_role == Role::Owner && next_active;
    if active_owners.contains(&row.id)
        && !stays_owner
        && !active_owners.iter().any(|&other| other != row.id)
    {
        return Err(DomainError::validation_failed(LAST_OWNER_MESSAGE));
    }

    let updated: Option<StaffRow> = sqlx::query_as(
        "UPDATE clinic.user_account \
         SET display_name = $1, role = $2, active = $3, version = version + 1 \
         WHERE id = $4 AND clinic_id = $5 AND version = $6 \
         RETURNING id, display_name, email, role, active, last_login_at, created_at, version",
    )
    .bind(&next_display_name)
    .bind(next_role.as_str())
    .bind(next_active)
    .bind(row.id)
    .bind(ctx.clinic_id)
    .bind(payload.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let Some(updated) = updated else {
        return Err(DomainError::version_conflict(VERSION_CONFLICT_MESSAGE));
    };

    if revoke {
        sqlx::query("DELETE FROM clinic.auth_session WHERE user_id = $1")
            .bind(updated.id)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;
    }

    details.insert("changed_fields".to_string(), json!(changed));
    details.insert("sessions_revoked".to_string(), json!(revoke));
    let updated_id_str = updated.id.to_string();
    record_audit(
        &mut *tx,
        ctx,
        "user.update",
        "user_account",
        Some(&updated_id_str),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    updated.into_out()
}

fn max_age_seconds(stamp: DateTime<Utc>, expires_at: DateTime<Utc>) -> i64 {
    (expires_at - stamp).num_seconds().max(0)
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn is_valid_email(raw: &str) -> bool {
    if raw.len() < 3 || raw.len() > 254 {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if raw.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((host, tld)) = domain.split_once('.') else {
        return false;
    };
    !host.is_empty() && !tld.is_empty()
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db_err| db_err.code())
        .as_deref()
        == Some("23505")
}

fn map_db_err(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "database operation failed in crm-auth-http");
    DomainError::internal("Lỗi hệ thống. Vui lòng thử lại.")
}

async fn verify_and_maybe_rehash(
    user_exists: bool,
    stored_hash: Option<String>,
    plain: String,
) -> DomainResult<(bool, Option<String>)> {
    tokio::task::spawn_blocking(move || -> DomainResult<(bool, Option<String>)> {
        if !user_exists {
            burn_verification_time(&plain);
            return Ok((false, None));
        }
        let ok = verify_password(stored_hash.as_deref(), &plain);
        if !ok {
            return Ok((false, None));
        }
        let upgraded = if stored_hash.as_deref().is_some_and(needs_rehash) {
            let rehashed = hash_password(&plain)
                .map_err(|_| DomainError::internal("Không thể cập nhật mật khẩu."))?;
            Some(rehashed)
        } else {
            None
        };
        Ok((true, upgraded))
    })
    .await
    .map_err(|_| DomainError::internal("Lỗi hệ thống. Vui lòng thử lại."))?
}

async fn verify_password_blocking(
    user_exists: bool,
    stored_hash: Option<String>,
    plain: String,
) -> DomainResult<bool> {
    tokio::task::spawn_blocking(move || {
        if !user_exists {
            burn_verification_time(&plain);
            return false;
        }
        verify_password(stored_hash.as_deref(), &plain)
    })
    .await
    .map_err(|_| DomainError::internal("Lỗi hệ thống. Vui lòng thử lại."))
}

async fn hash_password_blocking(plain: String) -> DomainResult<String> {
    tokio::task::spawn_blocking(move || {
        hash_password(&plain).map_err(|_| DomainError::internal("Không thể mã hóa mật khẩu."))
    })
    .await
    .map_err(|_| DomainError::internal("Lỗi hệ thống. Vui lòng thử lại."))?
}
