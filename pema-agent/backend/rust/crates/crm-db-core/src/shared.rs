//! Shared SQL helpers used across independent domain crates in Wave 2 so feature crates never
//! depend on each other cross-wise:
//! - Patient loader & sequential code generator (`patients.py`)
//! - Assignable staff directory & assignee validation (`assignees.py`)
//! - Service terms snapshot lookup (`services.py::terms_snapshot`)
//! - Order/invoice synchronization & order payment state (`_invoices.py`, `orders.py::set_payment_state`)

use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use crm_contracts::catalog::{ServiceBasis, ServiceTermsOut};
use crm_contracts::common::to_vn;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::patients::{Gender, PatientOut};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Row};
use uuid::Uuid;

use crate::common::{map_db_err, not_found};

// ------------------------------------------------------------------------------------------- patient

/// Full row of `clinic.patient`.
#[derive(Debug, Clone)]
pub struct PatientRow {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub code: String,
    pub full_name: String,
    pub phone: Option<String>,
    pub birth_date: Option<NaiveDate>,
    pub gender: String,
    pub doctor_id: Option<Uuid>,
    pub cs_owner_id: Option<Uuid>,
    pub marketing_opt_out: bool,
    pub first_contact_at: Option<NaiveDate>,
    pub source: Option<String>,
    pub recommendation_at: Option<NaiveDate>,
    pub expected_visit_source: Option<String>,
    pub expected_visit_reason: Option<String>,
    pub reactivated_at: Option<DateTime<Utc>>,
    pub last_contact_at: Option<DateTime<Utc>>,
    pub latest_outcome: Option<String>,
    pub next_action_at: Option<DateTime<Utc>>,
    pub next_action_type: Option<String>,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_protocol_session_id: Option<String>,
    pub alerts: Vec<String>,
}

impl<'r> FromRow<'r, PgRow> for PatientRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            code: row.try_get("code")?,
            full_name: row.try_get("full_name")?,
            phone: row.try_get("phone")?,
            birth_date: row.try_get("birth_date")?,
            gender: row.try_get("gender")?,
            doctor_id: row.try_get("doctor_id")?,
            cs_owner_id: row.try_get("cs_owner_id")?,
            marketing_opt_out: row.try_get("marketing_opt_out")?,
            first_contact_at: row.try_get("first_contact_at")?,
            source: row.try_get("source")?,
            recommendation_at: row.try_get("recommendation_at")?,
            expected_visit_source: row.try_get("expected_visit_source")?,
            expected_visit_reason: row.try_get("expected_visit_reason")?,
            reactivated_at: row.try_get("reactivated_at")?,
            last_contact_at: row.try_get("last_contact_at")?,
            latest_outcome: row.try_get("latest_outcome")?,
            next_action_at: row.try_get("next_action_at")?,
            next_action_type: row.try_get("next_action_type")?,
            version: row.try_get("version")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            last_protocol_session_id: row.try_get("last_protocol_session_id")?,
            alerts: row.try_get("alerts")?,
        })
    }
}

impl PatientRow {
    /// Convert this database row into wire DTO [`PatientOut`].
    pub fn to_out(
        &self,
        doctor_name: Option<String>,
        cs_owner_name: Option<String>,
    ) -> DomainResult<PatientOut> {
        let gender = Gender::from_str(&self.gender).map_err(|_| {
            tracing::error!(gender = %self.gender, "invalid gender stored in clinic.patient");
            DomainError::internal("Dữ liệu bệnh nhân không hợp lệ.")
        })?;
        Ok(PatientOut {
            id: self.id,
            code: self.code.clone(),
            full_name: self.full_name.clone(),
            phone: self.phone.clone(),
            birth_date: self.birth_date,
            gender,
            doctor_id: self.doctor_id,
            doctor_name,
            cs_owner_id: self.cs_owner_id,
            cs_owner_name,
            marketing_opt_out: self.marketing_opt_out,
            first_contact_at: self.first_contact_at,
            source: self.source.clone(),
            version: self.version,
        })
    }
}

