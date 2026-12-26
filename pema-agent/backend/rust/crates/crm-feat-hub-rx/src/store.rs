//! Submission records (`clinic.hub_rx_record`): one code is sent once.

use chrono::{DateTime, Utc};
use crm_auth_http::CrmHttpState;
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::ActionContext;
use crm_db_core::{
    audit, can_open_patient, doctor_scope_user_id, load_patient_tx, map_db_err,
    require_patient_access, ClinicDb, FREE_APPOINTMENT_STATUSES,
};
use crm_hub_types::{HubList, HubRxPayload, HubRxRecord, HubRxStatus};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::portal;
use crate::validate::{self, CheckedRx};

const LIST_LIMIT: i64 = 200;

const COLUMNS: &str = "id, patient_id, code, patient_name, diagnosis_code, diagnosis_name, \
     drug_count, prescribed_at, status, portal_message, submitted_by_id, submitted_by_name, \
     payload_json, created_at, submitted_at";

/// A doctor sees the prescriptions they sent and those of the patients they may open (`$2` = the
/// doctor, NULL for the roles that see the whole clinic; `$3` = appointment statuses not counted).
const VISIBLE: &str = "rx.clinic_id = $1
      AND (
          $2::uuid IS NULL
          OR rx.submitted_by_id = $2
          OR EXISTS (
              SELECT 1
              FROM clinic.patient p
              WHERE p.clinic_id = rx.clinic_id
                AND p.id = rx.patient_id
                AND (
                    p.doctor_id = $2
                    OR EXISTS (
                        SELECT 1
                        FROM clinic.appointment a
                        WHERE a.clinic_id = p.clinic_id
                          AND a.patient_id = p.id
                          AND a.doctor_id = $2
                          AND NOT (a.status = ANY($3))
                    )
                )
          )
      )";

#[derive(Debug)]
struct RxRow {
    id: Uuid,
    patient_id: Option<Uuid>,
    code: String,
    patient_name: String,
    diagnosis_code: String,
    diagnosis_name: String,
    drug_count: i32,
    prescribed_at: DateTime<Utc>,
    status: String,
    portal_message: Option<String>,
    submitted_by_id: Option<Uuid>,
    submitted_by_name: Option<String>,
    payload_json: Json<Value>,
    created_at: DateTime<Utc>,
    submitted_at: Option<DateTime<Utc>>,
}

impl<'r> FromRow<'r, PgRow> for RxRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            code: row.try_get("code")?,
            patient_name: row.try_get("patient_name")?,
            diagnosis_code: row.try_get("diagnosis_code")?,
            diagnosis_name: row.try_get("diagnosis_name")?,
            drug_count: row.try_get("drug_count")?,
            prescribed_at: row.try_get("prescribed_at")?,
            status: row.try_get("status")?,
            portal_message: row.try_get("portal_message")?,
            submitted_by_id: row.try_get("submitted_by_id")?,
            submitted_by_name: row.try_get("submitted_by_name")?,
            payload_json: row.try_get("payload_json")?,
            created_at: row.try_get("created_at")?,
            submitted_at: row.try_get("submitted_at")?,
        })
    }
}

impl RxRow {
    fn into_record(self) -> DomainResult<HubRxRecord> {
        let unreadable = || {
            tracing::error!(record_id = %self.id, "stored prescription record is not readable");
            DomainError::internal("Không đọc được đơn thuốc đã lưu.")
        };
        let status = HubRxStatus::parse(&self.status).ok_or_else(unreadable)?;
        let mut payload: HubRxPayload =
            serde_json::from_value(self.payload_json.0.clone()).map_err(|_| unreadable())?;
        // The stored payload is what the portal gets; the CRM's own link comes from its column.
        payload.patient_id = self.patient_id;
        Ok(HubRxRecord {
            id: self.id,
            patient_id: self.patient_id,
            code: self.code,
            patient_name: self.patient_name,
            diagnosis_code: self.diagnosis_code,
            diagnosis_name: self.diagnosis_name,
            drug_count: self.drug_count,
            prescribed_at: self.prescribed_at,
            status,
            portal_message: self.portal_message,
            submitted_by_name: self.submitted_by_name,
            created_at: self.created_at,
            submitted_at: self.submitted_at,
            payload,
        })
    }
}

