//! Auth DTOs and [`AuthenticatedUser`].
//!
//! Mirror 1:1 of `pema_contracts.auth` and `pema.api.dashboard_auth.AuthenticatedUser`.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::actions::{ActionContext, ActionSource};
use crate::common::VnDatetime;
use crate::roles::{ActorType, Permission, Role};

/// Verified staff user session loaded from the cookie JWT + `clinic.auth_session` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedUser {
    pub user_id: Uuid,
    pub clinic_id: Uuid,
    pub role: Role,
    pub display_name: String,
    pub clinic_name: String,
    pub session_id: Uuid,
    #[serde(with = "crate::common::vn_datetime")]
    pub expires_at: VnDatetime,
    /// Hard ceiling of this session (SEC-24): `expires_at` never goes past it.
    #[serde(with = "crate::common::vn_datetime")]
    pub absolute_expires_at: VnDatetime,
}

impl AuthenticatedUser {
    pub fn summary(&self) -> UserSummary {
        UserSummary {
            id: self.user_id,
            display_name: self.display_name.clone(),
            role: self.role,
            clinic_id: self.clinic_id,
            clinic_name: self.clinic_name.clone(),
        }
    }

    pub fn session_info(&self) -> SessionInfo {
        SessionInfo {
            user: self.summary(),
            expires_at: self.expires_at,
        }
    }

    pub fn action_context(
        &self,
        request_id: Option<String>,
        idempotency_key: Option<String>,
    ) -> ActionContext {
        ActionContext {
            clinic_id: self.clinic_id,
            actor_type: ActorType::User,
            actor_user_id: Some(self.user_id),
            actor_role: Some(self.role),
            source: ActionSource::Ui,
            request_id,
            idempotency_key,
        }
    }
}

/// Sign-in of a staff member (single tenant: no clinic field).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("email", &self.email)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// A signed-in user changes their own password (`POST /auth/password`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

impl fmt::Debug for ChangePasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangePasswordRequest")
            .field("current_password", &"[REDACTED]")
            .field("new_password", &"[REDACTED]")
            .finish()
    }
}

/// The owner sets a new password for another staff account (`POST /admin/users/{user_id}/password`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResetPasswordRequest {
    pub new_password: String,
}

impl fmt::Debug for ResetPasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPasswordRequest")
            .field("new_password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: Uuid,
    pub display_name: String,
    pub role: Role,
    pub clinic_id: Uuid,
    pub clinic_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub user: UserSummary,
    #[serde(with = "crate::common::vn_datetime")]
    pub expires_at: VnDatetime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeResponse {
    pub user: UserSummary,
    pub permissions: Vec<Permission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsResponse {
    pub role: Role,
    pub permissions: Vec<Permission>,
}

/// Short-lived EdDSA JWT (`aud = pema-agent`) minted for the clinic web server to call the agent.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTokenResponse {
    pub token: String,
    #[serde(with = "crate::common::vn_datetime")]
    pub expires_at: VnDatetime,
}

impl fmt::Debug for AgentTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentTokenResponse")
            .field("token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Public JWK entry (RFC 7517) for Ed25519 signing keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicJwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub kid: String,
    #[serde(rename = "use")]
    pub use_: String,
    pub alg: String,
}

/// Public key set returned by `GET /.well-known/jwks.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwksResponse {
    pub keys: Vec<PublicJwk>,
}

/// One staff account of the clinic (`GET /admin/users`). Never carries a password or hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaffUserOut {
    pub id: Uuid,
    pub display_name: String,
    pub email: String,
    pub role: Role,
    pub active: bool,
    #[serde(default, with = "crate::common::opt_vn_datetime")]
    pub last_login_at: Option<VnDatetime>,
    #[serde(with = "crate::common::vn_datetime")]
    pub created_at: VnDatetime,
    pub version: i32,
}

/// Owner creates a staff account (`POST /admin/users`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaffUserCreate {
    pub display_name: String,
    pub email: String,
    pub role: Role,
    pub password: String,
}

impl fmt::Debug for StaffUserCreate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaffUserCreate")
            .field("display_name", &self.display_name)
            .field("email", &self.email)
            .field("role", &self.role)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Owner edits a staff account (`PATCH /admin/users/{user_id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaffUserUpdate {
    pub version: i32,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub role: Option<Role>,
    #[serde(default)]
    pub active: Option<bool>,
}

/// A colleague a task or patient can be assigned to (`GET /staff/assignable`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignableStaffOut {
    pub id: Uuid,
    pub name: String,
    pub role: Role,
}
