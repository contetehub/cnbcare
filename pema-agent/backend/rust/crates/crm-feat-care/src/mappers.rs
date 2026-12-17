//! Database row structs and pure DTO mappers for Patient 360 care tabs:
//! treatment plans, treatment sessions, consultation notes, and clinical media.
//!
//! 1:1 Rust port of `pema/clinic/actions/_care_mappers.py`.

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use crm_contracts::common::to_vn;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patient_care::{
    ConsultNoteOut, ConsultNoteStatus, MediaOut, MediaStage, MediaStatus, SessionDetailOut,
};
use crm_contracts::patients::{TreatmentPlanOut, TreatmentSessionOut};
use crm_contracts::{has_permission, ActionContext, Permission};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

/// Row of `clinic.treatment_plan`.
#[derive(Debug, Clone)]
pub struct TreatmentPlanRow {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub patient_id: Uuid,
    pub episode_id: Option<Uuid>,
    pub doctor_id: Option<Uuid>,
    pub service_code: String,
    pub title: String,
    pub total_sessions: i32,
    pub completed_sessions: i32,
    pub status: String,
    pub goal: Option<String>,
    pub version: i32,
    pub unit_price_vnd: Option<i64>,
    pub discount_vnd: Option<i64>,
    pub agreed_price_vnd: Option<i64>,
    pub service_terms_version: Option<i32>,
}

impl<'r> FromRow<'r, PgRow> for TreatmentPlanRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            patient_id: row.try_get("patient_id")?,
            episode_id: row.try_get("episode_id")?,
            doctor_id: row.try_get("doctor_id")?,
            service_code: row.try_get("service_code")?,
            title: row.try_get("title")?,
            total_sessions: row.try_get("total_sessions")?,
            completed_sessions: row.try_get("completed_sessions")?,
            status: row.try_get("status")?,
            goal: row.try_get("goal")?,
            version: row.try_get("version")?,
            unit_price_vnd: row.try_get("unit_price_vnd")?,
            discount_vnd: row.try_get("discount_vnd")?,
            agreed_price_vnd: row.try_get("agreed_price_vnd")?,
            service_terms_version: row.try_get("service_terms_version")?,
        })
    }
}

/// Full row of `clinic.treatment_session`.
#[derive(Debug, Clone)]
pub struct TreatmentSessionRow {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub patient_id: Uuid,
    pub plan_id: Option<Uuid>,
    pub doctor_id: Option<Uuid>,
    pub performed_at: DateTime<Utc>,
    pub protocol_id: Option<String>,
    pub title: String,
    pub note: Option<String>,
    pub status: String,
    pub session_type: Option<String>,
    pub region: Option<String>,
    pub view: Option<String>,
    pub next_visit_on: Option<NaiveDate>,
    pub aftercare: Option<String>,
    pub consent_id: Option<Uuid>,
    pub reviewed: bool,
    pub reviewed_by: Option<Uuid>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for TreatmentSessionRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            patient_id: row.try_get("patient_id")?,
            plan_id: row.try_get("plan_id")?,
            doctor_id: row.try_get("doctor_id")?,
            performed_at: row.try_get("performed_at")?,
            protocol_id: row.try_get("protocol_id")?,
            title: row.try_get("title")?,
            note: row.try_get("note")?,
            status: row.try_get("status")?,
            session_type: row.try_get("session_type")?,
            region: row.try_get("region")?,
            view: row.try_get("view")?,
            next_visit_on: row.try_get("next_visit_on")?,
            aftercare: row.try_get("aftercare")?,
            consent_id: row.try_get("consent_id")?,
            reviewed: row.try_get("reviewed")?,
            reviewed_by: row.try_get("reviewed_by")?,
            reviewed_at: row.try_get("reviewed_at")?,
            created_by: row.try_get("created_by")?,
            version: row.try_get("version")?,
        })
    }
}

/// Row of `clinic.consult_note`.
#[derive(Debug, Clone)]
pub struct ConsultNoteRow {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub patient_id: Uuid,
    pub status: String,
    pub source_text: String,
    pub body: String,
    pub created_by: Option<Uuid>,
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for ConsultNoteRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            patient_id: row.try_get("patient_id")?,
            status: row.try_get("status")?,
            source_text: row.try_get("source_text")?,
            body: row.try_get("body")?,
            created_by: row.try_get("created_by")?,
            approved_by: row.try_get("approved_by")?,
            approved_at: row.try_get("approved_at")?,
            created_at: row.try_get("created_at")?,
            version: row.try_get("version")?,
        })
    }
}

/// Row of `clinic.media`.
#[derive(Debug, Clone)]
pub struct MediaRow {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub patient_id: Uuid,
    pub session_id: Option<Uuid>,
    pub stage: String,
    pub region: Option<String>,
    pub view: Option<String>,
    pub storage_key: String,
    pub mime: String,
    pub size_bytes: i64,
    pub sha256: Option<String>,
    pub consent_id: Uuid,
    pub status: String,
    pub uploaded_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub uploaded_at: Option<DateTime<Utc>>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for MediaRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            patient_id: row.try_get("patient_id")?,
            session_id: row.try_get("session_id")?,
            stage: row.try_get("stage")?,
            region: row.try_get("region")?,
            view: row.try_get("view")?,
            storage_key: row.try_get("storage_key")?,
            mime: row.try_get("mime")?,
            size_bytes: row.try_get("size_bytes")?,
            sha256: row.try_get("sha256")?,
            consent_id: row.try_get("consent_id")?,
            status: row.try_get("status")?,
            uploaded_by: row.try_get("uploaded_by")?,
            created_at: row.try_get("created_at")?,
            uploaded_at: row.try_get("uploaded_at")?,
            confirmed_at: row.try_get("confirmed_at")?,
            version: row.try_get("version")?,
        })
    }
}

