//! Service catalog and versioned price/rate terms snapshots (`clinic.service`, `clinic.service_version`).
//!
//! 1:1 Rust port of `pema/clinic/actions/services.py`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::catalog::{
    ServiceCreate, ServiceDetailOut, ServiceOut, ServiceTermsOut, ServiceUpdate, CODE_PATTERN,
};
use crm_contracts::common::JsonObject;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::{has_permission, require, require_any, ActionContext, Permission};
use crm_db_core::{
    audit, check_version, is_unique_violation, map_db_err, not_found, service_terms_snapshot_tx,
    version_conflict, ClinicDb, ServiceTermsSnapshot,
};
use regex::Regex;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Postgres, Row, Transaction};
use uuid::Uuid;

pub const READ_PERMISSIONS: &[Permission] = &[
    Permission::AppointmentRead,
    Permission::AdminRules,
    Permission::FinanceWrite,
];

const MAX_PRICE_VND: i64 = 1_000_000_000;
const MAX_RATE_BP: i32 = 10_000;
const MIN_DURATION_MIN: i32 = 5;
const MAX_DURATION_MIN: i32 = 480;
const MAX_BUFFER_MIN: i32 = 120;
const MAX_NAME_CHARS: usize = 120;
const MAX_ROOM_IDS: usize = 50;

static CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(CODE_PATTERN).expect("valid service code regex"));

fn payroll_visible(ctx: &ActionContext) -> bool {
    has_permission(ctx, Permission::AdminRules) || has_permission(ctx, Permission::FinanceWrite)
}

#[derive(Debug, Clone)]
pub struct ServiceRow {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub active: bool,
    pub protocol_code: Option<String>,
    pub room_ids: Vec<Uuid>,
    pub terms_version: i32,
    pub version: i32,
}

impl<'r> FromRow<'r, PgRow> for ServiceRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            name: row.try_get("name")?,
            active: row.try_get("active")?,
            protocol_code: row.try_get("protocol_code")?,
            room_ids: row.try_get("room_ids")?,
            terms_version: row.try_get("terms_version")?,
            version: row.try_get("version")?,
        })
    }
}

/// Convert a [`ServiceTermsSnapshot`] into wire DTO [`ServiceTermsOut`].
pub fn terms_out(row: &ServiceTermsSnapshot, payroll: bool) -> DomainResult<ServiceTermsOut> {
    row.to_out(payroll)
}

/// Convert a [`ServiceRow`] and its current [`ServiceTermsSnapshot`] into wire DTO [`ServiceOut`].
pub fn service_out(
    service: &ServiceRow,
    terms: &ServiceTermsSnapshot,
    payroll: bool,
) -> DomainResult<ServiceOut> {
    let basis = if payroll {
        Some(terms.basis_enum()?)
    } else {
        None
    };
    Ok(ServiceOut {
        id: service.id,
        code: service.code.clone(),
        name: service.name.clone(),
        active: service.active,
        protocol_code: service.protocol_code.clone(),
        room_ids: service.room_ids.clone(),
        price_vnd: terms.price_vnd,
        rate_bp: payroll.then_some(terms.rate_bp),
        basis,
        duration_min: terms.duration_min,
        buffer_min: terms.buffer_min,
        terms_version: service.terms_version,
        version: service.version,
    })
}