/// The newest records the caller may see; `total` counts all of them.
pub async fn list(state: &CrmHttpState, ctx: &ActionContext) -> DomainResult<HubList<HubRxRecord>> {
    let doctor = doctor_scope_user_id(ctx);
    let total: i64 = sqlx::query_scalar(&format!(
        "SELECT count(*) FROM clinic.hub_rx_record rx WHERE {VISIBLE}"
    ))
    .bind(state.clinic_id)
    .bind(doctor)
    .bind(&FREE_APPOINTMENT_STATUSES[..])
    .fetch_one(&state.pool)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<RxRow> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM clinic.hub_rx_record rx WHERE {VISIBLE} \
         ORDER BY rx.created_at DESC, rx.id DESC LIMIT $4"
    ))
    .bind(state.clinic_id)
    .bind(doctor)
    .bind(&FREE_APPOINTMENT_STATUSES[..])
    .bind(LIST_LIMIT)
    .fetch_all(&state.pool)
    .await
    .map_err(map_db_err)?;

    let items = rows
        .into_iter()
        .map(RxRow::into_record)
        .collect::<DomainResult<Vec<_>>>()?;
    Ok(HubList { items, total })
}

/// Check and send one prescription. Permissions are checked by the caller.
///
/// A code that was already sent, is being sent, or has an unknown outcome answers with its old
/// record and is not sent again. Only a refused one can be corrected and sent once more.
pub async fn submit(
    state: CrmHttpState,
    ctx: ActionContext,
    submitter_name: Option<String>,
    body: Value,
) -> DomainResult<HubRxRecord> {
    let checked = validate::check(&body).map_err(|errors| {
        let message = errors
            .first()
            .map_or("Đơn thuốc không hợp lệ.", |error| error.message.as_str());
        DomainError::validation_failed(message).with_detail("errors", json!(errors))
    })?;

    // In a task of its own: a client that hangs up must not leave the record at `sending` after
    // the portal has answered.
    tokio::spawn(async move { send_once(&state, &ctx, submitter_name, checked).await })
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "prescription submission task stopped");
            DomainError::internal("Chưa rõ kết quả gửi đơn. Xem lại danh sách trước khi gửi lại.")
        })?
}

async fn send_once(
    state: &CrmHttpState,
    ctx: &ActionContext,
    submitter_name: Option<String>,
    checked: CheckedRx,
) -> DomainResult<HubRxRecord> {
    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;
    if let Some(patient_id) = checked.patient_id {
        load_patient_tx(&mut *tx, state.clinic_id, patient_id).await?;
        require_patient_access(&mut *tx, ctx, patient_id).await?;
    }
    let claimed = match claim(&mut tx, ctx, submitter_name.as_deref(), &checked).await? {
        Claim::Mine(id) => id,
        Claim::Existing(row) => {
            tx.commit().await.map_err(map_db_err)?;
            return row.into_record();
        }
    };
    let mut details = JsonObject::new();
    details.insert("code".to_string(), json!(checked.payload.ma_don_thuoc));
    details.insert("patient_id".to_string(), json!(checked.patient_id));
    audit::record(
        &mut tx,
        ctx,
        "hub_rx.submit",
        "hub_rx_record",
        Some(&claimed.to_string()),
        Some(details),
    )
    .await?;
    // `sending` is committed before anything leaves the server.
    tx.commit().await.map_err(map_db_err)?;

    let (status, message) = portal::send(&checked.portal_body).await.into_parts();
    let row: RxRow = sqlx::query_as(&format!(
        "UPDATE clinic.hub_rx_record
         SET status = $3,
             portal_message = $4,
             submitted_at = CASE WHEN $5 THEN now() ELSE NULL END
         WHERE clinic_id = $1 AND id = $2
         RETURNING {COLUMNS}"
    ))
    .bind(state.clinic_id)
    .bind(claimed)
    .bind(status.as_str())
    .bind(message)
    .bind(status == HubRxStatus::Submitted)
    .fetch_one(&state.pool)
    .await
    .map_err(|err| {
        tracing::error!(record_id = %claimed, status = status.as_str(), "portal answer not saved");
        map_db_err(err)
    })?;
    row.into_record()
}

