//! Synthetic catalog seeder (rooms, services, protocol, room block) and idempotent product
//! catalog importer (`clinic.product` / `clinic.catalog_import`).
//!
//! Ported 1:1 from `pema/clinic/actions/catalog_seed.py` and `pema/clinic/actions/catalog.py`.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, NaiveTime};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use uuid::Uuid;

use crm_contracts::orders::CatalogImportOut;
use crm_contracts::{require, ActionContext, DomainError, DomainResult, JsonObject, Permission};
use crm_domain::orders::{catalog_hash, CatalogRow, PRESCRIPTION};

use crate::audit::{db_error, record_tx};
use crate::seed::uuid_v5;

const CATALOG_NAMESPACE: Uuid = Uuid::from_u128(0x6f1c_2b0e_0000_4000_8000_0000_0000_b4a4);

/// The four sample clinic rooms seeded by [`seed_default_catalog`].
pub const ROOMS: &[&str] = &[
    "Khám da liễu",
    "Tư vấn chuyên sâu",
    "Laser & thủ thuật",
    "Chăm sóc da",
];

/// Sample service definition seeded by [`seed_default_catalog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoServiceDef {
    pub code: &'static str,
    pub name: &'static str,
    pub price_vnd: i64,
    pub rate_bp: i32,
    pub duration_min: i32,
    pub buffer_min: i32,
    pub room_indices: &'static [usize],
    pub protocol_code: Option<&'static str>,
}

/// The four sample services with commission terms from `catalog_seed.py`.
pub const SERVICES: &[DemoServiceDef] = &[
    DemoServiceDef {
        code: "follow-up-visit",
        name: "Tái khám & đánh giá",
        price_vnd: 300_000,
        rate_bp: 1000,
        duration_min: 30,
        buffer_min: 0,
        room_indices: &[0, 1],
        protocol_code: None,
    },
    DemoServiceDef {
        code: "dermatology-consult",
        name: "Tư vấn da liễu",
        price_vnd: 500_000,
        rate_bp: 1500,
        duration_min: 45,
        buffer_min: 15,
        room_indices: &[0, 1],
        protocol_code: None,
    },
    DemoServiceDef {
        code: "laser-co2",
        name: "Laser theo chỉ định",
        price_vnd: 2_500_000,
        rate_bp: 2000,
        duration_min: 45,
        buffer_min: 15,
        room_indices: &[2],
        protocol_code: Some("laser-co2"),
    },
    DemoServiceDef {
        code: "skin-care",
        name: "Chăm sóc theo chỉ định",
        price_vnd: 1_200_000,
        rate_bp: 1200,
        duration_min: 45,
        buffer_min: 15,
        room_indices: &[3],
        protocol_code: None,
    },
];

/// Fixed demo room maintenance block date (`2026-09-21`).
pub const BLOCK_DAY: NaiveDate = match NaiveDate::from_ymd_opt(2026, 9, 21) {
    Some(d) => d,
    None => panic!("2026-09-21 is a valid date"),
};

/// Deterministic UUIDv5 for demo room `index` in `clinic_id`.
pub fn demo_room_id(clinic_id: Uuid, index: usize) -> Uuid {
    let key = format!("room:{clinic_id}:{index}");
    uuid_v5(&CATALOG_NAMESPACE, key.as_bytes())
}

