//! PB02 finance, the performed-procedure side: monthly overview, commission table, recording /
//! approving / voiding performed procedures, closing a month, confirming payout, and Excel CSV
//! export.
//!
//! 1:1 Rust port of `pema/clinic/actions/finance.py`.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use crm_contracts::catalog::ServiceBasis;
use crm_contracts::common::{to_vn, JsonObject};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::finance::{
    EntryCreate, EntryOut, EntryPersonOut, EntryStatus, EntryVoid, FinanceDoctorOut,
    FinanceEntriesOut, FinanceOverviewOut, FinancePeriodOut, FinanceRowOut, FinanceScope,
    FinanceSummaryOut, FinanceTeamOut, PeriodListOut, PeriodPay, PeriodRowOut, PeriodStatus,
};
use crm_contracts::{has_permission, require, require_any, ActionContext, Permission, Role};
use crm_db_core::invoices::invoice_number;
use crm_db_core::{
    audit, is_closed_period_error, load_patient_tx, map_db_err, map_pure_domain_err, not_found,
    now_utc, service_terms_snapshot_tx, today_vn, version_conflict, ClinicDb,
};
use crm_domain::finance::{self as domain, EntryFacts, Person, Row};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Postgres, Row as SqlxRow, Transaction};
use uuid::Uuid;

pub const READ_PERMISSIONS: &[Permission] = &[Permission::FinanceRead, Permission::FinanceReadOwn];
pub const PERFORMER_ROLES: &[&str] = &[Role::Doctor.as_str(), Role::Owner.as_str()];
pub const PERIOD_PAID_MESSAGE: &str = "Kỳ đã xác nhận chi";
pub const SERVICE_OFF_MESSAGE: &str = "Thủ thuật đã ngừng, không ghi thêm lượt";
pub const UNKNOWN_SERVICE_MESSAGE: &str = "Không có thủ thuật";
pub const HISTORY_MONTHS: usize = 12;

const MAX_VND: i64 = 1_000_000_000_000;
const MAX_NOTE_CHARS: usize = 500;
const MAX_REASON_CHARS: usize = 500;
const MAX_REFERENCE_CHARS: usize = 120;
const VALIDATION_FAILED_MESSAGE: &str = "Dữ liệu gửi lên không hợp lệ.";

fn invalid_state(message: impl Into<String>) -> DomainError {
    DomainError::invalid_state(message)
}

fn map_finance_db_err(err: sqlx::Error) -> DomainError {
    if is_closed_period_error(&err) {
        return DomainError::invalid_state(domain::PERIOD_CLOSED_MESSAGE);
    }
    map_db_err(err)
}

/// Serialize changes for one clinic month until the enclosing transaction commits or rolls back.
pub async fn lock_month(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    month: &str,
) -> DomainResult<()> {
    let key = format!("finance:{}:{month}", ctx.clinic_id);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut **tx)
        .await
        .map_err(map_db_err)?;
    Ok(())
}

// ----------------------------------------------------------------------------------------- scopes

/// Resolve which projection the caller receives. Default is the widest one the caller holds.
pub fn resolve_scope(
    ctx: &ActionContext,
    requested: Option<FinanceScope>,
) -> DomainResult<FinanceScope> {
    require_any(ctx, READ_PERMISSIONS)?;
    let clinic = has_permission(ctx, Permission::FinanceRead);
    let Some(scope) = requested else {
        return Ok(if clinic {
            FinanceScope::Clinic
        } else {
            FinanceScope::Own
        });
    };
    match scope {
        FinanceScope::Clinic => {
            require(ctx, Permission::FinanceRead)?;
        }
        FinanceScope::Own => {
            require(ctx, Permission::FinanceReadOwn)?;
            if ctx.actor_user_id.is_none() {
                require(ctx, Permission::FinanceRead)?;
            }
        }
    }
    Ok(scope)
}

// --------------------------------------------------------------------------------------- DB rows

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

struct EntryFactRow {
    id: Uuid,
    entry_date: NaiveDate,
    patient_code: String,
    service_name: String,
    status: String,
    basis: String,
    list_vnd: i64,
    net_vnd: i64,
    note: String,
    void_reason: Option<String>,
    invoice_amount_vnd: i64,
    invoice_received_vnd: i64,
}

impl<'r> FromRow<'r, PgRow> for EntryFactRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            entry_date: row.try_get("entry_date")?,
            patient_code: row.try_get("patient_code")?,
            service_name: row.try_get("service_name")?,
            status: row.try_get("status")?,
            basis: row.try_get("basis")?,
            list_vnd: row.try_get("list_vnd")?,
            net_vnd: row.try_get("net_vnd")?,
            note: row.try_get("note")?,
            void_reason: row.try_get("void_reason")?,
            invoice_amount_vnd: row.try_get("invoice_amount_vnd")?,
            invoice_received_vnd: row.try_get("invoice_received_vnd")?,
        })
    }
}

struct EntryPersonRow {
    entry_id: Uuid,
    doctor_id: Uuid,
    share_bp: i32,
    rate_bp: i32,
}

impl<'r> FromRow<'r, PgRow> for EntryPersonRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            entry_id: row.try_get("entry_id")?,
            doctor_id: row.try_get("doctor_id")?,
            share_bp: row.try_get("share_bp")?,
            rate_bp: row.try_get("rate_bp")?,
        })
    }
}

struct FinancePeriodRow {
    month: String,
    status: String,
    closed_at: DateTime<Utc>,
    paid_at: Option<DateTime<Utc>>,
    reference: Option<String>,
    snapshot: Json<Value>,
}

impl<'r> FromRow<'r, PgRow> for FinancePeriodRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            month: row.try_get("month")?,
            status: row.try_get("status")?,
            closed_at: row.try_get("closed_at")?,
            paid_at: row.try_get("paid_at")?,
            reference: row.try_get("reference")?,
            snapshot: row.try_get("snapshot")?,
        })
    }
}

