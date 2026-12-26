//! Postgres queries and handlers for `clinic.hub_crm_link`, `clinic.patient_channel`,
//! `clinic.patient`, `clinic.appointment`, and `clinic.hub_photo_push`.

use chrono::{DateTime, Utc};
use crm_auth_http::CrmHttpState;
use crm_contracts::common::{to_vn, JsonObject};
use crm_contracts::ActionContext;
use crm_db_core::{
    audit, can_open_patient, doctor_scope_user_id, load_patient_tx, map_db_err,
    require_patient_access, ClinicDb, FREE_APPOINTMENT_STATUSES,
};
use crm_hub_types::{
    PemaHubCrmAppointmentSummary, PemaHubCrmLink, PemaHubCrmLinkView, PemaHubCrmPatientSummary,
    PemaHubProvider, PemaHubPushRecord,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::{HubSocialError, SocialResult};
use crate::rbac;

const MAX_ACCOUNT_KEY_CHARS: usize = 200;
const MAX_THREAD_ID_CHARS: usize = 300;
const MAX_LABEL_CHARS: usize = 200;
const MAX_PATIENT_CHANNEL_LEN: usize = 64;
const MAX_PATIENT_EXTERNAL_ID_LEN: usize = 128;
const MAX_ALL_ROWS: i64 = 500;
const MAX_PATIENT_APPOINTMENTS: i64 = 50;
const MAX_PATIENT_PUSHES: i64 = 100;

/// Doctor visibility predicate on patient alias `p` (`$2` = doctor uuid or NULL; `$3` = free statuses).
const PATIENT_VISIBLE_SQL: &str = "(
    $2::uuid IS NULL
    OR p.doctor_id = $2
    OR EXISTS (
        SELECT 1
        FROM clinic.appointment a
        WHERE a.clinic_id = p.clinic_id
          AND a.patient_id = p.id
          AND a.doctor_id = $2
          AND NOT (a.status = ANY($3))
    )
)";

/// Query parameters for `GET /hub/crm-link`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCrmLinkQuery {
    #[serde(default, alias = "account_key")]
    pub account_key: Option<String>,
    #[serde(default, alias = "thread_id")]
    pub thread_id: Option<String>,
    #[serde(default, alias = "patient_id")]
    pub patient_id: Option<String>,
    #[serde(default)]
    pub all: Option<String>,
}

/// Request body for `POST /hub/crm-link`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveCrmLinkInput {
    pub action: String,
    #[serde(alias = "account_key")]
    pub account_key: String,
    #[serde(default, alias = "channel_name")]
    pub channel_name: Option<String>,
    #[serde(alias = "thread_id")]
    pub thread_id: String,
    #[serde(default, alias = "peer_name")]
    pub peer_name: Option<String>,
    #[serde(alias = "patient_id")]
    pub patient_id: String,
}

#[derive(Debug)]
struct LinkJoinedRow {
    account_key: String,
    channel_name: Option<String>,
    thread_id: String,
    peer_name: Option<String>,
    patient_id: Uuid,
    linked_at: DateTime<Utc>,
    patient_code: Option<String>,
    patient_name: Option<String>,
    phone: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for LinkJoinedRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            account_key: row.try_get("account_key")?,
            channel_name: row.try_get("channel_name")?,
            thread_id: row.try_get("thread_id")?,
            peer_name: row.try_get("peer_name")?,
            patient_id: row.try_get("patient_id")?,
            linked_at: row.try_get("linked_at")?,
            patient_code: row.try_get("patient_code")?,
            patient_name: row.try_get("patient_name")?,
            phone: row.try_get("phone")?,
        })
    }
}

impl LinkJoinedRow {
    fn into_wire(self) -> PemaHubCrmLink {
        PemaHubCrmLink {
            account_key: self.account_key,
            channel_name: self.channel_name,
            thread_id: self.thread_id,
            peer_name: self.peer_name,
            patient_id: self.patient_id.to_string(),
            patient_code: self.patient_code,
            patient_name: self.patient_name,
            phone: self.phone,
            linked_at: to_vn(self.linked_at).to_rfc3339(),
        }
    }
}