/// Seed the sample rooms, services, `laser-co2` protocol, and room block (idempotent).
///
/// Returns `Ok(false)` when `clinic.service` already contains at least one row for `ctx.clinic_id`.
pub async fn seed_default_catalog(pool: &PgPool, ctx: &ActionContext) -> DomainResult<bool> {
    let mut tx = pool.begin().await.map_err(db_error)?;

    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM clinic.service WHERE clinic_id = $1 LIMIT 1")
            .bind(ctx.clinic_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
    if existing.is_some() {
        tx.commit().await.map_err(db_error)?;
        return Ok(false);
    }

    let has_protocol: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM clinic.protocol WHERE clinic_id = $1 AND code = 'laser-co2'",
    )
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;

    if has_protocol.is_none() {
        let milestones = json!([
            {"rule_key": "d1", "day": 1},
            {"rule_key": "d3", "day": 3},
            {"rule_key": "d7", "day": 7},
        ]);
        sqlx::query(
            "INSERT INTO clinic.protocol (clinic_id, code, name, milestones, followup_days, window_days) \
             VALUES ($1, 'laser-co2', 'Laser CO2', $2, 30, 45) \
             ON CONFLICT (clinic_id, code) DO NOTHING",
        )
        .bind(ctx.clinic_id)
        .bind(sqlx::types::Json(milestones))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }

    let mut room_ids = Vec::with_capacity(ROOMS.len());
    for (idx, name) in ROOMS.iter().enumerate() {
        let room_id = demo_room_id(ctx.clinic_id, idx);
        sqlx::query(
            "INSERT INTO clinic.room (id, clinic_id, name) VALUES ($1, $2, $3) \
             ON CONFLICT (clinic_id, name) DO NOTHING",
        )
        .bind(room_id)
        .bind(ctx.clinic_id)
        .bind(*name)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        room_ids.push(room_id);
    }

    for svc in SERVICES {
        let svc_rooms: Vec<Uuid> = svc.room_indices.iter().map(|&i| room_ids[i]).collect();
        let service_id: Uuid = sqlx::query_scalar(
            "INSERT INTO clinic.service (clinic_id, code, name, protocol_code, room_ids) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING id",
        )
        .bind(ctx.clinic_id)
        .bind(svc.code)
        .bind(svc.name)
        .bind(svc.protocol_code)
        .bind(&svc_rooms)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;

        sqlx::query(
            "INSERT INTO clinic.service_version \
             (clinic_id, service_id, version_no, price_vnd, rate_bp, basis, duration_min, buffer_min, changed_by) \
             VALUES ($1, $2, 1, $3, $4, 'net', $5, $6, $7)",
        )
        .bind(ctx.clinic_id)
        .bind(service_id)
        .bind(svc.price_vnd)
        .bind(svc.rate_bp)
        .bind(svc.duration_min)
        .bind(svc.buffer_min)
        .bind(ctx.actor_user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }

    let block_start = NaiveTime::from_hms_opt(14, 0, 0).expect("14:00:00 is valid");
    let block_end = NaiveTime::from_hms_opt(15, 0, 0).expect("15:00:00 is valid");
    sqlx::query(
        "INSERT INTO clinic.room_block (clinic_id, room_id, day, starts_at, ends_at, reason) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(ctx.clinic_id)
    .bind(room_ids[2])
    .bind(BLOCK_DAY)
    .bind(block_start)
    .bind(block_end)
    .bind("Bảo trì thiết bị laser")
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    let clinic_id_str = ctx.clinic_id.to_string();
    let mut details = JsonObject::new();
    details.insert("rooms".to_string(), json!(ROOMS.len()));
    details.insert("services".to_string(), json!(SERVICES.len()));
    record_tx(
        &mut tx,
        ctx,
        "seed.catalog",
        "clinic",
        Some(&clinic_id_str),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(db_error)?;
    Ok(true)
}

#[derive(Debug)]
struct ExistingProductRow {
    code: String,
    name: String,
    unit: String,
    source_type: String,
    route: String,
    price_vnd: i64,
    vat: Decimal,
    price_before_tax: Decimal,
    row_number: i32,
    batch: String,
    serial: String,
    active: bool,
}

impl<'r> FromRow<'r, PgRow> for ExistingProductRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            code: row.try_get("code")?,
            name: row.try_get("name")?,
            unit: row.try_get("unit")?,
            source_type: row.try_get("source_type")?,
            route: row.try_get("route")?,
            price_vnd: row.try_get("price_vnd")?,
            vat: row.try_get("vat")?,
            price_before_tax: row.try_get("price_before_tax")?,
            row_number: row.try_get("row_number")?,
            batch: row.try_get("batch")?,
            serial: row.try_get("serial")?,
            active: row.try_get("active")?,
        })
    }
}

fn product_differs(existing: &ExistingProductRow, incoming: &CatalogRow) -> bool {
    let existing_vat = existing.vat.to_f64().unwrap_or(0.0);
    let existing_pbt = existing.price_before_tax.to_f64().unwrap_or(0.0);
    !existing.active
        || existing.name != incoming.name
        || existing.unit != incoming.unit
        || existing.source_type != incoming.source_type
        || existing.route != incoming.route
        || existing.price_vnd != incoming.price_vnd
        || existing_vat != incoming.vat
        || existing_pbt != incoming.price_before_tax
        || i64::from(existing.row_number) != incoming.row_number
        || existing.batch != incoming.batch
        || existing.serial != incoming.serial
}

fn decimal_from_f64(value: f64) -> Decimal {
    Decimal::from_f64_retain(value).unwrap_or(Decimal::ZERO)
}

