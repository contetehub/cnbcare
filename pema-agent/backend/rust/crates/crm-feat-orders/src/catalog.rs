//! Product catalog actions: search, summary, import history, and idempotent catalog import
//! (`clinic.product` and `clinic.catalog_import`).
//!
//! 1:1 Rust port of `pema/clinic/actions/catalog.py`.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use crm_auth_http::extractors::VALIDATION_FAILED_MESSAGE;
use crm_contracts::common::{to_vn, JsonObject, Page, VnDatetime};
use crm_contracts::errors::{DomainError, DomainResult};
use crm_contracts::orders::{CatalogImportOut, CatalogSummaryOut, OrderRoute, ProductOut};
use crm_contracts::{require, require_any, ActionContext, Permission};
use crm_db_core::{audit, map_db_err, map_pure_domain_err, ClinicDb};
use crm_domain::orders::{
    catalog_hash, find_products, parse_catalog_rows, CatalogRow, Searchable, CONSULTATION,
    PRESCRIPTION, UNRESOLVED,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Row};
use uuid::Uuid;

/// Permissions allowed to read the product catalog.
pub const READ_PERMISSIONS: &[Permission] = &[Permission::OrderRead, Permission::OrderWrite];

/// Full database row of `clinic.product`.
#[derive(Debug, Clone)]
pub struct ProductRow {
    pub clinic_id: Uuid,
    pub code: String,
    pub name: String,
    pub unit: String,
    pub source_type: String,
    pub route: String,
    pub price_vnd: i64,
    pub vat: Decimal,
    pub price_before_tax: Decimal,
    pub row_number: i32,
    pub batch: String,
    pub serial: String,
    pub active: bool,
    pub catalog_hash: String,
}

impl<'r> FromRow<'r, PgRow> for ProductRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            clinic_id: row.try_get("clinic_id")?,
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
            catalog_hash: row.try_get("catalog_hash")?,
        })
    }
}

/// Record of one historical run in `clinic.catalog_import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogImportRecord {
    pub id: Uuid,
    pub source_name: String,
    pub sha256: String,
    #[serde(default)]
    pub source_sha256: Option<String>,
    pub total_rows: i32,
    pub prescription_rows: i32,
    #[serde(with = "crm_contracts::common::vn_datetime")]
    pub imported_at: VnDatetime,
}

struct CatalogImportDbRow {
    id: Uuid,
    source_name: String,
    sha256: String,
    source_sha256: Option<String>,
    total_rows: i32,
    prescription_rows: i32,
    imported_at: DateTime<Utc>,
}

impl<'r> FromRow<'r, PgRow> for CatalogImportDbRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            source_name: row.try_get("source_name")?,
            sha256: row.try_get("sha256")?,
            source_sha256: row.try_get("source_sha256")?,
            total_rows: row.try_get("total_rows")?,
            prescription_rows: row.try_get("prescription_rows")?,
            imported_at: row.try_get("imported_at")?,
        })
    }
}

struct RouteCountRow {
    route: String,
    cnt: i64,
}

impl<'r> FromRow<'r, PgRow> for RouteCountRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            route: row.try_get("route")?,
            cnt: row.try_get("cnt")?,
        })
    }
}

#[derive(Clone)]
struct SearchableProduct(ProductOut);

impl Searchable for SearchableProduct {
    fn code(&self) -> &str {
        &self.0.code
    }

    fn name(&self) -> &str {
        &self.0.name
    }

    fn source_type(&self) -> &str {
        &self.0.source_type
    }
}

/// Convert a [`ProductRow`] into the wire DTO [`ProductOut`].
pub fn product_out(row: &ProductRow) -> DomainResult<ProductOut> {
    let route = OrderRoute::from_str(&row.route).map_err(|_| {
        tracing::error!(route = %row.route, "invalid route stored in clinic.product");
        DomainError::internal("Dữ liệu danh mục sản phẩm không hợp lệ.")
    })?;
    Ok(ProductOut {
        code: row.code.clone(),
        name: row.name.clone(),
        unit: row.unit.clone(),
        source_type: row.source_type.clone(),
        route,
        price_vnd: row.price_vnd,
        vat: row.vat.to_f64().unwrap_or(0.0),
        row_number: row.row_number,
        active: row.active,
    })
}

/// Load product rows for `clinic_id` ordered by `(row_number, code)`.
pub async fn load_products<'e, E>(
    executor: E,
    clinic_id: Uuid,
    active_only: bool,
) -> DomainResult<Vec<ProductRow>>
where
    E: PgExecutor<'e>,
{
    let rows: Vec<ProductRow> = if active_only {
        sqlx::query_as(
            r#"
            SELECT
                clinic_id, code, name, unit, source_type, route, price_vnd, vat,
                price_before_tax, row_number, batch, serial, active, catalog_hash
            FROM clinic.product
            WHERE clinic_id = $1
              AND active IS TRUE
            ORDER BY row_number ASC, code ASC
            "#,
        )
        .bind(clinic_id)
        .fetch_all(executor)
        .await
        .map_err(map_db_err)?
    } else {
        sqlx::query_as(
            r#"
            SELECT
                clinic_id, code, name, unit, source_type, route, price_vnd, vat,
                price_before_tax, row_number, batch, serial, active, catalog_hash
            FROM clinic.product
            WHERE clinic_id = $1
            ORDER BY row_number ASC, code ASC
            "#,
        )
        .bind(clinic_id)
        .fetch_all(executor)
        .await
        .map_err(map_db_err)?
    };
    Ok(rows)
}

