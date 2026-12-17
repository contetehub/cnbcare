//! Order rules that need no database: line validation for approval, sheet split by route,
//! accent-insensitive Vietnamese catalog search, canonical catalog parsing & SHA-256 hashing,
//! and order / line total calculations.
//!
//! 1:1 port of `pema/clinic/domain/orders.py`.

use std::collections::HashSet;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{DomainError, DomainResult};

pub const PRESCRIPTION: &str = "PRESCRIPTION";
pub const CONSULTATION: &str = "CONSULTATION";
pub const NONE: &str = "NONE";
pub const UNRESOLVED: &str = "UNRESOLVED";
pub const ROUTES: [&str; 4] = [PRESCRIPTION, CONSULTATION, NONE, UNRESOLVED];

pub const NO_DIAGNOSIS_MESSAGE: &str = "Cần nội dung tư vấn / chẩn đoán trước khi duyệt.";
pub const NOTHING_TO_ISSUE_MESSAGE: &str = "Đơn không có sản phẩm để phát hành.";
pub const DRAFT_NOT_APPROVED_MESSAGE: &str = "Đơn nháp cần bác sĩ duyệt trước khi in.";

/// Minimal interface for an order line checked by approval validation and route splitting.
pub trait LineLike {
    fn route(&self) -> &str;
    fn usage(&self) -> &str;
}

/// Minimal interface for a priced order line used to compute line and order totals.
pub trait PricedLine {
    fn quantity(&self) -> i64;
    fn unit_price_vnd(&self) -> i64;
}

/// Concrete order line value implementing both `LineLike` and `PricedLine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLine {
    pub route: String,
    pub usage: String,
    pub quantity: i64,
    pub unit_price_vnd: i64,
}

impl LineLike for OrderLine {
    fn route(&self) -> &str {
        &self.route
    }

    fn usage(&self) -> &str {
        &self.usage
    }
}

impl PricedLine for OrderLine {
    fn quantity(&self) -> i64 {
        self.quantity
    }

    fn unit_price_vnd(&self) -> i64 {
        self.unit_price_vnd
    }
}

/// Computed amount for one line item (`line_no`, `quantity`, `unit_price_vnd`, `line_total_vnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAmount {
    pub line_no: usize,
    pub quantity: i64,
    pub unit_price_vnd: i64,
    pub line_total_vnd: i64,
}

/// Order total breakdown: total VND and per-line amounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderTotals {
    pub total_vnd: i64,
    pub lines: Vec<LineAmount>,
}

/// Build a `DomainError` with `ValidationFailed`.
pub fn validation_error(message: impl Into<String>) -> DomainError {
    DomainError::validation(message)
}

/// Return true when `route` is one of `PRESCRIPTION`, `CONSULTATION`, `NONE`, `UNRESOLVED`.
pub fn is_valid_route(route: &str) -> bool {
    ROUTES.contains(&route)
}

/// Compute `quantity * unit_price_vnd` in integer VND, guarding against negative inputs and overflow.
pub fn line_total_vnd(quantity: i64, unit_price_vnd: i64) -> DomainResult<i64> {
    if quantity < 1 || unit_price_vnd < 0 {
        return Err(validation_error("Số lượng hoặc đơn giá không hợp lệ."));
    }
    quantity
        .checked_mul(unit_price_vnd)
        .ok_or_else(|| validation_error("Thành tiền dòng vượt quá giới hạn."))
}

/// Compute total VND across all order lines (`sum(x.quantity * x.unit_price_vnd)`).
pub fn order_total_vnd<T: PricedLine>(lines: &[T]) -> DomainResult<i64> {
    let mut total: i64 = 0;
    for line in lines {
        let line_sum = line_total_vnd(line.quantity(), line.unit_price_vnd())?;
        total = total
            .checked_add(line_sum)
            .ok_or_else(|| validation_error("Tổng tiền đơn vượt quá giới hạn."))?;
    }
    Ok(total)
}

/// Compute both per-line totals (1-indexed `line_no`) and the order grand total in integer VND.
pub fn compute_order_totals<T: PricedLine>(lines: &[T]) -> DomainResult<OrderTotals> {
    let mut total_vnd: i64 = 0;
    let mut breakdown = Vec::with_capacity(lines.len());
    for (idx, line) in lines.iter().enumerate() {
        let quantity = line.quantity();
        let unit_price_vnd = line.unit_price_vnd();
        let subtotal = line_total_vnd(quantity, unit_price_vnd)?;
        total_vnd = total_vnd
            .checked_add(subtotal)
            .ok_or_else(|| validation_error("Tổng tiền đơn vượt quá giới hạn."))?;
        breakdown.push(LineAmount {
            line_no: idx + 1,
            quantity,
            unit_price_vnd,
            line_total_vnd: subtotal,
        });
    }
    Ok(OrderTotals {
        total_vnd,
        lines: breakdown,
    })
}