/// Idempotent product catalog import into `clinic.product` and `clinic.catalog_import`
/// (1:1 port of `pema/clinic/actions/catalog.py::import_catalog`).
pub async fn import_product_catalog(
    pool: &PgPool,
    ctx: &ActionContext,
    rows: &[CatalogRow],
    source_name: &str,
    source_sha256: Option<&str>,
) -> DomainResult<CatalogImportOut> {
    require(ctx, Permission::AdminRules)?;
    if rows.is_empty() {
        return Err(DomainError::validation_failed("Catalog trống."));
    }
    let digest = catalog_hash(rows);

    let mut tx = pool.begin().await.map_err(db_error)?;

    let last_sha: Option<String> = sqlx::query_scalar(
        "SELECT sha256 FROM clinic.catalog_import \
         WHERE clinic_id = $1 ORDER BY imported_at DESC, id LIMIT 1",
    )
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;

    let existing_rows: Vec<ExistingProductRow> = sqlx::query_as(
        "SELECT code, name, unit, source_type, route, price_vnd, vat, price_before_tax, \
         row_number, batch, serial, active \
         FROM clinic.product WHERE clinic_id = $1 ORDER BY row_number, code",
    )
    .bind(ctx.clinic_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;

    let existing: HashMap<String, ExistingProductRow> = existing_rows
        .into_iter()
        .map(|r| (r.code.clone(), r))
        .collect();

    let incoming_codes: HashSet<&str> = rows.iter().map(|r| r.code.as_str()).collect();
    let existing_codes: HashSet<&str> = existing.keys().map(String::as_str).collect();

    if last_sha.as_deref() == Some(digest.as_str())
        && existing_codes == incoming_codes
        && rows
            .iter()
            .all(|r| existing.get(&r.code).is_some_and(|e| !product_differs(e, r)))
    {
        tx.commit().await.map_err(db_error)?;
        let total = rows.len() as i64;
        return Ok(CatalogImportOut {
            total,
            created: 0,
            updated: 0,
            unchanged: total,
            deactivated: 0,
            sha256: digest,
            unchanged_run: true,
        });
    }

    let mut created = 0i64;
    let mut updated = 0i64;
    let mut unchanged = 0i64;

    for incoming in rows {
        let vat_dec = decimal_from_f64(incoming.vat);
        let pbt_dec = decimal_from_f64(incoming.price_before_tax);
        let row_num = i32::try_from(incoming.row_number).unwrap_or(0);

        match existing.get(&incoming.code) {
            None => {
                sqlx::query(
                    "INSERT INTO clinic.product \
                     (clinic_id, code, name, unit, source_type, route, price_vnd, vat, \
                      price_before_tax, row_number, batch, serial, active, catalog_hash) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, true, $13)",
                )
                .bind(ctx.clinic_id)
                .bind(&incoming.code)
                .bind(&incoming.name)
                .bind(&incoming.unit)
                .bind(&incoming.source_type)
                .bind(&incoming.route)
                .bind(incoming.price_vnd)
                .bind(vat_dec)
                .bind(pbt_dec)
                .bind(row_num)
                .bind(&incoming.batch)
                .bind(&incoming.serial)
                .bind(&digest)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                created += 1;
            }
            Some(row) if product_differs(row, incoming) => {
                sqlx::query(
                    "UPDATE clinic.product SET \
                     name = $3, unit = $4, source_type = $5, route = $6, price_vnd = $7, \
                     vat = $8, price_before_tax = $9, row_number = $10, batch = $11, \
                     serial = $12, active = true, catalog_hash = $13 \
                     WHERE clinic_id = $1 AND code = $2",
                )
                .bind(ctx.clinic_id)
                .bind(&incoming.code)
                .bind(&incoming.name)
                .bind(&incoming.unit)
                .bind(&incoming.source_type)
                .bind(&incoming.route)
                .bind(incoming.price_vnd)
                .bind(vat_dec)
                .bind(pbt_dec)
                .bind(row_num)
                .bind(&incoming.batch)
                .bind(&incoming.serial)
                .bind(&digest)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                updated += 1;
            }
            Some(_) => {
                unchanged += 1;
            }
        }
    }

    let mut deactivated = 0i64;
    for (code, row) in &existing {
        if !incoming_codes.contains(code.as_str()) && row.active {
            sqlx::query(
                "UPDATE clinic.product SET active = false WHERE clinic_id = $1 AND code = $2",
            )
            .bind(ctx.clinic_id)
            .bind(code)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            deactivated += 1;
        }
    }

    let prescription_rows = rows
        .iter()
        .filter(|r| r.route == PRESCRIPTION)
        .count() as i32;

    sqlx::query(
        "INSERT INTO clinic.catalog_import \
         (clinic_id, source_name, sha256, source_sha256, total_rows, prescription_rows) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(ctx.clinic_id)
    .bind(source_name)
    .bind(&digest)
    .bind(source_sha256)
    .bind(rows.len() as i32)
    .bind(prescription_rows)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    let mut details = JsonObject::new();
    details.insert("sha256".to_string(), json!(digest));
    details.insert("total".to_string(), json!(rows.len()));
    details.insert("created".to_string(), json!(created));
    details.insert("updated".to_string(), json!(updated));
    details.insert("deactivated".to_string(), json!(deactivated));
    record_tx(&mut tx, ctx, "catalog.import", "catalog", None, Some(details)).await?;

    tx.commit().await.map_err(db_error)?;
    Ok(CatalogImportOut {
        total: rows.len() as i64,
        created,
        updated,
        unchanged,
        deactivated,
        sha256: digest,
        unchanged_run: false,
    })
}