#[derive(Debug)]
struct PatientSummaryRow {
    id: Uuid,
    code: String,
    full_name: String,
    phone: Option<String>,
    gender: String,
    doctor_name: Option<String>,
    source: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for PatientSummaryRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            full_name: row.try_get("full_name")?,
            phone: row.try_get("phone")?,
            gender: row.try_get("gender")?,
            doctor_name: row.try_get("doctor_name")?,
            source: row.try_get("source")?,
        })
    }
}

impl PatientSummaryRow {
    fn into_wire(self) -> PemaHubCrmPatientSummary {
        PemaHubCrmPatientSummary {
            id: self.id.to_string(),
            code: self.code,
            full_name: self.full_name,
            phone: self.phone,
            gender: Some(self.gender),
            doctor_name: self.doctor_name,
            source: self.source,
        }
    }
}

#[derive(Debug)]
struct AppointmentSummaryRow {
    id: Uuid,
    starts_at: DateTime<Utc>,
    duration_min: i32,
    status: String,
    doctor_id: Option<Uuid>,
    room_id: Option<Uuid>,
    note: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for AppointmentSummaryRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            starts_at: row.try_get("starts_at")?,
            duration_min: row.try_get("duration_min")?,
            status: row.try_get("status")?,
            doctor_id: row.try_get("doctor_id")?,
            room_id: row.try_get("room_id")?,
            note: row.try_get("note")?,
        })
    }
}

impl AppointmentSummaryRow {
    fn into_wire(self) -> PemaHubCrmAppointmentSummary {
        PemaHubCrmAppointmentSummary {
            id: self.id.to_string(),
            starts_at: to_vn(self.starts_at).to_rfc3339(),
            duration_min: self.duration_min,
            status: self.status,
            doctor_id: self.doctor_id.map(|id| id.to_string()),
            room_id: self.room_id.map(|id| id.to_string()),
            note: self.note,
        }
    }
}

#[derive(Debug)]
pub struct PushDbRow {
    pub id: Uuid,
    pub account_key: String,
    pub thread_id: String,
    pub patient_id: Uuid,
    pub media_id: Uuid,
    pub caption: Option<String>,
    pub purpose: Option<String>,
    pub status: String,
    pub pushed_at: DateTime<Utc>,
    pub pema_message_id: Option<String>,
    pub pema_photo_id: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for PushDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            account_key: row.try_get("account_key")?,
            thread_id: row.try_get("thread_id")?,
            patient_id: row.try_get("patient_id")?,
            media_id: row.try_get("media_id")?,
            caption: row.try_get("caption")?,
            purpose: row.try_get("purpose")?,
            status: row.try_get("status")?,
            pushed_at: row.try_get("pushed_at")?,
            pema_message_id: row.try_get("pema_message_id")?,
            pema_photo_id: row.try_get("pema_photo_id")?,
        })
    }
}

impl PushDbRow {
    pub fn into_wire(self) -> PemaHubPushRecord {
        PemaHubPushRecord {
            id: self.id.to_string(),
            account_key: self.account_key,
            thread_id: self.thread_id,
            patient_id: self.patient_id.to_string(),
            media_id: self.media_id.to_string(),
            caption: self.caption,
            purpose: self.purpose,
            status: self.status,
            pushed_at: to_vn(self.pushed_at).to_rfc3339(),
            pema_message_id: self.pema_message_id,
            pema_photo_id: self.pema_photo_id,
        }
    }
}

/// Validate `<provider>:<id>` where `<provider>` is one of `facebook | pancake | tiktok | zalo`.
pub fn validate_account_key(raw: &str) -> SocialResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_ACCOUNT_KEY_CHARS
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(HubSocialError::invalid("Mã kênh không hợp lệ."));
    }
    let Some((provider, id)) = trimmed.split_once(':') else {
        return Err(HubSocialError::invalid("Mã kênh phải có dạng <nền_tảng>:<id>."));
    };
    if PemaHubProvider::parse(provider).is_none() || id.is_empty() {
        return Err(HubSocialError::invalid("Mã kênh không hợp lệ."));
    }
    Ok(trimmed.to_string())
}