/// `validateItems(items, final = true)`: every line classified, every printed line with its usage,
/// and at least one line that is printed. Returns an error on the first problem.
pub fn validate_lines_for_approval<T: LineLike>(lines: &[T]) -> DomainResult<()> {
    if lines.is_empty() {
        return Err(validation_error("Chọn ít nhất một sản phẩm."));
    }
    for (idx, line) in lines.iter().enumerate() {
        let index = idx + 1;
        let route = line.route();
        if !is_valid_route(route) {
            return Err(validation_error(format!(
                "Dòng {index}: phân loại không hợp lệ."
            )));
        }
        if route == UNRESOLVED {
            return Err(validation_error(format!(
                "Dòng {index}: cần phân loại trước khi duyệt hoặc in."
            )));
        }
        if route != NONE && line.usage().trim().is_empty() {
            return Err(validation_error(format!(
                "Dòng {index}: cần cách dùng trước khi duyệt."
            )));
        }
    }
    if lines.iter().all(|line| line.route() == NONE) {
        return Err(validation_error(NOTHING_TO_ISSUE_MESSAGE));
    }
    Ok(())
}

/// True when `validate_lines_for_approval` would pass.
pub fn lines_are_complete<T: LineLike>(lines: &[T]) -> bool {
    validate_lines_for_approval(lines).is_ok()
}

/// Lines split into sheets: Đơn thuốc, Phiếu tư vấn, "Không in", and "Cần phân loại".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetSplit<T> {
    pub prescription: Vec<T>,
    pub consultation: Vec<T>,
    pub excluded: Vec<T>,
    pub unresolved: Vec<T>,
}

/// `orderPrintData`: group order lines by their print route.
pub fn split_by_route<T: LineLike + Clone>(lines: &[T]) -> SheetSplit<T> {
    let mut prescription = Vec::new();
    let mut consultation = Vec::new();
    let mut excluded = Vec::new();
    let mut unresolved = Vec::new();
    for item in lines {
        match item.route() {
            PRESCRIPTION => prescription.push(item.clone()),
            CONSULTATION => consultation.push(item.clone()),
            NONE => excluded.push(item.clone()),
            _ => unresolved.push(item.clone()),
        }
    }
    SheetSplit {
        prescription,
        consultation,
        excluded,
        unresolved,
    }
}

// ---------------------------------------------------------------------------------------------- search

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn fold_diacritic(ch: char) -> Option<char> {
    match ch {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
        | 'ẩ' | 'ẫ' | 'ậ' | 'ä' | 'å' | 'ā' | 'ą' | 'À' | 'Á' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ằ'
        | 'Ắ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Â' | 'Ầ' | 'Ấ' | 'Ẩ' | 'Ẫ' | 'Ậ' | 'Ä' | 'Å' | 'Ā' | 'Ą' => {
            Some('a')
        }
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' | 'ē' | 'ĕ'
        | 'ė' | 'ę' | 'ě' | 'È' | 'É' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ề' | 'Ế' | 'Ể' | 'Ễ' | 'Ệ'
        | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => Some('e'),
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' | 'ī' | 'ĭ' | 'į' | 'Ì' | 'Í' | 'Ỉ' | 'Ĩ'
        | 'Ị' | 'Î' | 'Ï' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => Some('i'),
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
        | 'ở' | 'ỡ' | 'ợ' | 'ö' | 'ō' | 'ŏ' | 'ő' | 'Ò' | 'Ó' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ồ'
        | 'Ố' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ờ' | 'Ớ' | 'Ở' | 'Ỡ' | 'Ợ' | 'Ö' | 'Ō' | 'Ŏ' | 'Ő' => {
            Some('o')
        }
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'û' | 'ü' | 'ū'
        | 'ŭ' | 'ů' | 'ű' | 'ų' | 'Ù' | 'Ú' | 'Ủ' | 'Ũ' | 'Ụ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ử' | 'Ữ'
        | 'Ự' | 'Û' | 'Ü' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => Some('u'),
        'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' | 'ŷ' | 'Ỳ' | 'Ý' | 'Ỷ' | 'Ỹ' | 'Ỵ' | 'Ÿ' | 'Ŷ' => {
            Some('y')
        }
        'đ' | 'Đ' | 'ď' | 'Ď' => Some('d'),
        'ç' | 'Ç' | 'ć' | 'Ć' | 'č' | 'Č' => Some('c'),
        'ñ' | 'Ñ' | 'ń' | 'Ń' | 'ň' | 'Ň' => Some('n'),
        'ś' | 'Ś' | 'š' | 'Š' | 'ş' | 'Ş' => Some('s'),
        'ź' | 'Ź' | 'ż' | 'Ż' | 'ž' | 'Ž' => Some('z'),
        'ŕ' | 'Ŕ' | 'ř' | 'Ř' => Some('r'),
        'ĺ' | 'Ĺ' | 'ľ' | 'Ľ' => Some('l'),
        'ť' | 'Ť' | 'ţ' | 'Ţ' => Some('t'),
        _ => None,
    }
}