/// Load a patient row scoped by `(clinic_id, patient_id)` or return 404 `"bệnh nhân"`.
pub async fn load_patient_tx<'e, E>(
    executor: E,
    clinic_id: Uuid,
    patient_id: Uuid,
) -> DomainResult<PatientRow>
where
    E: PgExecutor<'e>,
{
    let row: Option<PatientRow> = sqlx::query_as(
        r#"
        SELECT
            id,
            clinic_id,
            code,
            full_name,
            phone,
            birth_date,
            gender,
            doctor_id,
            cs_owner_id,
            marketing_opt_out,
            first_contact_at,
            source,
            recommendation_at,
            expected_visit_source,
            expected_visit_reason,
            reactivated_at,
            last_contact_at,
            latest_outcome,
            next_action_at,
            next_action_type,
            version,
            created_at,
            updated_at,
            last_protocol_session_id,
            alerts
        FROM clinic.patient
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(patient_id)
    .bind(clinic_id)
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("bệnh nhân"))
}

/// Generate the next sequential patient code in this clinic (`P001`, `P002`, ...), matching
/// `pema/clinic/actions/patients.py::next_patient_code`.
pub async fn next_patient_code_tx<'e, E>(executor: E, clinic_id: Uuid) -> DomainResult<String>
where
    E: PgExecutor<'e>,
{
    let highest: Option<i32> = sqlx::query_scalar(
        r#"
        SELECT MAX(CAST(SUBSTRING(code FROM '^P([0-9]+)$') AS INTEGER))
        FROM clinic.patient
        WHERE clinic_id = $1
        "#,
    )
    .bind(clinic_id)
    .fetch_one(executor)
    .await
    .map_err(map_db_err)?;

    let next_num = highest.unwrap_or(0).saturating_add(1);
    Ok(format!("P{next_num:03}"))
}

// ----------------------------------------------------------------------------------------- assignees

pub mod assignees {
    //! Assignable staff directory and assignee validation (1:1 port of `pema/clinic/actions/assignees.py`).

    use std::str::FromStr;