/// Validate a non-empty conversation `threadId`.
pub fn validate_thread_id(raw: &str) -> SocialResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_THREAD_ID_CHARS
        || trimmed.contains('\0')
    {
        return Err(HubSocialError::invalid("Mã hội thoại không hợp lệ."));
    }
    Ok(trimmed.to_string())
}

/// Clean an optional display label (`channelName` / `peerName`).
pub fn clean_optional_label(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_LABEL_CHARS).collect())
}

/// Derive a stable `clinic.patient_channel.channel` value (guaranteed 1..=64 chars).
pub fn patient_channel_name(account_key: &str) -> String {
    if account_key.chars().count() <= MAX_PATIENT_CHANNEL_LEN {
        return account_key.to_string();
    }
    let provider = account_key.split(':').next().unwrap_or("hub");
    let hash = hex::encode(Sha256::digest(account_key.as_bytes()));
    format!("{provider}:{}", &hash[..16])
}

/// Derive a stable `clinic.patient_channel.external_id` value (guaranteed 1..=128 chars).
pub fn patient_channel_external_id(thread_id: &str) -> String {
    if thread_id.chars().count() <= MAX_PATIENT_EXTERNAL_ID_LEN {
        return thread_id.to_string();
    }
    let hash = hex::encode(Sha256::digest(thread_id.as_bytes()));
    format!("sha256:{hash}")
}

/// Count `clinic.hub_crm_link` rows visible to the caller (used by `GET /hub/state`).
pub async fn count_visible_links(state: &CrmHttpState, ctx: &ActionContext) -> SocialResult<i32> {
    let doctor = doctor_scope_user_id(ctx);
    let sql = format!(
        "SELECT COUNT(*) \
         FROM clinic.hub_crm_link l \
         JOIN clinic.patient p \
           ON p.clinic_id = l.clinic_id AND p.id = l.patient_id \
         WHERE l.clinic_id = $1 AND {PATIENT_VISIBLE_SQL}"
    );
    let count: i64 = sqlx::query_scalar(&sql)
        .bind(state.clinic_id)
        .bind(doctor)
        .bind(&FREE_APPOINTMENT_STATUSES[..])
        .fetch_one(&state.pool)
        .await
        .map_err(map_db_err)?;
    Ok(i32::try_from(count).unwrap_or(i32::MAX))
}

