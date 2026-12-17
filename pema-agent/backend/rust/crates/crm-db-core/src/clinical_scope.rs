//! Record-level clinical scope and staff display-name lookups shared by Patient 360 tabs.
//!
//! 1:1 Rust port of `pema/clinic/actions/_clinical_scope.py`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult, ErrorCode};
use crm_contracts::patients::ConsentKind;
use crm_contracts::{is_role, ActionContext, Role};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Row};
use uuid::Uuid;

use crate::common::map_db_err;
use crate::scope::require_patient_access;

/// Roles that record clinical sessions and view clinical photos regardless of media consent.
pub const CLINICIAN_ROLES: &[Role] = &[Role::Doctor, Role::Owner];

pub const ASSIGNMENT_SCOPE_DENIED_MESSAGE: &str =
    "Hồ sơ này không thuộc người bệnh bạn phụ trách.";

/// Return 403 when `ctx` may not open a patient's clinical tabs:
/// - `cs_staff`: only patients whose `cs_owner_id` equals `ctx.actor_user_id`
///   (`details: {"scope": "assignment"}`);
/// - `doctor`: only own or scheduled patients (`require_patient_access`);
/// - other roles holding the permission (e.g. `owner`): unrestricted within the clinic.
pub async fn require_clinical_scope<'e, E>(
    executor: E,
    ctx: &ActionContext,
    patient_id: Uuid,
    patient_cs_owner_id: Option<Uuid>,
) -> DomainResult<()>
where
    E: PgExecutor<'e>,
{
    if is_role(ctx, &[Role::CsStaff]) {
        if ctx.actor_user_id.is_none() || patient_cs_owner_id != ctx.actor_user_id {
            let mut details = JsonObject::new();
            details.insert("scope".to_string(), serde_json::json!("assignment"));
            return Err(DomainError::with_details(
                ErrorCode::Forbidden,
                ASSIGNMENT_SCOPE_DENIED_MESSAGE,
                details,
            ));
        }
        return Ok(());
    }
    require_patient_access(executor, ctx, patient_id).await
}

/// Active `media` consent row returned by [`current_media_consent`].
#[derive(Debug, Clone)]
pub struct MediaConsentRow {
    pub id: Uuid,
    pub granted: bool,
    pub granted_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub source: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for MediaConsentRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            granted: row.try_get("granted")?,
            granted_at: row.try_get("granted_at")?,
            revoked_at: row.try_get("revoked_at")?,
            source: row.try_get("source")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// Newest `media` consent row of the patient when it is an active grant, otherwise `None`.
pub async fn current_media_consent<'e, E>(
    executor: E,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<Option<MediaConsentRow>>
where
    E: PgExecutor<'e>,
{
    let newest: Option<MediaConsentRow> = sqlx::query_as(
        r#"
        SELECT id, granted, granted_at, revoked_at, source, created_at
        FROM clinic.consent
        WHERE clinic_id = $1
          AND patient_id = $2
          AND kind = $3
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(ConsentKind::Media.as_str())
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    Ok(newest.filter(|row| row.granted && row.revoked_at.is_none()))
}

struct UserNameRow {
    id: Uuid,
    display_name: String,
}

impl<'r> FromRow<'r, PgRow> for UserNameRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            display_name: row.try_get("display_name")?,
        })
    }
}

/// Load `display_name` values for the requested `user_ids` from `clinic.user_account` in one query.
pub async fn names_of<'e, E, I>(
    executor: E,
    clinic_id: Uuid,
    user_ids: I,
) -> DomainResult<HashMap<Uuid, String>>
where
    E: PgExecutor<'e>,
    I: IntoIterator<Item = Uuid>,
{
    let wanted: Vec<Uuid> = user_ids
        .into_iter()
        .collect::<HashSet<Uuid>>()
        .into_iter()
        .collect();
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }

    let rows: Vec<UserNameRow> = sqlx::query_as(
        r#"
        SELECT id, display_name
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND id = ANY($2)
        "#,
    )
    .bind(clinic_id)
    .bind(&wanted)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)?;

    Ok(rows.into_iter().map(|r| (r.id, r.display_name)).collect())
}