    use crm_contracts::auth::AssignableStaffOut;
    use crm_contracts::errors::{DomainError, DomainResult};
    use crm_contracts::{
        ActionContext, ActorType, Role, ASSIGNABLE_ROLES, FORBIDDEN_MESSAGE, STAFF_ROLES,
    };
    use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Row};
    use uuid::Uuid;

    use crate::common::map_db_err;
    use crate::db::ClinicDb;

    pub const INVALID_ASSIGNEE_MESSAGE: &str = "Người được giao không hợp lệ.";

    /// `ASSIGNABLE_ROLES` serialized as sorted `clinic.user_account.role` strings.
    pub const ASSIGNABLE_ROLE_VALUES: &[&str] = &["cs_staff", "doctor", "manager", "owner"];

    /// Verified assignable user row from `clinic.user_account` (never exposes `password_hash`).
    #[derive(Debug, Clone)]
    pub struct AssignableUserRow {
        pub id: Uuid,
        pub clinic_id: Uuid,
        pub email: String,
        pub display_name: String,
        pub role: String,
        pub active: bool,
        pub version: i32,
    }

    impl<'r> FromRow<'r, PgRow> for AssignableUserRow {
        fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
            Ok(Self {
                id: row.try_get("id")?,
                clinic_id: row.try_get("clinic_id")?,
                email: row.try_get("email")?,
                display_name: row.try_get("display_name")?,
                role: row.try_get("role")?,
                active: row.try_get("active")?,
                version: row.try_get("version")?,
            })
        }
    }

    impl AssignableUserRow {
        pub fn role_enum(&self) -> DomainResult<Role> {
            Role::from_str(&self.role).map_err(|_| {
                tracing::error!(role = %self.role, "invalid role stored in clinic.user_account");
                DomainError::internal("Dữ liệu tài khoản nhân viên không hợp lệ.")
            })
        }
    }

    struct AssignableStaffRow {
        id: Uuid,
        display_name: String,
        role: String,
    }

    impl<'r> FromRow<'r, PgRow> for AssignableStaffRow {
        fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
            Ok(Self {
                id: row.try_get("id")?,
                display_name: row.try_get("display_name")?,
                role: row.try_get("role")?,
            })
        }
    }

    /// Active colleagues that can be assigned work (`GET /api/v1/staff/assignable`), sorted A-Z by
    /// `display_name`. Open to any signed-in staff member; refuses agent, scheduler, and patient.
    pub async fn list_assignable_staff(
        db: &ClinicDb,
        ctx: &ActionContext,
    ) -> DomainResult<Vec<AssignableStaffOut>> {
        if ctx.actor_type != ActorType::User
            || !ctx.actor_role.is_some_and(|r| STAFF_ROLES.contains(&r))
        {
            return Err(DomainError::forbidden(FORBIDDEN_MESSAGE));
        }

        let rows: Vec<AssignableStaffRow> = sqlx::query_as(
            r#"
            SELECT id, display_name, role
            FROM clinic.user_account
            WHERE clinic_id = $1
              AND active IS TRUE
              AND role = ANY($2)
            ORDER BY LOWER(display_name), id
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(ASSIGNABLE_ROLE_VALUES)
        .fetch_all(db.pool())
        .await
        .map_err(map_db_err)?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let role = Role::from_str(&row.role).map_err(|_| {
                tracing::error!(role = %row.role, "invalid role stored in clinic.user_account");
                DomainError::internal("Dữ liệu tài khoản nhân viên không hợp lệ.")
            })?;
            out.push(AssignableStaffOut {
                id: row.id,
                name: row.display_name,
                role,
            });
        }
        Ok(out)
    }

    /// Load an active user in this clinic who holds an assignable role (optionally narrowed by
    /// `roles`), or return 422 `validation_failed` with the uniform refusal message.
    ///
    /// `roles` can only narrow `ASSIGNABLE_ROLES`: any role outside `ASSIGNABLE_ROLES` is ignored.
    pub async fn load_assignable_user_tx<'e, E>(
        executor: E,
        ctx: &ActionContext,
        user_id: Uuid,
        roles: Option<&[Role]>,
        message: Option<&str>,
    ) -> DomainResult<AssignableUserRow>
    where
        E: PgExecutor<'e>,
    {
        let err_msg = message.unwrap_or(INVALID_ASSIGNEE_MESSAGE);

        let mut allowed: Vec<&'static str> = match roles {
            Some(subset) => subset
                .iter()
                .copied()
                .filter(|r| ASSIGNABLE_ROLES.contains(r))
                .map(Role::as_str)
                .collect(),
            None => ASSIGNABLE_ROLE_VALUES.to_vec(),
        };
        allowed.sort_unstable();
        allowed.dedup();

        if allowed.is_empty() {
            return Err(DomainError::validation_failed(err_msg));
        }

        let row: Option<AssignableUserRow> = sqlx::query_as(
            r#"
            SELECT id, clinic_id, email, display_name, role, active, version
            FROM clinic.user_account
            WHERE id = $1
              AND clinic_id = $2
              AND active IS TRUE
              AND role = ANY($3)
            "#,
        )
        .bind(user_id)
        .bind(ctx.clinic_id)
        .bind(&allowed)
        .fetch_optional(executor)
        .await
        .map_err(map_db_err)?;

        row.ok_or_else(|| DomainError::validation_failed(err_msg))
    }
}

pub use assignees::{
    list_assignable_staff, load_assignable_user_tx, AssignableUserRow, ASSIGNABLE_ROLE_VALUES,
    INVALID_ASSIGNEE_MESSAGE,
};

// ---------------------------------------------------------------------------- service terms snapshot