struct ProcedureEntryRow {
    id: Uuid,
    patient_id: Uuid,
    service_id: Uuid,
    service_name: String,
    terms_version: i32,
    basis: String,
    entry_date: NaiveDate,
    invoice_id: Uuid,
    owns_invoice: bool,
    list_vnd: i64,
    discount_vnd: i64,
    net_vnd: i64,
    status: String,
    note: String,
    void_reason: Option<String>,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for ProcedureEntryRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            patient_id: row.try_get("patient_id")?,
            service_id: row.try_get("service_id")?,
            service_name: row.try_get("service_name")?,
            terms_version: row.try_get("terms_version")?,
            basis: row.try_get("basis")?,
            entry_date: row.try_get("entry_date")?,
            invoice_id: row.try_get("invoice_id")?,
            owns_invoice: row.try_get("owns_invoice")?,
            list_vnd: row.try_get("list_vnd")?,
            discount_vnd: row.try_get("discount_vnd")?,
            net_vnd: row.try_get("net_vnd")?,
            status: row.try_get("status")?,
            note: row.try_get("note")?,
            void_reason: row.try_get("void_reason")?,
            version: row.try_get("version")?,
        })
    }
}

struct ServiceLookupRow {
    id: Uuid,
    name: String,
    active: bool,
    terms_version: i32,
}

impl<'r> FromRow<'r, PgRow> for ServiceLookupRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            active: row.try_get("active")?,
            terms_version: row.try_get("terms_version")?,
        })
    }
}

struct InvoiceSummaryRow {
    id: Uuid,
    number: String,
    patient_id: Uuid,
    amount_vnd: i64,
    received_vnd: i64,
    version: i32,
}

impl<'r> FromRow<'r, PgRow> for InvoiceSummaryRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            number: row.try_get("number")?,
            patient_id: row.try_get("patient_id")?,
            amount_vnd: row.try_get("amount_vnd")?,
            received_vnd: row.try_get("received_vnd")?,
            version: row.try_get("version")?,
        })
    }
}

// --------------------------------------------------------------------------------------- loaders

async fn load_names(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    ids: &[Uuid],
) -> DomainResult<HashMap<Uuid, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let unique: Vec<Uuid> = ids.iter().copied().collect::<HashSet<_>>().into_iter().collect();
    let rows: Vec<UserNameRow> = sqlx::query_as(
        r#"
        SELECT id, display_name
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND id = ANY($2)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&unique)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(rows.into_iter().map(|r| (r.id, r.display_name)).collect())
}

async fn load_performers(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
) -> DomainResult<Vec<FinanceDoctorOut>> {
    let rows: Vec<UserNameRow> = sqlx::query_as(
        r#"
        SELECT id, display_name
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND active IS TRUE
          AND role = ANY($2)
        ORDER BY display_name, id
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(PERFORMER_ROLES)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| FinanceDoctorOut {
            id: r.id,
            name: r.display_name,
        })
        .collect())
}

async fn load_facts(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    first: NaiveDate,
    last_exclusive: NaiveDate,
    with_people: bool,
) -> DomainResult<Vec<EntryFacts>> {
    let rows: Vec<EntryFactRow> = sqlx::query_as(
        r#"
        SELECT
            pe.id,
            pe.entry_date,
            p.code AS patient_code,
            pe.service_name,
            pe.status,
            pe.basis,
            pe.list_vnd,
            pe.net_vnd,
            pe.note,
            pe.void_reason,
            inv.amount_vnd AS invoice_amount_vnd,
            inv.received_vnd AS invoice_received_vnd
        FROM clinic.procedure_entry pe
        JOIN clinic.patient p
          ON p.clinic_id = pe.clinic_id AND p.id = pe.patient_id
        JOIN clinic.invoice inv
          ON inv.clinic_id = pe.clinic_id AND inv.id = pe.invoice_id
        WHERE pe.clinic_id = $1
          AND pe.entry_date >= $2
          AND pe.entry_date < $3
        ORDER BY pe.entry_date, pe.created_at, pe.id
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(first)
    .bind(last_exclusive)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut people_by_entry: HashMap<Uuid, Vec<Person>> = HashMap::new();
    if with_people && !rows.is_empty() {
        let entry_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let found: Vec<EntryPersonRow> = sqlx::query_as(
            r#"
            SELECT entry_id, doctor_id, share_bp, rate_bp
            FROM clinic.procedure_entry_person
            WHERE clinic_id = $1
              AND entry_id = ANY($2)
            ORDER BY entry_id, "position"
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&entry_ids)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_db_err)?;

        for person in found {
            people_by_entry
                .entry(person.entry_id)
                .or_default()
                .push(Person {
                    doctor_id: person.doctor_id,
                    share_bp: i64::from(person.share_bp),
                    rate_bp: i64::from(person.rate_bp),
                });
        }
    }

    Ok(rows
        .into_iter()
        .map(|row| {
            let note = match row.void_reason {
                Some(ref reason) if row.status == domain::STATUS_VOID && !reason.is_empty() => {
                    reason.clone()
                }
                _ => row.note,
            };
            let people = people_by_entry.remove(&row.id).unwrap_or_default();
            EntryFacts {
                id: row.id,
                entry_date: row.entry_date,
                patient_code: row.patient_code,
                service_name: row.service_name,
                status: row.status,
                basis: row.basis,
                list_vnd: row.list_vnd,
                net_vnd: row.net_vnd,
                note,
                invoice_amount_vnd: row.invoice_amount_vnd,
                invoice_received_vnd: row.invoice_received_vnd,
                people,
            }
        })
        .collect())
}

async fn load_period(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    month: &str,
) -> DomainResult<Option<FinancePeriodRow>> {
    sqlx::query_as(
        r#"
        SELECT month, status, closed_at, paid_at, reference, snapshot
        FROM clinic.finance_period
        WHERE clinic_id = $1
          AND month = $2
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(month)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)
}