/// `normalize` of the catalog runtime: no accents, `đ` as `d`, lower case, single spaces.
pub fn normalize(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_space = true;
    for ch in value.chars() {
        if is_combining_mark(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        if let Some(folded) = fold_diacritic(ch) {
            out.push(folded);
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Searchable product record (`code`, `name`, `source_type`).
pub trait Searchable {
    fn code(&self) -> &str;
    fn name(&self) -> &str;
    fn source_type(&self) -> &str;
}

/// `find`: a record matches when its code, name or type contains the normalized query; an exact
/// code match comes first (stable for the rest, in the order of the catalog).
pub fn find_products<T: Searchable + Clone>(records: &[T], query: &str) -> Vec<T> {
    let q = normalize(query);
    let mut hits: Vec<T> = records
        .iter()
        .filter(|r| {
            q.is_empty()
                || normalize(r.code()).contains(&q)
                || normalize(r.name()).contains(&q)
                || normalize(r.source_type()).contains(&q)
        })
        .cloned()
        .collect();
    hits.sort_by_key(|r| {
        if !q.is_empty() && normalize(r.code()) == q {
            0u8
        } else {
            1u8
        }
    });
    hits
}

// ----------------------------------------------------------------------------------------------- import

/// One validated product row parsed from `product-catalog.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogRow {
    pub code: String,
    pub name: String,
    pub unit: String,
    pub source_type: String,
    pub route: String,
    pub price_vnd: i64,
    pub vat: f64,
    pub price_before_tax: f64,
    pub row_number: i64,
    pub batch: String,
    pub serial: String,
}

impl Searchable for CatalogRow {
    fn code(&self) -> &str {
        &self.code
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn source_type(&self) -> &str {
        &self.source_type
    }
}

fn value_as_string(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn parse_price(val: Option<&Value>) -> Option<i64> {
    let num = match val {
        Some(Value::Number(n)) => n,
        _ => return None,
    };
    if let Some(i) = num.as_i64() {
        return (i >= 0).then_some(i);
    }
    if let Some(u) = num.as_u64() {
        return i64::try_from(u).ok();
    }
    let f = num.as_f64()?;
    if !f.is_finite() || f < 0.0 || f.fract() != 0.0 || f > i64::MAX as f64 {
        return None;
    }
    Some(f as i64)
}

fn round_4(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let rounded = match Decimal::from_f64_retain(value) {
        Some(dec) => dec
            .round_dp_with_strategy(4, RoundingStrategy::MidpointNearestEven)
            .to_f64()
            .unwrap_or(0.0),
        None => (value * 10_000.0).round() / 10_000.0,
    };
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

fn parse_optional_f64(val: Option<&Value>, code: &str, field: &str) -> DomainResult<f64> {
    match val {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(0.0),
        Some(Value::Bool(true)) => Ok(1.0),
        Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(0.0)),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(0.0)
            } else {
                trimmed
                    .parse::<f64>()
                    .map_err(|_| validation_error(format!("{field} không hợp lệ: {code}.")))
            }
        }
        _ => Err(validation_error(format!("{field} không hợp lệ: {code}."))),
    }
}

fn parse_optional_i64(val: Option<&Value>, code: &str, field: &str) -> DomainResult<i64> {
    match val {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(0),
        Some(Value::Bool(true)) => Ok(1),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    Ok(f as i64)
                } else {
                    Err(validation_error(format!("{field} không hợp lệ: {code}.")))
                }
            } else {
                Err(validation_error(format!("{field} không hợp lệ: {code}.")))
            }
        }
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(0)
            } else {
                trimmed
                    .parse::<i64>()
                    .map_err(|_| validation_error(format!("{field} không hợp lệ: {code}.")))
            }
        }
        _ => Err(validation_error(format!("{field} không hợp lệ: {code}."))),
    }
}