/// Fetch one product by normalized uppercase Excel code, if present in `clinic_id`.
pub async fn get_product<'e, E>(
    executor: E,
    clinic_id: Uuid,
    code: &str,
) -> DomainResult<Option<ProductRow>>
where
    E: PgExecutor<'e>,
{
    let normalized = code.trim().to_uppercase();
    sqlx::query_as(
        r#"
        SELECT
            clinic_id, code, name, unit, source_type, route, price_vnd, vat,
            price_before_tax, row_number, batch, serial, active, catalog_hash
        FROM clinic.product
        WHERE clinic_id = $1
          AND code = $2
        "#,
    )
    .bind(clinic_id)
    .bind(normalized)
    .fetch_optional(executor)
    .await
    .map_err(map_db_err)
}

/// Search active products whose code, name, or type matches `q` (Vietnamese accent-insensitive;
/// exact code match first), paginated by `limit` and `offset`.
pub async fn list_catalog_products(
    db: &ClinicDb,
    ctx: &ActionContext,
    q: &str,
    limit: i64,
    offset: i64,
) -> DomainResult<Page<ProductOut>> {
    require_any(ctx, READ_PERMISSIONS)?;
    if !(1..=200).contains(&limit) || offset < 0 || q.chars().count() > 120 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let rows = load_products(db.pool(), ctx.clinic_id, true).await?;
    let mut wrapped = Vec::with_capacity(rows.len());
    for row in &rows {
        wrapped.push(SearchableProduct(product_out(row)?));
    }

    let found = find_products(&wrapped, q);
    let total = found.len() as i64;
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let take = usize::try_from(limit).unwrap_or(0);
    let items: Vec<ProductOut> = found
        .into_iter()
        .skip(start)
        .take(take)
        .map(|w| w.0)
        .collect();

    Ok(Page::new(items, total, limit, offset))
}