fn period_out(month: &str, period: Option<&FinancePeriodRow>) -> DomainResult<FinancePeriodOut> {
    let Some(p) = period else {
        return Ok(FinancePeriodOut {
            month: month.to_string(),
            status: PeriodStatus::Open,
            closed_at: None,
            paid_at: None,
            reference: None,
        });
    };
    let status = PeriodStatus::from_str(&p.status).map_err(|_| {
        tracing::error!(status = %p.status, "invalid status stored in clinic.finance_period");
        DomainError::internal("Dữ liệu kỳ tài chính không hợp lệ.")
    })?;
    Ok(FinancePeriodOut {
        month: month.to_string(),
        status,
        closed_at: Some(to_vn(p.closed_at)),
        paid_at: p.paid_at.map(to_vn),
        reference: p.reference.clone(),
    })
}

async fn load_month_rows(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    month: &str,
    period: Option<&FinancePeriodRow>,
) -> DomainResult<(Vec<EntryFacts>, Vec<(Row, String)>)> {
    let first = domain::parse_month(month).map_err(map_pure_domain_err)?;
    let facts = load_facts(tx, ctx, first, domain::next_month_start(first), true).await?;
    if let Some(p) = period {
        let arr = p.snapshot.0.as_array().ok_or_else(|| {
            tracing::error!(month, "finance_period.snapshot is not a JSON array");
            DomainError::internal("Dữ liệu bảng chốt kỳ không hợp lệ.")
        })?;
        let rows = domain::rows_from_snapshot(arr).map_err(map_pure_domain_err)?;
        return Ok((facts, rows));
    }
    let rows = domain::compute_rows(&facts);
    let doctor_ids: Vec<Uuid> = rows.iter().map(|r| r.doctor_id).collect();
    let names = load_names(tx, ctx, &doctor_ids).await?;
    let pairs = rows
        .into_iter()
        .map(|row| {
            let name = names.get(&row.doctor_id).cloned().unwrap_or_default();
            (row, name)
        })
        .collect();
    Ok((facts, pairs))
}

fn row_out(row: Row, doctor_name: String) -> DomainResult<FinanceRowOut> {
    let status = EntryStatus::from_str(&row.status).map_err(|_| {
        tracing::error!(status = %row.status, "invalid entry status");
        DomainError::internal("Dữ liệu lượt thủ thuật không hợp lệ.")
    })?;
    let basis = ServiceBasis::from_str(&row.basis).map_err(|_| {
        tracing::error!(basis = %row.basis, "invalid service basis");
        DomainError::internal("Dữ liệu cơ sở tính hoa hồng không hợp lệ.")
    })?;
    Ok(FinanceRowOut {
        entry_id: row.entry_id,
        date: row.date,
        patient_code: row.patient_code,
        service_name: row.service_name,
        doctor_id: row.doctor_id,
        doctor_name,
        status,
        basis,
        base_vnd: row.base_vnd,
        rate_bp: i32::try_from(row.rate_bp).unwrap_or(0),
        share_bp: i32::try_from(row.share_bp).unwrap_or(0),
        revenue_vnd: row.revenue_vnd,
        fee_vnd: row.fee_vnd,
        note: row.note,
    })
}

fn projected(
    rows: Vec<(Row, String)>,
    scope: FinanceScope,
    ctx: &ActionContext,
) -> Vec<(Row, String)> {
    if scope == FinanceScope::Clinic {
        return rows;
    }
    rows.into_iter()
        .filter(|(row, _)| Some(row.doctor_id) == ctx.actor_user_id)
        .collect()
}

// -------------------------------------------------------------------------------------- overview