/// Upsert both `clinic.hub_crm_link` and `clinic.patient_channel` inside the caller's transaction.
pub async fn upsert_link_and_channel_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    account_key: &str,
    channel_name: Option<&str>,
    thread_id: &str,
    peer_name: Option<&str>,
    patient_id: Uuid,
) -> SocialResult<DateTime<Utc>> {
    // Prevent a doctor from re-assigning a thread currently linked to a patient outside their scope.
    let existing_patient: Option<Uuid> = sqlx::query_scalar(
        "SELECT patient_id \
         FROM clinic.hub_crm_link \
         WHERE clinic_id = $1 AND account_key = $2 AND thread_id = $3 \
         FOR UPDATE",
    )
    .bind(ctx.clinic_id)
    .bind(account_key)
    .bind(thread_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    if let Some(prev_patient_id) = existing_patient {
        if prev_patient_id != patient_id {
            require_patient_access(&mut **tx, ctx, prev_patient_id).await?;
        }
    }

    let linked_at: DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO clinic.hub_crm_link ( \
             clinic_id, account_key, channel_name, thread_id, peer_name, patient_id, linked_at \
         ) \
         VALUES ($1, $2, $3, $4, $5, $6, now()) \
         ON CONFLICT (clinic_id, account_key, thread_id) DO UPDATE \
         SET channel_name = COALESCE(EXCLUDED.channel_name, clinic.hub_crm_link.channel_name), \
             peer_name = COALESCE(EXCLUDED.peer_name, clinic.hub_crm_link.peer_name), \
             patient_id = EXCLUDED.patient_id, \
             linked_at = now() \
         RETURNING linked_at",
    )
    .bind(ctx.clinic_id)
    .bind(account_key)
    .bind(channel_name)
    .bind(thread_id)
    .bind(peer_name)
    .bind(patient_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let channel = patient_channel_name(account_key);
    let external_id = patient_channel_external_id(thread_id);
    sqlx::query(
        "INSERT INTO clinic.patient_channel (clinic_id, channel, external_id, patient_id) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (clinic_id, channel, external_id) DO UPDATE \
         SET patient_id = EXCLUDED.patient_id",
    )
    .bind(ctx.clinic_id)
    .bind(&channel)
    .bind(&external_id)
    .bind(patient_id)
    .execute(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("account_key".to_string(), json!(account_key));
    details.insert("thread_id".to_string(), json!(thread_id));
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    audit::record(
        tx,
        ctx,
        "hub_crm_link.link",
        "hub_crm_link",
        Some(&patient_id.to_string()),
        Some(details),
    )
    .await?;

    Ok(linked_at)
}

pub async fn load_patient_summary<'e, E>(
    executor: E,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> SocialResult<Option<PemaHubCrmPatientSummary>>
where
    E: PgExecutor<'e>,
{
    let row: Option<PatientSummaryRow> = sqlx::query_as(
        "SELECT p.id, p.code, p.full_name, p.phone, p.gender, p.source, \
                d.display_name AS doctor_name \
         FROM clinic.patient p \
         LEFT JOIN clinic.user_account d \
           ON d.clinic_id = p.clinic_id AND d.id = p.doctor_id \
         WHERE p.clinic_id = $1 AND p.id = $2",
    )
    .bind(clinic_id)
    .bind(patient_id)
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    Ok(row.map(PatientSummaryRow::into_wire))
}

async fn load_patient_appointments<'e, E>(
    executor: E,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> SocialResult<Vec<PemaHubCrmAppointmentSummary>>
where
    E: PgExecutor<'e>,
{
    let rows: Vec<AppointmentSummaryRow> = sqlx::query_as(
        "SELECT id, starts_at, duration_min, status, doctor_id, room_id, note \
         FROM clinic.appointment \
         WHERE clinic_id = $1 AND patient_id = $2 \
         ORDER BY starts_at DESC, id DESC \
         LIMIT $3",
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(MAX_PATIENT_APPOINTMENTS)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)?;

    Ok(rows.into_iter().map(AppointmentSummaryRow::into_wire).collect())
}

async fn load_patient_view<'e, E>(
    executor: E,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> SocialResult<PemaHubCrmLinkView>
where
    E: PgExecutor<'e> + Copy,
{
    let link_rows: Vec<LinkJoinedRow> = sqlx::query_as(
        "SELECT l.account_key, l.channel_name, l.thread_id, l.peer_name, l.patient_id, l.linked_at, \
                p.code AS patient_code, p.full_name AS patient_name, p.phone \
         FROM clinic.hub_crm_link l \
         JOIN clinic.patient p \
           ON p.clinic_id = l.clinic_id AND p.id = l.patient_id \
         WHERE l.clinic_id = $1 AND l.patient_id = $2 \
         ORDER BY l.linked_at DESC, l.id DESC",
    )
    .bind(clinic_id)
    .bind(patient_id)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)?;

    let patient = load_patient_summary(executor, clinic_id, patient_id).await?;
    let appointments = load_patient_appointments(executor, clinic_id, patient_id).await?;

    let push_rows: Vec<PushDbRow> = sqlx::query_as(
        "SELECT id, account_key, thread_id, patient_id, media_id, caption, purpose, \
                status, pushed_at, pema_message_id, pema_photo_id \
         FROM clinic.hub_photo_push \
         WHERE clinic_id = $1 AND patient_id = $2 \
         ORDER BY pushed_at DESC, id DESC \
         LIMIT $3",
    )
    .bind(clinic_id)
    .bind(patient_id)
    .bind(MAX_PATIENT_PUSHES)
    .fetch_all(executor)
    .await
    .map_err(map_db_err)?;

    Ok(PemaHubCrmLinkView {
        links: link_rows.into_iter().map(LinkJoinedRow::into_wire).collect(),
        patient,
        appointments,
        pushes: push_rows.into_iter().map(PushDbRow::into_wire).collect(),
    })
}

/// `GET /hub/crm-link`
pub async fn get_crm_link(
    state: &CrmHttpState,
    ctx: &ActionContext,
    query: GetCrmLinkQuery,
) -> SocialResult<PemaHubCrmLinkView> {
    rbac::require_crm_link_read(ctx)?;

    let want_all = query
        .all
        .as_deref()
        .map(str::trim)
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    if want_all {
        let doctor = doctor_scope_user_id(ctx);
        let links_sql = format!(
            "SELECT l.account_key, l.channel_name, l.thread_id, l.peer_name, l.patient_id, l.linked_at, \
                    p.code AS patient_code, p.full_name AS patient_name, p.phone \
             FROM clinic.hub_crm_link l \
             JOIN clinic.patient p \
               ON p.clinic_id = l.clinic_id AND p.id = l.patient_id \
             WHERE l.clinic_id = $1 AND {PATIENT_VISIBLE_SQL} \
             ORDER BY l.linked_at DESC, l.id DESC \
             LIMIT $4"
        );
        let link_rows: Vec<LinkJoinedRow> = sqlx::query_as(&links_sql)
            .bind(state.clinic_id)
            .bind(doctor)
            .bind(&FREE_APPOINTMENT_STATUSES[..])
            .bind(MAX_ALL_ROWS)
            .fetch_all(&state.pool)
            .await
            .map_err(map_db_err)?;

        let pushes_sql = format!(
            "SELECT hp.id, hp.account_key, hp.thread_id, hp.patient_id, hp.media_id, hp.caption, \
                    hp.purpose, hp.status, hp.pushed_at, hp.pema_message_id, hp.pema_photo_id \
             FROM clinic.hub_photo_push hp \
             JOIN clinic.patient p \
               ON p.clinic_id = hp.clinic_id AND p.id = hp.patient_id \
             WHERE hp.clinic_id = $1 AND {PATIENT_VISIBLE_SQL} \
             ORDER BY hp.pushed_at DESC, hp.id DESC \
             LIMIT $4"
        );
        let push_rows: Vec<PushDbRow> = sqlx::query_as(&pushes_sql)
            .bind(state.clinic_id)
            .bind(doctor)
            .bind(&FREE_APPOINTMENT_STATUSES[..])
            .bind(MAX_ALL_ROWS)
            .fetch_all(&state.pool)
            .await
            .map_err(map_db_err)?;

        return Ok(PemaHubCrmLinkView {
            links: link_rows.into_iter().map(LinkJoinedRow::into_wire).collect(),
            patient: None,
            appointments: Vec::new(),
            pushes: push_rows.into_iter().map(PushDbRow::into_wire).collect(),
        });
    }

    if let Some(raw_patient_id) = query.patient_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let patient_id = Uuid::parse_str(raw_patient_id)
            .map_err(|_| HubSocialError::invalid("Mã bệnh nhân không hợp lệ."))?;
        load_patient_tx(&state.pool, state.clinic_id, patient_id).await?;
        require_patient_access(&state.pool, ctx, patient_id).await?;
        return load_patient_view(&state.pool, state.clinic_id, patient_id).await;
    }

    let account_key = query
        .account_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let thread_id = query
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let (Some(ak), Some(tid)) = (account_key, thread_id) {
        let link_row: Option<LinkJoinedRow> = sqlx::query_as(
            "SELECT l.account_key, l.channel_name, l.thread_id, l.peer_name, l.patient_id, l.linked_at, \
                    p.code AS patient_code, p.full_name AS patient_name, p.phone \
             FROM clinic.hub_crm_link l \
             JOIN clinic.patient p \
               ON p.clinic_id = l.clinic_id AND p.id = l.patient_id \
             WHERE l.clinic_id = $1 AND l.account_key = $2 AND l.thread_id = $3 \
             LIMIT 1",
        )
        .bind(state.clinic_id)
        .bind(ak)
        .bind(tid)
        .fetch_optional(&state.pool)
        .await
        .map_err(map_db_err)?;

        let Some(row) = link_row else {
            return Ok(PemaHubCrmLinkView {
                links: Vec::new(),
                patient: None,
                appointments: Vec::new(),
                pushes: Vec::new(),
            });
        };

        // Doctor scope: hide linked records belonging to patients outside the doctor's scope.
        if !can_open_patient(&state.pool, ctx, row.patient_id).await? {
            return Ok(PemaHubCrmLinkView {
                links: Vec::new(),
                patient: None,
                appointments: Vec::new(),
                pushes: Vec::new(),
            });
        }

        let patient_id = row.patient_id;
        let patient = load_patient_summary(&state.pool, state.clinic_id, patient_id).await?;
        let appointments = load_patient_appointments(&state.pool, state.clinic_id, patient_id).await?;

        let push_rows: Vec<PushDbRow> = sqlx::query_as(
            "SELECT id, account_key, thread_id, patient_id, media_id, caption, purpose, \
                    status, pushed_at, pema_message_id, pema_photo_id \
             FROM clinic.hub_photo_push \
             WHERE clinic_id = $1 AND account_key = $2 AND thread_id = $3 \
             ORDER BY pushed_at DESC, id DESC \
             LIMIT $4",
        )
        .bind(state.clinic_id)
        .bind(ak)
        .bind(tid)
        .bind(MAX_PATIENT_PUSHES)
        .fetch_all(&state.pool)
        .await
        .map_err(map_db_err)?;

        return Ok(PemaHubCrmLinkView {
            links: vec![row.into_wire()],
            patient,
            appointments,
            pushes: push_rows.into_iter().map(PushDbRow::into_wire).collect(),
        });
    }

    Ok(PemaHubCrmLinkView {
        links: Vec::new(),
        patient: None,
        appointments: Vec::new(),
        pushes: Vec::new(),
    })
}