fn validate_code(code: &str) -> DomainResult<()> {
    if !CODE_RE.is_match(code) {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

fn validate_name(name: &str) -> DomainResult<()> {
    let len = name.chars().count();
    if len == 0 || len > MAX_NAME_CHARS {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    Ok(())
}

fn validate_create(payload: &ServiceCreate) -> DomainResult<()> {
    validate_code(&payload.code)?;
    validate_name(&payload.name)?;
    if !(0..=MAX_PRICE_VND).contains(&payload.price_vnd)
        || !(0..=MAX_RATE_BP).contains(&payload.rate_bp)
        || !(MIN_DURATION_MIN..=MAX_DURATION_MIN).contains(&payload.duration_min)
        || !(0..=MAX_BUFFER_MIN).contains(&payload.buffer_min)
        || payload.room_ids.len() > MAX_ROOM_IDS
    {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }
    if let Some(ref proto) = payload.protocol_code {
        validate_code(proto)?;
    }
    Ok(())
}

fn validate_update(payload: &ServiceUpdate) -> DomainResult<()> {
    if let Some(ref name) = payload.name {
        validate_name(name)?;
    }
    if let Some(Some(ref proto)) = payload.protocol_code {
        validate_code(proto)?;
    }
    if let Some(ref rooms) = payload.room_ids {
        if rooms.len() > MAX_ROOM_IDS {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(price) = payload.price_vnd {
        if !(0..=MAX_PRICE_VND).contains(&price) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(rate) = payload.rate_bp {
        if !(0..=MAX_RATE_BP).contains(&rate) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(duration) = payload.duration_min {
        if !(MIN_DURATION_MIN..=MAX_DURATION_MIN).contains(&duration) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    if let Some(buffer) = payload.buffer_min {
        if !(0..=MAX_BUFFER_MIN).contains(&buffer) {
            return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
        }
    }
    Ok(())
}

async fn load_service_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    service_id: Uuid,
) -> DomainResult<ServiceRow> {
    let row: Option<ServiceRow> = sqlx::query_as(
        r#"
        SELECT id, code, name, active, protocol_code, room_ids, terms_version, version
        FROM clinic.service
        WHERE id = $1
          AND clinic_id = $2
        LIMIT 1
        "#,
    )
    .bind(service_id)
    .bind(ctx.clinic_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    row.ok_or_else(|| not_found("dịch vụ"))
}

async fn check_links_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    protocol_code: Option<&str>,
    room_ids: &[Uuid],
) -> DomainResult<()> {
    if let Some(code) = protocol_code {
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM clinic.protocol
            WHERE clinic_id = $1
              AND code = $2
            LIMIT 1
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(code)
        .fetch_optional(&mut **tx)
        .await
        .map_err(map_db_err)?;

        if found.is_none() {
            return Err(DomainError::validation_failed(
                "Giao thức theo dõi không tồn tại.",
            ));
        }
    }

    if !room_ids.is_empty() {
        let wanted: HashSet<Uuid> = room_ids.iter().copied().collect();
        let wanted_vec: Vec<Uuid> = wanted.iter().copied().collect();
        let found_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM clinic.room
            WHERE clinic_id = $1
              AND id = ANY($2)
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(&wanted_vec)
        .fetch_all(&mut **tx)
        .await
        .map_err(map_db_err)?;

        let found_set: HashSet<Uuid> = found_ids.into_iter().collect();
        if found_set != wanted {
            return Err(DomainError::validation_failed(
                "Có phòng không tồn tại trong danh sách phòng.",
            ));
        }
    }
    Ok(())
}

/// List clinic services (`GET /services`).
pub async fn list_services(
    db: &ClinicDb,
    ctx: &ActionContext,
    active: Option<bool>,
) -> DomainResult<Vec<ServiceOut>> {
    require_any(ctx, READ_PERMISSIONS)?;
    let payroll = payroll_visible(ctx);

    let mut tx = db.begin().await?;
    let services: Vec<ServiceRow> = sqlx::query_as(
        r#"
        SELECT id, code, name, active, protocol_code, room_ids, terms_version, version
        FROM clinic.service
        WHERE clinic_id = $1
          AND ($2::boolean IS NULL OR active = $2)
        ORDER BY name ASC, code ASC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(active)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    if services.is_empty() {
        tx.commit().await.map_err(map_db_err)?;
        return Ok(Vec::new());
    }

    let service_ids: Vec<Uuid> = services.iter().map(|s| s.id).collect();
    let wanted_versions: HashMap<Uuid, i32> =
        services.iter().map(|s| (s.id, s.terms_version)).collect();

    let all_terms: Vec<ServiceTermsSnapshot> = sqlx::query_as(
        r#"
        SELECT
            id, clinic_id, service_id, version_no, price_vnd, rate_bp,
            basis, duration_min, buffer_min, changed_by, created_at
        FROM clinic.service_version
        WHERE clinic_id = $1
          AND service_id = ANY($2)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&service_ids)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let current_terms: HashMap<Uuid, ServiceTermsSnapshot> = all_terms
        .into_iter()
        .filter(|t| wanted_versions.get(&t.service_id) == Some(&t.version_no))
        .map(|t| (t.service_id, t))
        .collect();

    let mut out = Vec::with_capacity(services.len());
    for service in &services {
        if let Some(terms) = current_terms.get(&service.id) {
            out.push(service_out(service, terms, payroll)?);
        }
    }
    Ok(out)
}

/// Get one service with full snapshot history (`GET /services/:service_id`).
pub async fn get_service(
    db: &ClinicDb,
    ctx: &ActionContext,
    service_id: Uuid,
) -> DomainResult<ServiceDetailOut> {
    require_any(ctx, READ_PERMISSIONS)?;
    let payroll = payroll_visible(ctx);

    let mut tx = db.begin().await?;
    let service = load_service_tx(&mut tx, ctx, service_id).await?;

    let history_rows: Vec<ServiceTermsSnapshot> = sqlx::query_as(
        r#"
        SELECT
            id, clinic_id, service_id, version_no, price_vnd, rate_bp,
            basis, duration_min, buffer_min, changed_by, created_at
        FROM clinic.service_version
        WHERE clinic_id = $1
          AND service_id = $2
        ORDER BY version_no DESC
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(service.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let current = history_rows
        .iter()
        .find(|h| h.version_no == service.terms_version)
        .ok_or_else(|| not_found("điều khoản dịch vụ"))?;

    let base = service_out(&service, current, payroll)?;
    let mut history = Vec::with_capacity(history_rows.len());
    for row in &history_rows {
        history.push(terms_out(row, payroll)?);
    }

    Ok(ServiceDetailOut {
        id: base.id,
        code: base.code,
        name: base.name,
        active: base.active,
        protocol_code: base.protocol_code,
        room_ids: base.room_ids,
        price_vnd: base.price_vnd,
        rate_bp: base.rate_bp,
        basis: base.basis,
        duration_min: base.duration_min,
        buffer_min: base.buffer_min,
        terms_version: base.terms_version,
        version: base.version,
        history,
    })
}

/// Create a service with its first terms snapshot (`POST /services`).
pub async fn create_service(
    db: &ClinicDb,
    ctx: &ActionContext,
    payload: ServiceCreate,
) -> DomainResult<ServiceOut> {
    require(ctx, Permission::AdminRules)?;
    validate_create(&payload)?;

    let mut tx = db.begin().await?;
    check_links_tx(
        &mut tx,
        ctx,
        payload.protocol_code.as_deref(),
        &payload.room_ids,
    )
    .await?;

    let inserted_service: Result<ServiceRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO clinic.service (
            clinic_id, code, name, active, protocol_code, room_ids, terms_version, version
        )
        VALUES ($1, $2, $3, $4, $5, $6, 1, 1)
        RETURNING id, code, name, active, protocol_code, room_ids, terms_version, version
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(&payload.code)
    .bind(&payload.name)
    .bind(payload.active)
    .bind(&payload.protocol_code)
    .bind(&payload.room_ids)
    .fetch_one(&mut *tx)
    .await;

    let service = match inserted_service {
        Ok(row) => row,
        Err(err) if is_unique_violation(&err) => {
            return Err(DomainError::validation_failed("Mã dịch vụ đã tồn tại."));
        }
        Err(err) => return Err(map_db_err(err)),
    };

    let inserted_terms: Result<ServiceTermsSnapshot, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO clinic.service_version (
            clinic_id, service_id, version_no, price_vnd, rate_bp,
            basis, duration_min, buffer_min, changed_by
        )
        VALUES ($1, $2, 1, $3, $4, $5, $6, $7, $8)
        RETURNING
            id, clinic_id, service_id, version_no, price_vnd, rate_bp,
            basis, duration_min, buffer_min, changed_by, created_at
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(service.id)
    .bind(payload.price_vnd)
    .bind(payload.rate_bp)
    .bind(payload.basis.as_str())
    .bind(payload.duration_min)
    .bind(payload.buffer_min)
    .bind(ctx.actor_user_id)
    .fetch_one(&mut *tx)
    .await;

    let terms = match inserted_terms {
        Ok(row) => row,
        Err(err) if is_unique_violation(&err) => {
            return Err(DomainError::validation_failed("Mã dịch vụ đã tồn tại."));
        }
        Err(err) => return Err(map_db_err(err)),
    };

    let mut details = JsonObject::new();
    details.insert("code".to_string(), json!(&service.code));
    details.insert("terms_version".to_string(), json!(1));
    details.insert("active".to_string(), json!(service.active));
    audit::record(
        &mut tx,
        ctx,
        "service.create",
        "service",
        Some(&service.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    service_out(&service, &terms, true)
}

/// Update a service (`PATCH /services/:service_id`). Any change of terms inserts a new snapshot.
pub async fn update_service(
    db: &ClinicDb,
    ctx: &ActionContext,
    service_id: Uuid,
    payload: ServiceUpdate,
) -> DomainResult<ServiceOut> {
    require(ctx, Permission::AdminRules)?;
    validate_update(&payload)?;

    let mut tx = db.begin().await?;
    let service = load_service_tx(&mut tx, ctx, service_id).await?;
    check_version(service.version, payload.version)?;

    let current =
        service_terms_snapshot_tx(&mut *tx, ctx.clinic_id, service.id, Some(service.terms_version))
            .await?;

    if payload.protocol_code.is_some() || payload.room_ids.is_some() {
        let proto_to_check = payload
            .protocol_code
            .as_ref()
            .and_then(|inner| inner.as_deref());
        let rooms_to_check = payload.room_ids.as_deref().unwrap_or(&[]);
        check_links_tx(&mut tx, ctx, proto_to_check, rooms_to_check).await?;
    }

    let mut next_name = service.name.clone();
    let mut next_active = service.active;
    let mut next_protocol_code = service.protocol_code.clone();
    let mut next_room_ids = service.room_ids.clone();
    let mut changed: Vec<&'static str> = Vec::new();

    if let Some(ref name) = payload.name {
        if name != &service.name {
            next_name = name.clone();
            changed.push("name");
        }
    }
    if let Some(active) = payload.active {
        if active != service.active {
            next_active = active;
            changed.push("active");
        }
    }
    if let Some(ref proto) = payload.protocol_code {
        if proto != &service.protocol_code {
            next_protocol_code = proto.clone();
            changed.push("protocol_code");
        }
    }
    if let Some(ref rooms) = payload.room_ids {
        let new_set: HashSet<Uuid> = rooms.iter().copied().collect();
        let old_set: HashSet<Uuid> = service.room_ids.iter().copied().collect();
        if new_set != old_set {
            next_room_ids = rooms.clone();
            changed.push("room_ids");
        }
    }

    let price = payload.price_vnd.unwrap_or(current.price_vnd);
    let rate = payload.rate_bp.unwrap_or(current.rate_bp);
    let basis = payload
        .basis
        .map(|b| b.as_str().to_string())
        .unwrap_or_else(|| current.basis.clone());
    let duration = payload.duration_min.unwrap_or(current.duration_min);
    let buffer = payload.buffer_min.unwrap_or(current.buffer_min);

    let mut term_changes: Vec<&'static str> = Vec::new();
    if price != current.price_vnd {
        term_changes.push("price_vnd");
    }
    if rate != current.rate_bp {
        term_changes.push("rate_bp");
    }
    if basis != current.basis {
        term_changes.push("basis");
    }
    if duration != current.duration_min {
        term_changes.push("duration_min");
    }
    if buffer != current.buffer_min {
        term_changes.push("buffer_min");
    }

    let has_new_terms = !term_changes.is_empty();
    let next_terms_version = if has_new_terms {
        changed.extend(term_changes);
        current.version_no + 1
    } else {
        service.terms_version
    };

    if changed.is_empty() {
        tx.commit().await.map_err(map_db_err)?;
        return service_out(&service, &current, true);
    }

    let maybe_updated: Option<ServiceRow> = sqlx::query_as(
        r#"
        UPDATE clinic.service
        SET name = $1,
            active = $2,
            protocol_code = $3,
            room_ids = $4,
            terms_version = $5,
            version = version + 1
        WHERE id = $6
          AND clinic_id = $7
          AND version = $8
        RETURNING id, code, name, active, protocol_code, room_ids, terms_version, version
        "#,
    )
    .bind(&next_name)
    .bind(next_active)
    .bind(&next_protocol_code)
    .bind(&next_room_ids)
    .bind(next_terms_version)
    .bind(service.id)
    .bind(ctx.clinic_id)
    .bind(service.version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let updated_service = maybe_updated.ok_or_else(version_conflict)?;

    let new_terms: Option<ServiceTermsSnapshot> = if has_new_terms {
        let inserted: Result<ServiceTermsSnapshot, sqlx::Error> = sqlx::query_as(
            r#"
            INSERT INTO clinic.service_version (
                clinic_id, service_id, version_no, price_vnd, rate_bp,
                basis, duration_min, buffer_min, changed_by
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, clinic_id, service_id, version_no, price_vnd, rate_bp,
                basis, duration_min, buffer_min, changed_by, created_at
            "#,
        )
        .bind(ctx.clinic_id)
        .bind(updated_service.id)
        .bind(next_terms_version)
        .bind(price)
        .bind(rate)
        .bind(&basis)
        .bind(duration)
        .bind(buffer)
        .bind(ctx.actor_user_id)
        .fetch_one(&mut *tx)
        .await;

        match inserted {
            Ok(row) => Some(row),
            Err(err) if is_unique_violation(&err) => return Err(version_conflict()),
            Err(err) => return Err(map_db_err(err)),
        }
    } else {
        None
    };

    let mut details = JsonObject::new();
    details.insert("changed_fields".to_string(), json!(changed));
    details.insert(
        "terms_version".to_string(),
        json!(updated_service.terms_version),
    );
    details.insert("new_terms_version".to_string(), json!(new_terms.is_some()));
    audit::record(
        &mut tx,
        ctx,
        "service.update",
        "service",
        Some(&updated_service.id.to_string()),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;
    service_out(
        &updated_service,
        new_terms.as_ref().unwrap_or(&current),
        true,
    )
}