enum Claim {
    /// This request holds the code, at `sending`, and must send it.
    Mine(Uuid),
    /// The code is taken: answer with its record.
    Existing(RxRow),
}

/// Take the code for this request. The unique key, then the row lock, let only one request win.
async fn claim(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    submitter_name: Option<&str>,
    checked: &CheckedRx,
) -> DomainResult<Claim> {
    let payload = &checked.payload;
    let (diagnosis_code, diagnosis_name) = payload.chan_doan.first().map_or(("", ""), |line| {
        (line.ma_chan_doan.as_str(), line.ten_chan_doan.as_str())
    });
    let drug_count = i32::try_from(payload.thong_tin_don_thuoc.len()).unwrap_or(i32::MAX);

    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO clinic.hub_rx_record (
             clinic_id, code, patient_id, patient_name, diagnosis_code, diagnosis_name,
             drug_count, prescribed_at, status, submitted_by_id, submitted_by_name, payload_json
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'sending', $9, $10, $11)
         ON CONFLICT (code) DO NOTHING
         RETURNING id",
    )
    .bind(ctx.clinic_id)
    .bind(&payload.ma_don_thuoc)
    .bind(checked.patient_id)
    .bind(&payload.ho_ten_benh_nhan)
    .bind(diagnosis_code)
    .bind(diagnosis_name)
    .bind(drug_count)
    .bind(checked.prescribed_at)
    .bind(ctx.actor_user_id)
    .bind(submitter_name)
    .bind(Json(&checked.portal_body))
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;
    if let Some(id) = inserted {
        return Ok(Claim::Mine(id));
    }

    let code_taken = || DomainError::invalid_state("Mã đơn thuốc này đã được dùng.");
    let old: RxRow = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM clinic.hub_rx_record WHERE clinic_id = $1 AND code = $2 FOR UPDATE"
    ))
    .bind(ctx.clinic_id)
    .bind(&payload.ma_don_thuoc)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?
    .ok_or_else(code_taken)?;
    // A doctor who typed the code of someone else's prescription learns only that it is taken.
    if let Some(doctor) = doctor_scope_user_id(ctx) {
        let may_see = old.submitted_by_id == Some(doctor)
            || match old.patient_id {
                Some(patient_id) => can_open_patient(&mut **tx, ctx, patient_id).await?,
                None => false,
            };
        if !may_see {
            return Err(code_taken());
        }
    }
    if HubRxStatus::parse(&old.status) != Some(HubRxStatus::Rejected) {
        return Ok(Claim::Existing(old));
    }

    sqlx::query(
        "UPDATE clinic.hub_rx_record
         SET status = 'sending',
             patient_id = $3,
             patient_name = $4,
             diagnosis_code = $5,
             diagnosis_name = $6,
             drug_count = $7,
             prescribed_at = $8,
             submitted_by_id = $9,
             submitted_by_name = $10,
             payload_json = $11,
             portal_message = NULL,
             submitted_at = NULL
         WHERE clinic_id = $1 AND id = $2",
    )
    .bind(ctx.clinic_id)
    .bind(old.id)
    .bind(checked.patient_id)
    .bind(&payload.ho_ten_benh_nhan)
    .bind(diagnosis_code)
    .bind(diagnosis_name)
    .bind(drug_count)
    .bind(checked.prescribed_at)
    .bind(ctx.actor_user_id)
    .bind(submitter_name)
    .bind(Json(&checked.portal_body))
    .execute(&mut **tx)
    .await
    .map_err(map_db_err)?;
    Ok(Claim::Mine(old.id))
}