/// `POST /hub/crm-link`
pub async fn save_crm_link(
    state: &CrmHttpState,
    ctx: &ActionContext,
    input: SaveCrmLinkInput,
) -> SocialResult<PemaHubCrmLinkView> {
    rbac::require_crm_link_write(ctx)?;

    let action = input.action.trim();
    if action != "link" && action != "unlink" {
        return Err(HubSocialError::invalid("Thao tác liên kết không hợp lệ."));
    }
    let account_key = validate_account_key(&input.account_key)?;
    let thread_id = validate_thread_id(&input.thread_id)?;
    let patient_id = Uuid::parse_str(input.patient_id.trim())
        .map_err(|_| HubSocialError::invalid("Mã bệnh nhân không hợp lệ."))?;
    let channel_name = clean_optional_label(input.channel_name.as_deref());
    let peer_name = clean_optional_label(input.peer_name.as_deref());

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    load_patient_tx(&mut *tx, state.clinic_id, patient_id).await?;
    require_patient_access(&mut *tx, ctx, patient_id).await?;

    if action == "link" {
        upsert_link_and_channel_tx(
            &mut tx,
            ctx,
            &account_key,
            channel_name.as_deref(),
            &thread_id,
            peer_name.as_deref(),
            patient_id,
        )
        .await?;
    } else {
        sqlx::query(
            "DELETE FROM clinic.hub_crm_link \
             WHERE clinic_id = $1 AND account_key = $2 AND thread_id = $3 AND patient_id = $4",
        )
        .bind(state.clinic_id)
        .bind(&account_key)
        .bind(&thread_id)
        .bind(patient_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let channel = patient_channel_name(&account_key);
        let external_id = patient_channel_external_id(&thread_id);
        sqlx::query(
            "DELETE FROM clinic.patient_channel \
             WHERE clinic_id = $1 AND channel = $2 AND external_id = $3 AND patient_id = $4",
        )
        .bind(state.clinic_id)
        .bind(&channel)
        .bind(&external_id)
        .bind(patient_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let mut details = JsonObject::new();
        details.insert("account_key".to_string(), json!(&account_key));
        details.insert("thread_id".to_string(), json!(&thread_id));
        details.insert("patient_id".to_string(), json!(patient_id.to_string()));
        audit::record(
            &mut tx,
            ctx,
            "hub_crm_link.unlink",
            "hub_crm_link",
            Some(&patient_id.to_string()),
            Some(details),
        )
        .await?;
    }

    tx.commit().await.map_err(map_db_err)?;

    load_patient_view(&state.pool, state.clinic_id, patient_id).await
}