/// Monthly finance overview ("Tổng quan" tab): four numbers, team contribution, and pending count.
pub async fn overview(
    db: &ClinicDb,
    ctx: &ActionContext,
    month: &str,
    scope: Option<FinanceScope>,
) -> DomainResult<FinanceOverviewOut> {
    let chosen = resolve_scope(ctx, scope)?;
    let first = domain::parse_month(month).map_err(map_pure_domain_err)?;
    let after = domain::next_month_start(first);

    let mut tx = db.begin().await?;
    let period = load_period(&mut tx, ctx, month).await?;
    let (facts, all_rows) = load_month_rows(&mut tx, ctx, month, period.as_ref()).await?;
    let rows = projected(all_rows, chosen, ctx);
    let plain: Vec<Row> = rows.iter().map(|(r, _)| r.clone()).collect();

    let (summary_out, doctors) = if chosen == FinanceScope::Clinic {
        let entries_net_vnd: i64 = facts
            .iter()
            .filter(|e| e.status != domain::STATUS_VOID)
            .map(|e| e.net_vnd)
            .sum();
        let summary = domain::summarize(&plain, Some(entries_net_vnd));
        let collected: i64 = sqlx::query_scalar(
            r#"
            SELECT COALESCE(SUM(amount_vnd), 0)::bigint
            FROM clinic.payment
            WHERE clinic_id = $1
              AND paid_on >= $2
              AND paid_on < $3
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(first)
        .bind(after)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let debt: i64 = sqlx::query_scalar(
            r#"
            SELECT COALESCE(SUM(amount_vnd - received_vnd), 0)::bigint
            FROM clinic.invoice
            WHERE clinic_id = $1
            "#,
        )
        .bind(ctx.clinic_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let out = FinanceSummaryOut {
            revenue_vnd: summary.revenue_vnd,
            fee_vnd: summary.fee_vnd,
            pending_vnd: summary.pending_vnd,
            collected_vnd: Some(collected),
            debt_vnd: Some(debt),
        };

        let mut doctors = load_performers(&mut tx, ctx).await?;
        let mut known: HashSet<Uuid> = doctors.iter().map(|d| d.id).collect();
        for (row, name) in &rows {
            if known.insert(row.doctor_id) {
                doctors.push(FinanceDoctorOut {
                    id: row.doctor_id,
                    name: name.clone(),
                });
            }
        }
        (out, doctors)
    } else {
        let summary = domain::summarize(&plain, None);
        let out = FinanceSummaryOut {
            revenue_vnd: summary.revenue_vnd,
            fee_vnd: summary.fee_vnd,
            pending_vnd: summary.pending_vnd,
            collected_vnd: None,
            debt_vnd: None,
        };
        let doctors = if let Some(me) = ctx.actor_user_id {
            let names = load_names(&mut tx, ctx, &[me]).await?;
            vec![FinanceDoctorOut {
                id: me,
                name: names.get(&me).cloned().unwrap_or_default(),
            }]
        } else {
            Vec::new()
        };
        (out, doctors)
    };

    tx.commit().await.map_err(map_db_err)?;

    let doctor_ids: Vec<Uuid> = doctors.iter().map(|d| d.id).collect();
    let doctor_names: HashMap<Uuid, &str> =
        doctors.iter().map(|d| (d.id, d.name.as_str())).collect();
    let lines = domain::team_lines(&plain, &doctor_ids);
    let team = lines
        .into_iter()
        .map(|line| FinanceTeamOut {
            doctor_id: line.doctor_id,
            doctor_name: doctor_names
                .get(&line.doctor_id)
                .copied()
                .unwrap_or_default()
                .to_string(),
            entry_count: line.entry_count as i64,
            revenue_vnd: line.revenue_vnd,
            fee_vnd: line.fee_vnd,
        })
        .collect();

    let pending_entries = plain
        .iter()
        .filter(|r| r.status == domain::STATUS_PENDING)
        .map(|r| r.entry_id)
        .collect::<HashSet<Uuid>>()
        .len() as i64;

    Ok(FinanceOverviewOut {
        month: month.to_string(),
        today: today_vn(),
        scope: chosen,
        summary: summary_out,
        period: period_out(month, period.as_ref())?,
        team,
        pending_entries,
    })
}

// --------------------------------------------------------------------------------------- entries

/// The commission table of a month ("Tiền thủ thuật" tab), in the caller's projection.
pub async fn list_entries(
    db: &ClinicDb,
    ctx: &ActionContext,
    month: &str,
    scope: Option<FinanceScope>,
) -> DomainResult<FinanceEntriesOut> {
    let chosen = resolve_scope(ctx, scope)?;
    domain::parse_month(month).map_err(map_pure_domain_err)?;

    let mut tx = db.begin().await?;
    let period = load_period(&mut tx, ctx, month).await?;
    let (_, all_rows) = load_month_rows(&mut tx, ctx, month, period.as_ref()).await?;
    let rows = projected(all_rows, chosen, ctx);

    let doctors = if chosen == FinanceScope::Clinic {
        load_performers(&mut tx, ctx).await?
    } else if let Some(me) = ctx.actor_user_id {
        let names = load_names(&mut tx, ctx, &[me]).await?;
        vec![FinanceDoctorOut {
            id: me,
            name: names.get(&me).cloned().unwrap_or_default(),
        }]
    } else {
        Vec::new()
    };

    tx.commit().await.map_err(map_db_err)?;

    let mut out_rows = Vec::with_capacity(rows.len());
    for (row, name) in rows {
        out_rows.push(row_out(row, name)?);
    }

    Ok(FinanceEntriesOut {
        month: month.to_string(),
        today: today_vn(),
        scope: chosen,
        period: period_out(month, period.as_ref())?,
        rows: out_rows,
        doctors,
        can_write: has_permission(ctx, Permission::FinanceWrite) && chosen == FinanceScope::Clinic,
    })
}

/// Active doctors and owner who can be named as a performer of a procedure.
pub async fn list_performers(
    db: &ClinicDb,
    ctx: &ActionContext,
) -> DomainResult<Vec<FinanceDoctorOut>> {
    require(ctx, Permission::FinanceWrite)?;
    let mut tx = db.begin().await?;
    let performers = load_performers(&mut tx, ctx).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(performers)
}

async fn entry_out(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    entry: &ProcedureEntryRow,
) -> DomainResult<EntryOut> {
    let patient = load_patient_tx(&mut **tx, ctx.clinic_id, entry.patient_id).await?;
    let invoice: Option<InvoiceSummaryRow> = sqlx::query_as(
        r#"
        SELECT id, number, patient_id, amount_vnd, received_vnd, version
        FROM clinic.invoice
        WHERE clinic_id = $1
          AND id = $2
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(entry.invoice_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;
    let invoice = invoice.ok_or_else(|| not_found("hóa đơn"))?;

    let people_rows: Vec<EntryPersonRow> = sqlx::query_as(
        r#"
        SELECT entry_id, doctor_id, share_bp, rate_bp
        FROM clinic.procedure_entry_person
        WHERE clinic_id = $1
          AND entry_id = $2
        ORDER BY "position"
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(entry.id)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let people: Vec<Person> = people_rows
        .iter()
        .map(|p| Person {
            doctor_id: p.doctor_id,
            share_bp: i64::from(p.share_bp),
            rate_bp: i64::from(p.rate_bp),
        })
        .collect();

    let facts = EntryFacts {
        id: entry.id,
        entry_date: entry.entry_date,
        patient_code: patient.code.clone(),
        service_name: entry.service_name.clone(),
        status: entry.status.clone(),
        basis: entry.basis.clone(),
        list_vnd: entry.list_vnd,
        net_vnd: entry.net_vnd,
        note: entry.note.clone(),
        invoice_amount_vnd: invoice.amount_vnd,
        invoice_received_vnd: invoice.received_vnd,
        people: people.clone(),
    };

    let doctor_ids: Vec<Uuid> = people.iter().map(|p| p.doctor_id).collect();
    let names = load_names(tx, ctx, &doctor_ids).await?;

    let basis = ServiceBasis::from_str(&entry.basis).map_err(|_| {
        tracing::error!(basis = %entry.basis, "invalid basis stored in procedure_entry");
        DomainError::internal("Dữ liệu cơ sở tính hoa hồng không hợp lệ.")
    })?;
    let status = EntryStatus::from_str(&entry.status).map_err(|_| {
        tracing::error!(status = %entry.status, "invalid status stored in procedure_entry");
        DomainError::internal("Dữ liệu trạng thái lượt thủ thuật không hợp lệ.")
    })?;

    let people_out = domain::compute_rows(&[facts])
        .into_iter()
        .map(|row| EntryPersonOut {
            doctor_id: row.doctor_id,
            doctor_name: names.get(&row.doctor_id).cloned().unwrap_or_default(),
            share_bp: i32::try_from(row.share_bp).unwrap_or(0),
            rate_bp: i32::try_from(row.rate_bp).unwrap_or(0),
            revenue_vnd: row.revenue_vnd,
            fee_vnd: row.fee_vnd,
        })
        .collect();

    Ok(EntryOut {
        id: entry.id,
        entry_date: entry.entry_date,
        patient_id: entry.patient_id,
        patient_code: patient.code,
        service_id: entry.service_id,
        service_name: entry.service_name.clone(),
        terms_version: entry.terms_version,
        basis,
        invoice_id: entry.invoice_id,
        invoice_number: invoice.number,
        owns_invoice: entry.owns_invoice,
        list_vnd: entry.list_vnd,
        discount_vnd: entry.discount_vnd,
        net_vnd: entry.net_vnd,
        status,
        note: entry.note.clone(),
        void_reason: entry.void_reason.clone(),
        people: people_out,
        version: entry.version,
    })
}

async fn load_entry(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    entry_id: Uuid,
) -> DomainResult<ProcedureEntryRow> {
    let row: Option<ProcedureEntryRow> = sqlx::query_as(
        r#"
        SELECT
            id, patient_id, service_id, service_name, terms_version, basis,
            entry_date, invoice_id, owns_invoice, list_vnd, discount_vnd,
            net_vnd, status, note, void_reason, version
        FROM clinic.procedure_entry
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(entry_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("lượt thủ thuật"))
}

async fn check_performers(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    people: &[Person],
) -> DomainResult<()> {
    let wanted: HashSet<Uuid> = people.iter().map(|p| p.doctor_id).collect();
    let wanted_vec: Vec<Uuid> = wanted.iter().copied().collect();
    let found: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM clinic.user_account
        WHERE clinic_id = $1
          AND id = ANY($2)
          AND active IS TRUE
          AND role = ANY($3)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&wanted_vec)
    .bind(PERFORMER_ROLES)
    .fetch_all(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let found_set: HashSet<Uuid> = found.into_iter().collect();
    if found_set != wanted {
        return Err(DomainError::validation_failed(
            domain::INVALID_PERFORMER_MESSAGE,
        ));
    }
    Ok(())
}

/// Record a completed procedure and its performers (`pending` approval), freezing service terms,
/// shares, and rates on the entry.
pub async fn create_entry(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: EntryCreate,
) -> DomainResult<EntryOut> {
    require(ctx, Permission::FinanceWrite)?;

    if payload.list_vnd > MAX_VND || payload.discount_vnd > MAX_VND {
        return Err(DomainError::validation_failed(
            domain::INVALID_AMOUNT_MESSAGE,
        ));
    }
    if payload.note.chars().count() > MAX_NOTE_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let people: Vec<Person> = payload
        .people
        .iter()
        .map(|p| Person {
            doctor_id: p.doctor_id,
            share_bp: i64::from(p.share_bp),
            rate_bp: i64::from(p.rate_bp),
        })
        .collect();
    let net = domain::validate_amounts(payload.list_vnd, payload.discount_vnd)
        .map_err(map_pure_domain_err)?;
    domain::validate_people(&people).map_err(map_pure_domain_err)?;
    let note = domain::require_note(&payload.note).map_err(map_pure_domain_err)?;
    domain::require_entry_day(payload.entry_date, today_vn()).map_err(map_pure_domain_err)?;
    let month = domain::month_of(payload.entry_date);

    let mut tx = db.begin().await?;
    lock_month(&mut tx, ctx, &month).await?;
    if load_period(&mut tx, ctx, &month).await?.is_some() {
        return Err(invalid_state(domain::PERIOD_CLOSED_MESSAGE));
    }

    let service: Option<ServiceLookupRow> = sqlx::query_as(
        r#"
        SELECT id, name, active, terms_version
        FROM clinic.service
        WHERE id = $1
          AND clinic_id = $2
        "#,
    )
    .bind(payload.service_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let service =
        service.ok_or_else(|| DomainError::validation_failed(UNKNOWN_SERVICE_MESSAGE))?;
    if !service.active {
        return Err(DomainError::validation_failed(SERVICE_OFF_MESSAGE));
    }

    let terms =
        service_terms_snapshot_tx(&mut *tx, ctx.clinic_id, service.id, Some(service.terms_version))
            .await?;
    let patient = load_patient_tx(&mut *tx, ctx.clinic_id, payload.patient_id).await?;
    check_performers(&mut tx, ctx, &people).await?;

    let owns = payload.invoice_id.is_none();
    let invoice_id = if let Some(existing_id) = payload.invoice_id {
        let invoice: Option<InvoiceSummaryRow> = sqlx::query_as(
            r#"
            SELECT id, number, patient_id, amount_vnd, received_vnd, version
            FROM clinic.invoice
            WHERE id = $1
              AND clinic_id = $2
            FOR UPDATE
            "#,
        )
        .bind(existing_id)
        .bind(ctx.clinic_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_db_err)?;

        let invoice = match invoice {
            Some(inv) if inv.patient_id == patient.id => inv,
            _ => {
                return Err(DomainError::validation_failed(
                    domain::WRONG_INVOICE_MESSAGE,
                ));
            }
        };

        let allocated: i64 = sqlx::query_scalar(
            r#"
            SELECT COALESCE(SUM(net_vnd), 0)::bigint
            FROM clinic.procedure_entry
            WHERE clinic_id = $1
              AND invoice_id = $2
              AND status <> $3
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(invoice.id)
        .bind(domain::STATUS_VOID)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if allocated + net > invoice.amount_vnd {
            return Err(DomainError::validation_failed(
                domain::OVER_ALLOCATED_MESSAGE,
            ));
        }
        invoice.id
    } else {
        let new_inv_id = Uuid::new_v4();
        let inv_number = invoice_number(payload.entry_date);
        sqlx::query(
            r#"
            INSERT INTO clinic.invoice (
                id, clinic_id, number, patient_id, source, order_id,
                amount_vnd, received_vnd, invoice_date, created_by
            )
            VALUES ($1, $2, $3, $4, 'finance', NULL, $5, 0, $6, $7)
            "#,
        )
        .bind(new_inv_id)
        .bind(ctx.clinic_id)
        .bind(&inv_number)
        .bind(patient.id)
        .bind(net)
        .bind(payload.entry_date)
        .bind(ctx.actor_user_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db_err)?;
        new_inv_id
    };

    let entry_id = Uuid::new_v4();
    let entry: ProcedureEntryRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.procedure_entry (
            id, clinic_id, patient_id, service_id, service_name, terms_version,
            basis, entry_date, invoice_id, owns_invoice, list_vnd, discount_vnd,
            net_vnd, status, note, created_by
        )
        VALUES (
            $1, $2, $3, $4, $5, $6,
            $7, $8, $9, $10, $11, $12,
            $13, $14, $15, $16
        )
        RETURNING
            id, patient_id, service_id, service_name, terms_version, basis,
            entry_date, invoice_id, owns_invoice, list_vnd, discount_vnd,
            net_vnd, status, note, void_reason, version
        "#,
    )
    .bind(entry_id)
    .bind(ctx.clinic_id)
    .bind(patient.id)
    .bind(service.id)
    .bind(&service.name)
    .bind(terms.version_no)
    .bind(&terms.basis)
    .bind(payload.entry_date)
    .bind(invoice_id)
    .bind(owns)
    .bind(payload.list_vnd)
    .bind(payload.discount_vnd)
    .bind(net)
    .bind(domain::STATUS_PENDING)
    .bind(&note)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_finance_db_err)?;

    for (idx, person) in people.iter().enumerate() {
        let position = (idx + 1) as i32;
        sqlx::query(
            r#"
            INSERT INTO clinic.procedure_entry_person (
                id, clinic_id, entry_id, "position", doctor_id, share_bp, rate_bp
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(ctx.clinic_id)
        .bind(entry.id)
        .bind(position)
        .bind(person.doctor_id)
        .bind(person.share_bp as i32)
        .bind(person.rate_bp as i32)
        .execute(&mut *tx)
        .await
        .map_err(map_finance_db_err)?;
    }

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient.id.to_string()));
    details.insert("service_id".to_string(), json!(service.id.to_string()));
    details.insert("terms_version".to_string(), json!(terms.version_no));
    details.insert("net_vnd".to_string(), json!(net));
    details.insert("people".to_string(), json!(people.len()));
    details.insert("invoice_id".to_string(), json!(invoice_id.to_string()));
    details.insert("owns_invoice".to_string(), json!(owns));
    details.insert("month".to_string(), json!(month));
    audit::record(
        &mut tx,
        ctx,
        "finance.entry.create",
        "procedure_entry",
        Some(&entry.id.to_string()),
        Some(details),
    )
    .await?;

    let out = entry_out(&mut tx, ctx, &entry).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

/// Approve a pending entry (`pending -> approved`) before the month is closed.
/// Approving an already approved entry changes nothing.
pub async fn approve_entry(
    db: &ClinicDb,
    ctx: &ActionContext,
    entry_id: Uuid,
) -> DomainResult<EntryOut> {
    require(ctx, Permission::FinanceWrite)?;

    let mut tx = db.begin().await?;
    let initial = load_entry(&mut tx, ctx, entry_id).await?;
    let month = domain::month_of(initial.entry_date);
    lock_month(&mut tx, ctx, &month).await?;
    let mut entry = load_entry(&mut tx, ctx, entry_id).await?;

    if load_period(&mut tx, ctx, &month).await?.is_some() {
        return Err(invalid_state(domain::PERIOD_CLOSED_EDIT_MESSAGE));
    }
    if entry.status == domain::STATUS_VOID {
        return Err(invalid_state(domain::ENTRY_VOID_MESSAGE));
    }

    if entry.status != domain::STATUS_APPROVED {
        let updated: Option<ProcedureEntryRow> = sqlx::query_as(
            r#"
            UPDATE clinic.procedure_entry
            SET status = $1,
                approved_by = $2,
                approved_at = $3,
                version = version + 1,
                updated_at = now()
            WHERE id = $4
              AND clinic_id = $5
              AND version = $6
            RETURNING
                id, patient_id, service_id, service_name, terms_version, basis,
                entry_date, invoice_id, owns_invoice, list_vnd, discount_vnd,
                net_vnd, status, note, void_reason, version
            "#,
        )
        .bind(domain::STATUS_APPROVED)
        .bind(ctx.actor_user_id)
        .bind(now_utc())
        .bind(entry.id)
        .bind(ctx.clinic_id)
        .bind(entry.version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_finance_db_err)?;

        entry = updated.ok_or_else(version_conflict)?;

        let mut details = JsonObject::new();
        details.insert("month".to_string(), json!(month));
        audit::record(
            &mut tx,
            ctx,
            "finance.entry.approve",
            "procedure_entry",
            Some(&entry.id.to_string()),
            Some(details),
        )
        .await?;
    }

    let out = entry_out(&mut tx, ctx, &entry).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

/// Cancel an entry with a reason before the month is closed, provided nothing has been received
/// on its invoice.
pub async fn void_entry(
    db: &ClinicDb,
    ctx: &ActionContext,
    entry_id: Uuid,
    payload: EntryVoid,
) -> DomainResult<EntryOut> {
    require(ctx, Permission::FinanceWrite)?;
    if payload.reason.chars().count() > MAX_REASON_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut tx = db.begin().await?;
    let initial = load_entry(&mut tx, ctx, entry_id).await?;
    let month = domain::month_of(initial.entry_date);
    lock_month(&mut tx, ctx, &month).await?;
    let entry = load_entry(&mut tx, ctx, entry_id).await?;

    if load_period(&mut tx, ctx, &month).await?.is_some() {
        return Err(invalid_state(domain::PERIOD_CLOSED_EDIT_MESSAGE));
    }
    if entry.status == domain::STATUS_VOID {
        return Err(invalid_state(domain::ENTRY_VOID_MESSAGE));
    }

    let reason = payload.reason.trim();
    if reason.is_empty() {
        return Err(DomainError::validation_failed(domain::VOID_REASON_MESSAGE));
    }

    let invoice: Option<InvoiceSummaryRow> = sqlx::query_as(
        r#"
        SELECT id, number, patient_id, amount_vnd, received_vnd, version
        FROM clinic.invoice
        WHERE id = $1
          AND clinic_id = $2
        FOR UPDATE
        "#,
    )
    .bind(entry.invoice_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;
    let invoice = invoice.ok_or_else(|| not_found("hóa đơn"))?;

    if invoice.received_vnd != 0 {
        return Err(invalid_state(domain::VOID_PAID_MESSAGE));
    }

    let mut invoice_zeroed = invoice.amount_vnd == 0;
    if entry.owns_invoice {
        let others: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM clinic.procedure_entry
            WHERE clinic_id = $1
              AND invoice_id = $2
              AND id <> $3
              AND status <> $4
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(invoice.id)
        .bind(entry.id)
        .bind(domain::STATUS_VOID)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_db_err)?;

        if others == 0 {
            let res = sqlx::query(
                r#"
                UPDATE clinic.invoice
                SET amount_vnd = 0,
                    version = version + 1,
                    updated_at = now()
                WHERE id = $1
                  AND clinic_id = $2
                  AND version = $3
                "#,
            )
            .bind(invoice.id)
            .bind(ctx.clinic_id)
            .bind(invoice.version)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;
            if res.rows_affected() == 0 {
                return Err(version_conflict());
            }
            invoice_zeroed = true;
        }
    }

    let updated: Option<ProcedureEntryRow> = sqlx::query_as(
        r#"
        UPDATE clinic.procedure_entry
        SET status = $1,
            void_reason = $2,
            version = version + 1,
            updated_at = now()
        WHERE id = $3
          AND clinic_id = $4
          AND version = $5
        RETURNING
            id, patient_id, service_id, service_name, terms_version, basis,
            entry_date, invoice_id, owns_invoice, list_vnd, discount_vnd,
            net_vnd, status, note, void_reason, version
        "#,
    )
    .bind(domain::STATUS_VOID)
    .bind(reason)
    .bind(entry.id)
    .bind(ctx.clinic_id)
    .bind(entry.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_finance_db_err)?;

    let updated = updated.ok_or_else(version_conflict)?;

    let mut details = JsonObject::new();
    details.insert("month".to_string(), json!(month));
    details.insert("invoice_id".to_string(), json!(invoice.id.to_string()));
    details.insert("invoice_zeroed".to_string(), json!(invoice_zeroed));
    audit::record(
        &mut tx,
        ctx,
        "finance.entry.void",
        "procedure_entry",
        Some(&updated.id.to_string()),
        Some(details),
    )
    .await?;

    let out = entry_out(&mut tx, ctx, &updated).await?;
    tx.commit().await.map_err(map_db_err)?;
    Ok(out)
}

// --------------------------------------------------------------------------------------- periods

/// The last 12 months with their status and, for an open month, what blocks closing it.
pub async fn list_periods(db: &ClinicDb, ctx: &ActionContext) -> DomainResult<PeriodListOut> {
    require(ctx, Permission::FinanceRead)?;
    let current = today_vn();
    let months = domain::previous_months(current, HISTORY_MONTHS);
    let first = domain::parse_month(months.last().map(String::as_str).unwrap_or(""))
        .map_err(map_pure_domain_err)?;
    let after = domain::next_month_start(
        domain::parse_month(months.first().map(String::as_str).unwrap_or(""))
            .map_err(map_pure_domain_err)?,
    );

    let mut tx = db.begin().await?;
    let facts = load_facts(&mut tx, ctx, first, after, false).await?;
    let period_rows: Vec<FinancePeriodRow> = sqlx::query_as(
        r#"
        SELECT month, status, closed_at, paid_at, reference, snapshot
        FROM clinic.finance_period
        WHERE clinic_id = $1
          AND month = ANY($2)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&months)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;
    tx.commit().await.map_err(map_db_err)?;

    let periods: HashMap<String, FinancePeriodRow> = period_rows
        .into_iter()
        .map(|p| (p.month.clone(), p))
        .collect();

    let mut by_month: HashMap<String, Vec<EntryFacts>> = HashMap::new();
    for fact in facts {
        by_month
            .entry(domain::month_of(fact.entry_date))
            .or_default()
            .push(fact);
    }

    let mut items = Vec::with_capacity(months.len());
    for month in months {
        let entries = by_month.get(&month).map(Vec::as_slice).unwrap_or(&[]);
        let period = periods.get(&month);
        let month_start = domain::parse_month(&month).map_err(map_pure_domain_err)?;
        let blocker = if period.is_some() {
            None
        } else {
            domain::close_blocker(month_start, current, entries).map(str::to_string)
        };
        let status = match period {
            Some(p) => PeriodStatus::from_str(&p.status).map_err(|_| {
                tracing::error!(status = %p.status, "invalid status stored in clinic.finance_period");
                DomainError::internal("Dữ liệu kỳ tài chính không hợp lệ.")
            })?,
            None => PeriodStatus::Open,
        };
        let pending_count = entries
            .iter()
            .filter(|e| e.status == domain::STATUS_PENDING)
            .count() as i64;
        items.push(PeriodRowOut {
            month,
            status,
            entry_count: entries.len() as i64,
            pending_count,
            closable: period.is_none() && blocker.is_none(),
            blocker,
            closed_at: period.map(|p| to_vn(p.closed_at)),
            paid_at: period.and_then(|p| p.paid_at.map(to_vn)),
            reference: period.and_then(|p| p.reference.clone()),
        });
    }

    Ok(PeriodListOut {
        today: current,
        items,
    })
}

/// Close a month that has ended and freeze its commission table into `clinic.finance_period.snapshot`.
pub async fn close_period(
    db: &ClinicDb,
    ctx: &ActionContext,
    month: &str,
) -> DomainResult<FinancePeriodOut> {
    require(ctx, Permission::FinancePeriodClose)?;
    let first = domain::parse_month(month).map_err(map_pure_domain_err)?;
    let after = domain::next_month_start(first);

    let mut tx = db.begin().await?;
    lock_month(&mut tx, ctx, month).await?;
    if load_period(&mut tx, ctx, month).await?.is_some() {
        return Err(invalid_state(domain::PERIOD_CLOSED_MESSAGE));
    }

    let facts = load_facts(&mut tx, ctx, first, after, true).await?;
    if let Some(blocker) = domain::close_blocker(first, today_vn(), &facts) {
        return Err(invalid_state(blocker));
    }

    let rows = domain::compute_rows(&facts);
    let doctor_ids: Vec<Uuid> = rows.iter().map(|r| r.doctor_id).collect();
    let names = load_names(&mut tx, ctx, &doctor_ids).await?;
    let snapshot_values: Vec<Value> = rows
        .iter()
        .map(|row| {
            let name = names.get(&row.doctor_id).map(String::as_str).unwrap_or("");
            domain::snapshot_row_value(row, name)
        })
        .collect();

    let period: FinancePeriodRow = sqlx::query_as(
        r#"
        INSERT INTO clinic.finance_period (
            clinic_id, month, status, closed_at, closed_by, snapshot
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING month, status, closed_at, paid_at, reference, snapshot
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(month)
    .bind(PeriodStatus::Closed.as_str())
    .bind(now_utc())
    .bind(ctx.actor_user_id)
    .bind(Json(Value::Array(snapshot_values)))
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("month".to_string(), json!(month));
    details.insert("entries".to_string(), json!(facts.len()));
    details.insert("rows".to_string(), json!(rows.len()));
    audit::record(
        &mut tx,
        ctx,
        "finance.period.close",
        "finance_period",
        Some(month),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    period_out(month, Some(&period))
}

/// Confirm the payout of a closed month with its voucher reference.
pub async fn pay_period(
    db: &ClinicDb,
    ctx: &ActionContext,
    month: &str,
    payload: PeriodPay,
) -> DomainResult<FinancePeriodOut> {
    require(ctx, Permission::FinanceWrite)?;
    domain::parse_month(month).map_err(map_pure_domain_err)?;

    if payload.reference.chars().count() > MAX_REFERENCE_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    let reference = payload.reference.trim();
    if reference.is_empty() {
        return Err(DomainError::validation_failed("Cần mã chứng từ chi"));
    }

    let mut tx = db.begin().await?;
    lock_month(&mut tx, ctx, month).await?;
    let period = load_period(&mut tx, ctx, month)
        .await?
        .ok_or_else(|| invalid_state(domain::CLOSE_BEFORE_PAY_MESSAGE))?;
    if period.status == PeriodStatus::Paid.as_str() {
        return Err(invalid_state(PERIOD_PAID_MESSAGE));
    }

    let updated: FinancePeriodRow = sqlx::query_as(
        r#"
        UPDATE clinic.finance_period
        SET status = $1,
            reference = $2,
            paid_at = $3,
            paid_by = $4
        WHERE clinic_id = $5
          AND month = $6
        RETURNING month, status, closed_at, paid_at, reference, snapshot
        "#,
    )
    .bind(PeriodStatus::Paid.as_str())
    .bind(reference)
    .bind(now_utc())
    .bind(ctx.actor_user_id)
    .bind(ctx.clinic_id)
    .bind(month)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("month".to_string(), json!(month));
    audit::record(
        &mut tx,
        ctx,
        "finance.period.pay",
        "finance_period",
        Some(month),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    period_out(month, Some(&updated))
}

// ------------------------------------------------------------------------------------------- csv

/// Render the commission table of a month as Excel-ready UTF-8 CSV (with BOM), in the caller's
/// projection.
pub async fn export_csv(
    db: &ClinicDb,
    ctx: &ActionContext,
    month: &str,
    scope: Option<FinanceScope>,
) -> DomainResult<String> {
    let chosen = resolve_scope(ctx, scope)?;
    domain::parse_month(month).map_err(map_pure_domain_err)?;

    let mut tx = db.begin().await?;
    let period = load_period(&mut tx, ctx, month).await?;
    let (_, all_rows) = load_month_rows(&mut tx, ctx, month, period.as_ref()).await?;
    tx.commit().await.map_err(map_db_err)?;

    let rows = projected(all_rows, chosen, ctx);
    Ok(domain::render_csv(&rows))
}