/// Snapshot row of `clinic.service_version` (effective price, rate, basis, duration, buffer).
#[derive(Debug, Clone)]
pub struct ServiceTermsSnapshot {
    pub id: Uuid,
    pub clinic_id: Uuid,
    pub service_id: Uuid,
    pub version_no: i32,
    pub price_vnd: i64,
    pub rate_bp: i32,
    pub basis: String,
    pub duration_min: i32,
    pub buffer_min: i32,
    pub changed_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for ServiceTermsSnapshot {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            clinic_id: row.try_get("clinic_id")?,
            service_id: row.try_get("service_id")?,
            version_no: row.try_get("version_no")?,
            price_vnd: row.try_get("price_vnd")?,
            rate_bp: row.try_get("rate_bp")?,
            basis: row.try_get("basis")?,
            duration_min: row.try_get("duration_min")?,
            buffer_min: row.try_get("buffer_min")?,
            changed_by: row.try_get("changed_by")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

impl ServiceTermsSnapshot {
    pub fn basis_enum(&self) -> DomainResult<ServiceBasis> {
        ServiceBasis::from_str(&self.basis).map_err(|_| {
            tracing::error!(basis = %self.basis, "invalid basis stored in clinic.service_version");
            DomainError::internal("Dữ liệu điều khoản dịch vụ không hợp lệ.")
        })
    }

    pub fn to_out(&self, payroll: bool) -> DomainResult<ServiceTermsOut> {
        let basis = if payroll {
            Some(self.basis_enum()?)
        } else {
            None
        };
        Ok(ServiceTermsOut {
            version_no: self.version_no,
            price_vnd: self.price_vnd,
            rate_bp: payroll.then_some(self.rate_bp),
            basis,
            duration_min: self.duration_min,
            buffer_min: self.buffer_min,
            changed_by: self.changed_by,
            created_at: to_vn(self.created_at),
        })
    }
}

/// Load a service's terms snapshot from `clinic.service_version` for `version_no` (or the latest
/// version when `version_no` is `None`). Matches `pema/clinic/actions/services.py::terms_snapshot`.
pub async fn service_terms_snapshot_tx<'e, E>(
    executor: E,
    clinic_id: Uuid,
    service_id: Uuid,
    version_no: Option<i32>,
) -> DomainResult<ServiceTermsSnapshot>
where
    E: PgExecutor<'e>,
{
    let row: Option<ServiceTermsSnapshot> = match version_no {
        Some(ver) => sqlx::query_as(
            r#"
            SELECT
                id, clinic_id, service_id, version_no, price_vnd, rate_bp,
                basis, duration_min, buffer_min, changed_by, created_at
            FROM clinic.service_version
            WHERE clinic_id = $1
              AND service_id = $2
              AND version_no = $3
            LIMIT 1
            "#,
        )
        .bind(clinic_id)
        .bind(service_id)
        .bind(ver)
        .fetch_optional(executor)
        .await
        .map_err(map_db_err)?,
        None => sqlx::query_as(
            r#"
            SELECT
                id, clinic_id, service_id, version_no, price_vnd, rate_bp,
                basis, duration_min, buffer_min, changed_by, created_at
            FROM clinic.service_version
            WHERE clinic_id = $1
              AND service_id = $2
            ORDER BY version_no DESC
            LIMIT 1
            "#,
        )
        .bind(clinic_id)
        .bind(service_id)
        .fetch_optional(executor)
        .await
        .map_err(map_db_err)?,
    };

    row.ok_or_else(|| not_found("phiên bản điều khoản dịch vụ"))
}

// ------------------------------------------------------------------------------------------ invoices

pub mod invoices {
    //! Order/invoice bridge helpers (1:1 port of `pema/clinic/actions/_invoices.py` and
    //! `pema/clinic/actions/orders.py::set_payment_state`).

    use chrono::NaiveDate;
    use crm_contracts::common::JsonObject;
    use crm_contracts::errors::DomainResult;
    use crm_contracts::{require, ActionContext, Permission};
    use sqlx::postgres::PgRow;
    use sqlx::{FromRow, Postgres, Row, Transaction};
    use uuid::Uuid;