/// Active product counts by route and latest catalog import metadata (`GET /catalog/summary`).
pub async fn catalog_summary(
    db: &ClinicDb,
    ctx: &ActionContext,
) -> DomainResult<CatalogSummaryOut> {
    require_any(ctx, READ_PERMISSIONS)?;

    let mut tx = db.begin().await?;

    let route_counts: Vec<RouteCountRow> = sqlx::query_as(
        r#"
        SELECT route, COUNT(*) AS cnt
        FROM clinic.product
        WHERE clinic_id = $1
          AND active IS TRUE
        GROUP BY route
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let latest: Option<CatalogImportDbRow> = sqlx::query_as(
        r#"
        SELECT id, source_name, sha256, source_sha256, total_rows, prescription_rows, imported_at
        FROM clinic.catalog_import
        WHERE clinic_id = $1
        ORDER BY imported_at DESC, id ASC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let mut counts: HashMap<String, i64> = HashMap::with_capacity(route_counts.len());
    let mut total = 0i64;
    for rc in route_counts {
        total += rc.cnt;
        counts.insert(rc.route, rc.cnt);
    }

    Ok(CatalogSummaryOut {
        total,
        prescription: counts.get(PRESCRIPTION).copied().unwrap_or(0),
        consultation: counts.get(CONSULTATION).copied().unwrap_or(0),
        unresolved: counts.get(UNRESOLVED).copied().unwrap_or(0),
        source_name: latest.as_ref().map(|l| l.source_name.clone()),
        sha256: latest.as_ref().map(|l| l.sha256.clone()),
        imported_at: latest.map(|l| to_vn(l.imported_at)),
    })
}

/// List catalog import history rows in reverse chronological order (`clinic.catalog_import`).
pub async fn list_catalog_imports(
    db: &ClinicDb,
    ctx: &ActionContext,
    limit: i64,
    offset: i64,
) -> DomainResult<Page<CatalogImportRecord>> {
    require_any(ctx, READ_PERMISSIONS)?;
    if !(1..=200).contains(&limit) || offset < 0 {
        return Err(DomainError::validation_failed(VALIDATION_FAILED_MESSAGE));
    }

    let mut tx = db.begin().await?;

    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM clinic.catalog_import WHERE clinic_id = $1",
    )
    .bind(ctx.clinic_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let rows: Vec<CatalogImportDbRow> = sqlx::query_as(
        r#"
        SELECT id, source_name, sha256, source_sha256, total_rows, prescription_rows, imported_at
        FROM clinic.catalog_import
        WHERE clinic_id = $1
        ORDER BY imported_at DESC, id ASC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_err)?;

    tx.commit().await.map_err(map_db_err)?;

    let items = rows
        .into_iter()
        .map(|row| CatalogImportRecord {
            id: row.id,
            source_name: row.source_name,
            sha256: row.sha256,
            source_sha256: row.source_sha256,
            total_rows: row.total_rows,
            prescription_rows: row.prescription_rows,
            imported_at: to_vn(row.imported_at),
        })
        .collect();

    Ok(Page::new(items, total, limit, offset))
}

fn product_differs(existing: &ProductRow, incoming: &CatalogRow) -> bool {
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

/// Idempotent product catalog import into `clinic.product` and `clinic.catalog_import`, with
/// `catalog.import` audit logging.
///
/// Computes the canonical SHA-256 hash of `rows`. If the latest import has the same hash and
/// every stored product row matches `rows`, returns `unchanged_run = true` without modifying
/// any table or appending an audit row.
///
/// Requires `Permission::AdminRules` (owner/manager or `system` actor for CLI `pema-crm catalog import`).
pub async fn import_catalog(
    db: &ClinicDb,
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
    let mut tx = db.begin().await?;

    let last_sha: Option<String> = sqlx::query_scalar(
        r#"
        SELECT sha256
        FROM clinic.catalog_import
        WHERE clinic_id = $1
        ORDER BY imported_at DESC, id ASC
        LIMIT 1
        "#,
    )
    .bind(ctx.clinic_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let existing_rows = load_products(&mut *tx, ctx.clinic_id, false).await?;
    let existing: HashMap<String, ProductRow> = existing_rows
        .into_iter()
        .map(|row| (row.code.clone(), row))
        .collect();

    let incoming_codes: HashSet<&str> = rows.iter().map(|r| r.code.as_str()).collect();
    let existing_codes: HashSet<&str> = existing.keys().map(String::as_str).collect();

    if last_sha.as_deref() == Some(digest.as_str())
        && existing_codes == incoming_codes
        && rows
            .iter()
            .all(|r| existing.get(&r.code).is_some_and(|e| !product_differs(e, r)))
    {
        tx.commit().await.map_err(map_db_err)?;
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
                    r#"
                    INSERT INTO clinic.product (
                        clinic_id, code, name, unit, source_type, route, price_vnd, vat,
                        price_before_tax, row_number, batch, serial, active, catalog_hash
                    )
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, TRUE, $13)
                    "#,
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
                .map_err(map_db_err)?;
                created += 1;
            }
            Some(row) if product_differs(row, incoming) => {
                sqlx::query(
                    r#"
                    UPDATE clinic.product
                    SET name = $3,
                        unit = $4,
                        source_type = $5,
                        route = $6,
                        price_vnd = $7,
                        vat = $8,
                        price_before_tax = $9,
                        row_number = $10,
                        batch = $11,
                        serial = $12,
                        active = TRUE,
                        catalog_hash = $13
                    WHERE clinic_id = $1
                      AND code = $2
                    "#,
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
                .map_err(map_db_err)?;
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
                "UPDATE clinic.product SET active = FALSE WHERE clinic_id = $1 AND code = $2",
            )
            .bind(ctx.clinic_id)
            .bind(code)
            .execute(&mut *tx)
            .await
            .map_err(map_db_err)?;
            deactivated += 1;
        }
    }

    let prescription_rows = rows.iter().filter(|r| r.route == PRESCRIPTION).count() as i32;
    let total_rows_i32 = i32::try_from(rows.len()).unwrap_or(i32::MAX);

    sqlx::query(
        r#"
        INSERT INTO clinic.catalog_import (
            clinic_id, source_name, sha256, source_sha256, total_rows, prescription_rows
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
    )
    .bind(ctx.clinic_id)
    .bind(source_name)
    .bind(&digest)
    .bind(source_sha256)
    .bind(total_rows_i32)
    .bind(prescription_rows)
    .execute(&mut *tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("sha256".to_string(), json!(digest));
    details.insert("total".to_string(), json!(rows.len()));
    details.insert("created".to_string(), json!(created));
    details.insert("updated".to_string(), json!(updated));
    details.insert("deactivated".to_string(), json!(deactivated));
    audit::record(
        &mut tx,
        ctx,
        "catalog.import",
        "catalog",
        None,
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(map_db_err)?;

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

/// Parse raw JSON catalog payload using `crm_domain::orders::parse_catalog_rows` and run
/// [`import_catalog`]. Convenience entry point for CLI `pema-crm catalog import`.
pub async fn import_catalog_json(
    db: &ClinicDb,
    ctx: &ActionContext,
    raw: &Value,
    source_name: &str,
    source_sha256: Option<&str>,
) -> DomainResult<CatalogImportOut> {
    let rows = parse_catalog_rows(raw).map_err(map_pure_domain_err)?;
    import_catalog(db, ctx, &rows, source_name, source_sha256).await
}