/// Validate and parse raw JSON rows of `product-catalog.json`:
/// non-empty list, code and name on every row, no duplicate code (upper-cased),
/// integer price >= 0, and `outputType` in `{PRESCRIPTION, CONSULTATION, UNRESOLVED}`.
pub fn parse_catalog_rows(raw: &Value) -> DomainResult<Vec<CatalogRow>> {
    let entries = match raw.as_array() {
        Some(arr) if !arr.is_empty() => arr,
        _ => return Err(validation_error("Catalog trống.")),
    };
    let mut rows = Vec::with_capacity(entries.len());
    let mut seen = HashSet::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let position = idx + 1;
        let item = entry.as_object().ok_or_else(|| {
            validation_error(format!("Dòng {position}: không phải một đối tượng."))
        })?;
        let code = value_as_string(item.get("code")).trim().to_uppercase();
        let name = value_as_string(item.get("name")).trim().to_string();
        if code.is_empty() || name.is_empty() || seen.contains(&code) {
            return Err(validation_error(format!(
                "Dòng {position}: thiếu dữ liệu hoặc trùng mã {code}."
            )));
        }
        let price_vnd = parse_price(item.get("price"))
            .ok_or_else(|| validation_error(format!("Giá không hợp lệ: {code}.")))?;
        let route = value_as_string(item.get("outputType"));
        if route != PRESCRIPTION && route != CONSULTATION && route != UNRESOLVED {
            return Err(validation_error(format!("Phân loại không hợp lệ: {code}.")));
        }
        let vat = round_4(parse_optional_f64(item.get("vat"), &code, "VAT")?);
        let price_before_tax = round_4(parse_optional_f64(
            item.get("priceBeforeTax"),
            &code,
            "Giá trước thuế",
        )?);
        let row_number = parse_optional_i64(item.get("rowNumber"), &code, "Số dòng")?;
        seen.insert(code.clone());
        rows.push(CatalogRow {
            code,
            name,
            unit: value_as_string(item.get("unit")),
            source_type: value_as_string(item.get("sourceType")),
            route,
            price_vnd,
            vat,
            price_before_tax,
            row_number,
            batch: value_as_string(item.get("batch")),
            serial: value_as_string(item.get("serial")),
        });
    }
    Ok(rows)
}

/// Canonical serialization struct with fields in exact alphabetical order to match
/// Python `json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))`.
#[derive(Serialize)]
struct CanonicalCatalogRow<'a> {
    batch: &'a str,
    code: &'a str,
    name: &'a str,
    price_before_tax: f64,
    price_vnd: i64,
    route: &'a str,
    row_number: i64,
    serial: &'a str,
    source_type: &'a str,
    unit: &'a str,
    vat: f64,
}

/// Produce the canonical compact UTF-8 JSON string of `rows` (alphabetically sorted keys,
/// no extra whitespace, unescaped Unicode).
pub fn canonical_catalog_json(rows: &[CatalogRow]) -> String {
    let payload: Vec<CanonicalCatalogRow<'_>> = rows
        .iter()
        .map(|r| CanonicalCatalogRow {
            batch: &r.batch,
            code: &r.code,
            name: &r.name,
            price_before_tax: if r.price_before_tax == 0.0 {
                0.0
            } else {
                r.price_before_tax
            },
            price_vnd: r.price_vnd,
            route: &r.route,
            row_number: r.row_number,
            serial: &r.serial,
            source_type: &r.source_type,
            unit: &r.unit,
            vat: if r.vat == 0.0 { 0.0 } else { r.vat },
        })
        .collect();
    serde_json::to_string(&payload).expect("canonical catalog rows always serialize")
}

/// SHA-256 hex digest of the canonical catalog rows, matching `orders.py::catalog_hash` 1:1.
pub fn catalog_hash(rows: &[CatalogRow]) -> String {
    let canonical = canonical_catalog_json(rows);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hex::encode(hasher.finalize())
}