/// True for a caller who reads, collects or writes finance (`owner`, `manager`, `accountant`).
pub fn plan_money_visible(ctx: &ActionContext) -> bool {
    has_permission(ctx, Permission::FinanceRead)
        || has_permission(ctx, Permission::FinanceCollect)
        || has_permission(ctx, Permission::FinanceWrite)
}

/// Convert [`TreatmentPlanRow`] to [`TreatmentPlanOut`].
///
/// `money` reveals the price fixed on the plan; only callers with a finance permission receive it,
/// so care staff see the sessions and never the amounts.
pub fn plan_out(row: &TreatmentPlanRow, money: bool) -> TreatmentPlanOut {
    TreatmentPlanOut {
        id: row.id,
        episode_id: row.episode_id,
        service_code: row.service_code.clone(),
        title: row.title.clone(),
        total_sessions: row.total_sessions,
        completed_sessions: row.completed_sessions,
        status: row.status.clone(),
        goal: row.goal.clone(),
        doctor_id: row.doctor_id,
        version: row.version,
        unit_price_vnd: if money { row.unit_price_vnd } else { None },
        discount_vnd: if money { row.discount_vnd } else { None },
        agreed_price_vnd: if money { row.agreed_price_vnd } else { None },
        service_terms_version: if money {
            row.service_terms_version
        } else {
            None
        },
    }
}

/// Light form of [`TreatmentSessionRow`] (Patient 360 lists): no clinical text.
pub fn session_out(row: &TreatmentSessionRow) -> TreatmentSessionOut {
    TreatmentSessionOut {
        id: row.id,
        plan_id: row.plan_id,
        performed_at: to_vn(row.performed_at),
        doctor_id: row.doctor_id,
        protocol_id: row.protocol_id.clone(),
        title: row.title.clone(),
        status: row.status.clone(),
        session_type: row.session_type.clone(),
        region: row.region.clone(),
        view: row.view.clone(),
        next_visit_on: row.next_visit_on,
        reviewed: row.reviewed,
        version: row.version,
    }
}

/// Full clinical session DTO with doctor display name and clinical text.
pub fn session_detail_out(
    row: &TreatmentSessionRow,
    doctor_name: Option<String>,
) -> SessionDetailOut {
    let base = session_out(row);
    SessionDetailOut {
        id: base.id,
        plan_id: base.plan_id,
        performed_at: base.performed_at,
        doctor_id: base.doctor_id,
        protocol_id: base.protocol_id,
        title: base.title,
        status: base.status,
        session_type: base.session_type,
        region: base.region,
        view: base.view,
        next_visit_on: base.next_visit_on,
        reviewed: base.reviewed,
        version: base.version,
        patient_id: row.patient_id,
        doctor_name,
        note: row.note.clone(),
        aftercare: row.aftercare.clone(),
        reviewed_by: row.reviewed_by,
        reviewed_at: row.reviewed_at.map(to_vn),
        consent_id: row.consent_id,
    }
}

/// Convert [`ConsultNoteRow`] to [`ConsultNoteOut`].
pub fn note_out(
    row: &ConsultNoteRow,
    created_by_name: Option<String>,
    approved_by_name: Option<String>,
) -> DomainResult<ConsultNoteOut> {
    let status = ConsultNoteStatus::from_str(&row.status).map_err(|_| {
        tracing::error!(status = %row.status, "invalid status stored in clinic.consult_note");
        DomainError::internal("Dữ liệu ghi chú tư vấn không hợp lệ.")
    })?;
    Ok(ConsultNoteOut {
        id: row.id,
        patient_id: row.patient_id,
        status,
        source_text: row.source_text.clone(),
        body: row.body.clone(),
        created_by: row.created_by,
        created_by_name,
        approved_by: row.approved_by,
        approved_by_name,
        approved_at: row.approved_at.map(to_vn),
        created_at: to_vn(row.created_at),
        version: row.version,
    })
}

/// Convert [`MediaRow`] to [`MediaOut`].
pub fn media_out(
    row: &MediaRow,
    uploader_name: Option<String>,
    consent_active: bool,
) -> DomainResult<MediaOut> {
    let stage = MediaStage::from_str(&row.stage).map_err(|_| {
        tracing::error!(stage = %row.stage, "invalid stage stored in clinic.media");
        DomainError::internal("Dữ liệu ảnh lâm sàng không hợp lệ.")
    })?;
    let status = MediaStatus::from_str(&row.status).map_err(|_| {
        tracing::error!(status = %row.status, "invalid status stored in clinic.media");
        DomainError::internal("Dữ liệu ảnh lâm sàng không hợp lệ.")
    })?;
    Ok(MediaOut {
        id: row.id,
        patient_id: row.patient_id,
        session_id: row.session_id,
        stage,
        region: row.region.clone(),
        view: row.view.clone(),
        mime: row.mime.clone(),
        size_bytes: row.size_bytes,
        status,
        consent_id: row.consent_id,
        consent_active,
        uploaded_by: row.uploaded_by,
        uploaded_by_name: uploader_name,
        created_at: to_vn(row.created_at),
        confirmed_at: row.confirmed_at.map(to_vn),
        content_path: format!("/api/v1/media/{}/content", row.id),
        version: row.version,
    })
}