    use crate::audit;
    use crate::common::{map_db_err, not_found};

    /// Format an invoice number: `HD-YYMMDD-XXXXXX` (6 uppercase random hex digits).
    pub fn invoice_number(day: NaiveDate) -> String {
        let hex = Uuid::new_v4().simple().to_string();
        let suffix = hex[..6].to_ascii_uppercase();
        format!("HD-{}-{suffix}", day.format("%y%m%d"))
    }

    struct InvoiceBalanceRow {
        amount_vnd: i64,
        received_vnd: i64,
    }

    impl<'r> FromRow<'r, PgRow> for InvoiceBalanceRow {
        fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
            Ok(Self {
                amount_vnd: row.try_get("amount_vnd")?,
                received_vnd: row.try_get("received_vnd")?,
            })
        }
    }

    /// Synchronize an unpaid order invoice's `amount_vnd` after a draft order is saved.
    ///
    /// Returns `true` when the invoice amount changed, `false` when no invoice is linked, money
    /// has already been received, or the amount already matches `order_total_vnd`.
    pub async fn sync_order_invoice_tx(
        tx: &mut Transaction<'_, Postgres>,
        clinic_id: Uuid,
        invoice_id: Option<Uuid>,
        order_total_vnd: i64,
    ) -> DomainResult<bool> {
        let Some(inv_id) = invoice_id else {
            return Ok(false);
        };

        let invoice: Option<InvoiceBalanceRow> = sqlx::query_as(
            r#"
            SELECT amount_vnd, received_vnd
            FROM clinic.invoice
            WHERE id = $1
              AND clinic_id = $2
            FOR UPDATE
            "#,
        )
        .bind(inv_id)
        .bind(clinic_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?;

        let Some(invoice) = invoice else {
            return Ok(false);
        };
        if invoice.received_vnd > 0 || invoice.amount_vnd == order_total_vnd {
            return Ok(false);
        }

        sqlx::query(
            r#"
            UPDATE clinic.invoice
            SET amount_vnd = $1,
                version = version + 1
            WHERE id = $2
              AND clinic_id = $3
            "#,
        )
        .bind(order_total_vnd)
        .bind(inv_id)
        .bind(clinic_id)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;

        Ok(true)
    }

    /// Update the payment mirror (`received_vnd`, `paid`, optional `invoice_id`) on
    /// `clinic."order"` and append an `order.payment_state` audit row in the same transaction.
    ///
    /// Ported from `pema/clinic/actions/orders.py::set_payment_state` so `finance_cash` updates
    /// order payment state without depending on the `orders` crate.
    pub async fn set_order_payment_state_tx(
        tx: &mut Transaction<'_, Postgres>,
        ctx: &ActionContext,
        order_id: Uuid,
        received_vnd: i64,
        paid: bool,
        invoice_id: Option<Uuid>,
    ) -> DomainResult<()> {
        require(ctx, Permission::OrderWrite)?;

        let updated = sqlx::query(
            r#"
            UPDATE clinic."order"
            SET received_vnd = $1,
                paid = $2,
                invoice_id = COALESCE($3, invoice_id),
                version = version + 1
            WHERE id = $4
              AND clinic_id = $5
            "#,
        )
        .bind(received_vnd)
        .bind(paid)
        .bind(invoice_id)
        .bind(order_id)
        .bind(ctx.clinic_id)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;

        if updated.rows_affected() == 0 {
            return Err(not_found("đơn"));
        }

        let mut details = JsonObject::new();
        details.insert("received_vnd".to_string(), serde_json::json!(received_vnd));
        details.insert("paid".to_string(), serde_json::json!(paid));
        audit::record(
            tx,
            ctx,
            "order.payment_state",
            "order",
            Some(&order_id.to_string()),
            Some(details),
        )
        .await?;

        Ok(())
    }
}

pub use invoices::{invoice_number, set_order_payment_state_tx, sync_order_invoice_tx};
