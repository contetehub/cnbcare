//! PB02 finance rules that need no database: rounding, revenue split between performers,
//! commission rows, monthly summaries, entry validation, period-close blockers, snapshot
//! serialization, and Excel-safe CSV export.
//!
//! 1:1 port of `pema/clinic/finance/domain.py`. Uses `rust_decimal::Decimal` for exact
//! basis-point fee calculation and performer share allocation.

use std::collections::HashSet;

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{DomainError, DomainResult};

pub const MAX_PEOPLE: usize = 4;
pub const BASIS_NET: &str = "net";
pub const BASIS_LIST: &str = "list";
pub const BASIS_COLLECTED: &str = "collected";
pub const STATUS_PENDING: &str = "pending";
pub const STATUS_APPROVED: &str = "approved";
pub const STATUS_VOID: &str = "void";

pub const INVALID_MONTH_MESSAGE: &str = "Tháng không hợp lệ";
pub const INVALID_DAY_MESSAGE: &str = "Ngày thực hiện không hợp lệ";
pub const PERIOD_CLOSED_MESSAGE: &str = "Kỳ đã chốt";
pub const PERIOD_CLOSED_EDIT_MESSAGE: &str = "Kỳ đã chốt, không được sửa";
pub const NEED_PEOPLE_MESSAGE: &str = "Cần người thực hiện";
pub const DUPLICATE_PEOPLE_MESSAGE: &str = "Trùng người thực hiện";
pub const INVALID_PERFORMER_MESSAGE: &str = "Người thực hiện không hợp lệ";
pub const SHARE_TOTAL_MESSAGE: &str = "Tổng tỷ trọng doanh số phải là 100%";
pub const RATE_TOTAL_MESSAGE: &str = "Tổng tỷ lệ tiền thủ thuật không vượt 100%";
pub const NOTE_REQUIRED_MESSAGE: &str = "Ghi chú xác nhận hoàn tất là bắt buộc";
pub const INVALID_AMOUNT_MESSAGE: &str = "Số tiền/tỷ lệ không hợp lệ";
pub const OVER_ALLOCATED_MESSAGE: &str = "Giá trị lượt vượt phần hóa đơn chưa phân bổ";
pub const WRONG_INVOICE_MESSAGE: &str = "Hóa đơn không thuộc bệnh nhân này";
pub const ENTRY_VOID_MESSAGE: &str = "Lượt đã hủy";
pub const VOID_REASON_MESSAGE: &str = "Cần lý do hủy";
pub const VOID_PAID_MESSAGE: &str = "Lượt đã thu tiền; cần quy trình hoàn/điều chỉnh riêng";
pub const ONLY_ENDED_MONTHS_MESSAGE: &str = "Chỉ chốt tháng đã kết thúc";
pub const NO_DATA_MESSAGE: &str = "Kỳ không có dữ liệu";
pub const COLLECTED_OPEN_MESSAGE: &str =
    "Còn lượt tính theo thực thu chưa thu đủ; chưa thể chốt để tránh mất tiền kỳ sau";
pub const PENDING_LEFT_MESSAGE: &str = "Còn lượt chờ duyệt";
pub const CLOSE_BEFORE_PAY_MESSAGE: &str = "Cần chốt kỳ trước khi xác nhận chi";
pub const OVERPAYMENT_MESSAGE: &str = "Số thu vượt công nợ";
pub const KEY_REUSED_MESSAGE: &str = "Mã giao dịch đã dùng cho nội dung khác";

/// Excel UTF-8 BOM prefix for Vietnamese accents in CSV exports.
pub const BYTE_ORDER_MARK: char = '\u{FEFF}';

/// Column headers for the reconciliation CSV export (`CSV_HEADER`).
pub const CSV_HEADER: [&str; 9] = [
    "Ngay",
    "Ho so",
    "Thu thuat",
    "Bac si",
    "Doanh so",
    "Co so",
    "Ty le %",
    "Tien thu thuat",
    "Trang thai",
];

const FORMULA_PREFIXES: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// Build a `DomainError` with `ValidationFailed`.
pub fn fail(message: impl Into<String>) -> DomainError {
    DomainError::validation(message)
}

/// Convert basis points (`10000 = 100%`) into an exact `Decimal` fraction (`rate_bp / 10000`).
pub fn bp_to_decimal(bp: i64) -> Decimal {
    Decimal::new(bp, 4)
}

/// `money`: `base` x `rate` (basis points), rounded half up to the dong using `rust_decimal::Decimal`.
///
/// Mathematically identical to Python `(base * rate_bp + 5000) // 10000`.
pub fn money_decimal(base: Decimal, rate_bp: i64) -> Decimal {
    let exact = base * bp_to_decimal(rate_bp);
    (exact + Decimal::new(5, 1)).floor()
}

/// `money`: `base` x `rate_bp` (basis points), rounded half up to the dong.
pub fn money(base: i64, rate_bp: i64) -> i64 {
    money_decimal(Decimal::from(base), rate_bp)
        .to_i64()
        .unwrap_or(0)
}

/// `1.000.000`: Vietnamese dot-grouped VND formatting used in notifications.
pub fn format_vnd(amount: i64) -> String {
    let neg = amount < 0;
    let digits = i128::from(amount).unsigned_abs().to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

// ------------------------------------------------------------------------------------------------- months

/// The first day of `YYYY-MM`. Rejects invalid formats or months outside `01..=12`.
pub fn parse_month(month: &str) -> DomainResult<NaiveDate> {
    let bytes = month.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return Err(fail(INVALID_MONTH_MESSAGE));
    }
    if !bytes[0..4].iter().all(u8::is_ascii_digit) || !bytes[5..7].iter().all(u8::is_ascii_digit) {
        return Err(fail(INVALID_MONTH_MESSAGE));
    }
    let year: i32 = month[0..4]
        .parse()
        .map_err(|_| fail(INVALID_MONTH_MESSAGE))?;
    let m: u32 = month[5..7]
        .parse()
        .map_err(|_| fail(INVALID_MONTH_MESSAGE))?;
    if year < 1 || !(1..=12).contains(&m) {
        return Err(fail(INVALID_MONTH_MESSAGE));
    }
    NaiveDate::from_ymd_opt(year, m, 1).ok_or_else(|| fail(INVALID_MONTH_MESSAGE))
}

/// Format a date as `YYYY-MM`.
pub fn month_of(day: NaiveDate) -> String {
    format!("{:04}-{:02}", day.year(), day.month())
}

/// First day of the month immediately following `first`.
pub fn next_month_start(first: NaiveDate) -> NaiveDate {
    if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1).expect("valid next year month")
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1).expect("valid next month")
    }
}

/// `count` months ending with `today`'s month, newest first.
pub fn previous_months(today: NaiveDate, count: usize) -> Vec<String> {
    let mut months = Vec::with_capacity(count);
    let mut year = today.year();
    let mut month = today.month();
    for _ in 0..count {
        months.push(format!("{year:04}-{month:02}"));
        if month == 1 {
            year -= 1;
            month = 12;
        } else {
            month -= 1;
        }
    }
    months
}

// ---------------------------------------------------------------------------------------------- entries

/// One performer (doctor / nurse / assistant) of one procedure with the snapshot of share and rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub doctor_id: Uuid,
    pub share_bp: i64,
    pub rate_bp: i64,
}

/// Validate list price and discount and return the net price (`list_vnd - discount_vnd`).
pub fn validate_amounts(list_vnd: i64, discount_vnd: i64) -> DomainResult<i64> {
    if list_vnd < 1 || discount_vnd < 0 || discount_vnd > list_vnd {
        return Err(fail(INVALID_AMOUNT_MESSAGE));
    }
    Ok(list_vnd - discount_vnd)
}

/// One to four performers, each once, shares add up to 100% (`10000` bp), rates to at most 100%.
pub fn validate_people(people: &[Person]) -> DomainResult<()> {
    if people.is_empty() || people.len() > MAX_PEOPLE {
        return Err(fail(NEED_PEOPLE_MESSAGE));
    }
    let mut seen = HashSet::with_capacity(people.len());
    let mut share_total: i64 = 0;
    let mut rate_total: i64 = 0;
    for person in people {
        if !seen.insert(person.doctor_id) {
            return Err(fail(DUPLICATE_PEOPLE_MESSAGE));
        }
    }
    for person in people {
        if !(1..=10_000).contains(&person.share_bp) || !(0..=10_000).contains(&person.rate_bp) {
            return Err(fail(INVALID_AMOUNT_MESSAGE));
        }
        share_total += person.share_bp;
        rate_total += person.rate_bp;
    }
    if share_total != 10_000 {
        return Err(fail(SHARE_TOTAL_MESSAGE));
    }
    if rate_total > 10_000 {
        return Err(fail(RATE_TOTAL_MESSAGE));
    }
    Ok(())
}

/// Require a non-empty completion note and return the trimmed text.
pub fn require_note(note: &str) -> DomainResult<String> {
    let cleaned = note.trim();
    if cleaned.is_empty() {
        return Err(fail(NOTE_REQUIRED_MESSAGE));
    }
    Ok(cleaned.to_string())
}

/// The procedure was done on or before `today` (not in the future).
pub fn require_entry_day(day: NaiveDate, today: NaiveDate) -> DomainResult<()> {
    if day > today {
        return Err(fail(INVALID_DAY_MESSAGE));
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------- the rows

/// What the commission table needs to know about one entry and the invoice it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryFacts {
    pub id: Uuid,
    pub entry_date: NaiveDate,
    pub patient_code: String,
    pub service_name: String,
    pub status: String,
    pub basis: String,
    pub list_vnd: i64,
    pub net_vnd: i64,
    pub note: String,
    pub invoice_amount_vnd: i64,
    pub invoice_received_vnd: i64,
    pub people: Vec<Person>,
}

/// One computed commission row for a single performer of a procedure entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub entry_id: Uuid,
    pub date: NaiveDate,
    pub patient_code: String,
    pub service_name: String,
    pub doctor_id: Uuid,
    pub status: String,
    pub basis: String,
    pub base_vnd: i64,
    pub rate_bp: i64,
    pub share_bp: i64,
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
    pub note: String,
}

/// The amount the commission rate applies to. `collected` follows what the invoice has received so far
/// (frozen when the month is closed).
pub fn base_for(entry: &EntryFacts) -> i64 {
    if entry.basis == BASIS_NET {
        return entry.net_vnd;
    }
    if entry.basis == BASIS_LIST {
        return entry.list_vnd;
    }
    let denom = i128::from(entry.invoice_amount_vnd.max(1));
    let collected = (i128::from(entry.net_vnd) * i128::from(entry.invoice_received_vnd))
        .div_euclid(denom);
    let capped = collected.min(i128::from(entry.net_vnd));
    i64::try_from(capped).unwrap_or(entry.net_vnd)
}

/// Revenue split in `rust_decimal::Decimal`: `net` x `share_bp / 10000` (floored to whole dong),
/// with the last performer taking the remainder so rows add up to `net_vnd` exactly.
pub fn revenue_split_decimal(net_vnd: Decimal, people: &[Person]) -> Vec<Decimal> {
    let mut split = Vec::with_capacity(people.len());
    let mut allocated = Decimal::ZERO;
    let last_idx = people.len().saturating_sub(1);
    for (index, person) in people.iter().enumerate() {
        let revenue = if index == last_idx {
            net_vnd - allocated
        } else {
            (net_vnd * bp_to_decimal(person.share_bp)).floor()
        };
        allocated += revenue;
        split.push(revenue);
    }
    split
}

/// Revenue of each performer in integer VND: `net` x share, the last performer takes the remainder
/// so that the rows add up to `net_vnd` exactly.
pub fn revenue_split(net_vnd: i64, people: &[Person]) -> Vec<i64> {
    revenue_split_decimal(Decimal::from(net_vnd), people)
        .into_iter()
        .map(|d| d.to_i64().unwrap_or(0))
        .collect()
}

/// `Finance.rows`: one row per performer of every entry, in the order of the entries.
pub fn compute_rows(entries: &[EntryFacts]) -> Vec<Row> {
    let mut rows = Vec::new();
    for entry in entries {
        let base = base_for(entry);
        let splits = revenue_split(entry.net_vnd, &entry.people);
        for (person, revenue) in entry.people.iter().zip(splits.into_iter()) {
            rows.push(Row {
                entry_id: entry.id,
                date: entry.entry_date,
                patient_code: entry.patient_code.clone(),
                service_name: entry.service_name.clone(),
                doctor_id: person.doctor_id,
                status: entry.status.clone(),
                basis: entry.basis.clone(),
                base_vnd: base,
                rate_bp: person.rate_bp,
                share_bp: person.share_bp,
                revenue_vnd: revenue,
                fee_vnd: money(base, person.rate_bp),
                note: entry.note.clone(),
            });
        }
    }
    rows
}

// ------------------------------------------------------------------------------------------- summaries

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
    pub pending_vnd: i64,
}

/// `view`: approved fee, pending fee, and performed revenue.
///
/// Personal projection (`entries_net_vnd: None`) sums the revenue of the caller's active rows;
/// clinic projection (`entries_net_vnd: Some(total)`) uses the net price of entries so a procedure
/// shared by two performers counts once.
pub fn summarize(rows: &[Row], entries_net_vnd: Option<i64>) -> Summary {
    let mut revenue_from_rows: i64 = 0;
    let mut fee_vnd: i64 = 0;
    let mut pending_vnd: i64 = 0;
    for row in rows {
        if row.status == STATUS_VOID {
            continue;
        }
        revenue_from_rows += row.revenue_vnd;
        if row.status == STATUS_APPROVED {
            fee_vnd += row.fee_vnd;
        } else if row.status == STATUS_PENDING {
            pending_vnd += row.fee_vnd;
        }
    }
    Summary {
        revenue_vnd: entries_net_vnd.unwrap_or(revenue_from_rows),
        fee_vnd,
        pending_vnd,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamLine {
    pub doctor_id: Uuid,
    pub entry_count: usize,
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
}

/// "Đóng góp của đội ngũ": per performer, non-void row count, revenue, and approved fee.
pub fn team_lines(rows: &[Row], doctor_ids: &[Uuid]) -> Vec<TeamLine> {
    let mut lines = Vec::with_capacity(doctor_ids.len());
    for &doctor_id in doctor_ids {
        let mut entry_count: usize = 0;
        let mut revenue_vnd: i64 = 0;
        let mut fee_vnd: i64 = 0;
        for row in rows {
            if row.doctor_id == doctor_id && row.status != STATUS_VOID {
                entry_count += 1;
                revenue_vnd += row.revenue_vnd;
                if row.status == STATUS_APPROVED {
                    fee_vnd += row.fee_vnd;
                }
            }
        }
        lines.push(TeamLine {
            doctor_id,
            entry_count,
            revenue_vnd,
            fee_vnd,
        });
    }
    lines
}

// --------------------------------------------------------------------------------------------- closing

/// Why `month_start` cannot be closed, in the exact priority order of `mutate('close')`:
/// 1. only a month that has already ended (`month_start < first day of today's month`);
/// 2. a month with data (`!entries.is_empty()`);
/// 3. every non-void `collected`-basis entry paid in full;
/// 4. no entry left `pending`.
///
/// Returns `None` when the month may be closed.
pub fn close_blocker(
    month_start: NaiveDate,
    today: NaiveDate,
    entries: &[EntryFacts],
) -> Option<&'static str> {
    let current_month_start =
        NaiveDate::from_ymd_opt(today.year(), today.month(), 1).expect("valid first of month");
    if month_start >= current_month_start {
        return Some(ONLY_ENDED_MONTHS_MESSAGE);
    }
    if entries.is_empty() {
        return Some(NO_DATA_MESSAGE);
    }
    if entries.iter().any(|e| {
        e.status != STATUS_VOID
            && e.basis == BASIS_COLLECTED
            && e.invoice_received_vnd < e.invoice_amount_vnd
    }) {
        return Some(COLLECTED_OPEN_MESSAGE);
    }
    if entries.iter().any(|e| e.status == STATUS_PENDING) {
        return Some(PENDING_LEFT_MESSAGE);
    }
    None
}

// ------------------------------------------------------------------------------------------------ csv

/// Escape a CSV cell so Excel cannot interpret it as a formula.
pub fn csv_safe(value: &str) -> String {
    if value.starts_with(FORMULA_PREFIXES) {
        format!("'{value}")
    } else {
        value.to_string()
    }
}

/// Format `rate_bp / 100` matching Python `str(row.rate_bp / 100)` using `Decimal` (e.g. `1500` -> `"15.0"`,
/// `1550` -> `"15.5"`, `1525` -> `"15.25"`).
fn format_rate_percent(rate_bp: i64) -> String {
    let normalized = Decimal::new(rate_bp, 2).normalize();
    let text = normalized.to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// One line of the reconciliation export in the exact column order of `CSV_HEADER`.
pub fn csv_record(row: &Row, doctor_name: &str) -> Vec<String> {
    let date_str = row.date.format("%Y-%m-%d").to_string();
    let rev_str = row.revenue_vnd.to_string();
    let base_str = row.base_vnd.to_string();
    let rate_str = format_rate_percent(row.rate_bp);
    let fee_str = row.fee_vnd.to_string();
    vec![
        csv_safe(&date_str),
        csv_safe(&row.patient_code),
        csv_safe(&row.service_name),
        csv_safe(doctor_name),
        csv_safe(&rev_str),
        csv_safe(&base_str),
        csv_safe(&rate_str),
        csv_safe(&fee_str),
        csv_safe(&row.status),
    ]
}

fn push_csv_line(out: &mut String, fields: &[&str]) {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        if field.contains([',', '"', '\n', '\r']) {
            out.push('"');
            for ch in field.chars() {
                if ch == '"' {
                    out.push('"');
                }
                out.push(ch);
            }
            out.push('"');
        } else {
            out.push_str(field);
        }
    }
    out.push_str("\r\n");
}

/// Render a complete Excel-ready UTF-8 CSV (with BOM, `CSV_HEADER`, and formula-safe rows).
pub fn render_csv(rows: &[(Row, String)]) -> String {
    let mut out = String::new();
    out.push(BYTE_ORDER_MARK);
    push_csv_line(&mut out, &CSV_HEADER);
    for (row, doctor_name) in rows {
        let record = csv_record(row, doctor_name);
        let refs: Vec<&str> = record.iter().map(String::as_str).collect();
        push_csv_line(&mut out, &refs);
    }
    out
}

// ------------------------------------------------------------------------------------------- snapshot

/// JSON snapshot of a commission row frozen when a monthly period is closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRow {
    pub entry_id: Uuid,
    pub date: NaiveDate,
    pub patient_code: String,
    pub service_name: String,
    pub doctor_id: Uuid,
    pub doctor_name: String,
    pub status: String,
    pub basis: String,
    pub base_vnd: i64,
    pub rate_bp: i64,
    pub share_bp: i64,
    pub revenue_vnd: i64,
    pub fee_vnd: i64,
    pub note: String,
}

/// Frozen snapshot record of one row and its performer's display name.
pub fn snapshot_row(row: &Row, doctor_name: &str) -> SnapshotRow {
    SnapshotRow {
        entry_id: row.entry_id,
        date: row.date,
        patient_code: row.patient_code.clone(),
        service_name: row.service_name.clone(),
        doctor_id: row.doctor_id,
        doctor_name: doctor_name.to_string(),
        status: row.status.clone(),
        basis: row.basis.clone(),
        base_vnd: row.base_vnd,
        rate_bp: row.rate_bp,
        share_bp: row.share_bp,
        revenue_vnd: row.revenue_vnd,
        fee_vnd: row.fee_vnd,
        note: row.note.clone(),
    }
}

/// JSON value representation of `snapshot_row`, matching Python's `snapshot_row(row, doctor_name)`.
pub fn snapshot_row_value(row: &Row, doctor_name: &str) -> Value {
    let mut map = Map::new();
    map.insert("entry_id".to_string(), Value::String(row.entry_id.to_string()));
    map.insert(
        "date".to_string(),
        Value::String(row.date.format("%Y-%m-%d").to_string()),
    );
    map.insert(
        "patient_code".to_string(),
        Value::String(row.patient_code.clone()),
    );
    map.insert(
        "service_name".to_string(),
        Value::String(row.service_name.clone()),
    );
    map.insert(
        "doctor_id".to_string(),
        Value::String(row.doctor_id.to_string()),
    );
    map.insert(
        "doctor_name".to_string(),
        Value::String(doctor_name.to_string()),
    );
    map.insert("status".to_string(), Value::String(row.status.clone()));
    map.insert("basis".to_string(), Value::String(row.basis.clone()));
    map.insert("base_vnd".to_string(), Value::from(row.base_vnd));
    map.insert("rate_bp".to_string(), Value::from(row.rate_bp));
    map.insert("share_bp".to_string(), Value::from(row.share_bp));
    map.insert("revenue_vnd".to_string(), Value::from(row.revenue_vnd));
    map.insert("fee_vnd".to_string(), Value::from(row.fee_vnd));
    map.insert("note".to_string(), Value::String(row.note.clone()));
    Value::Object(map)
}

fn snapshot_str(obj: &Map<String, Value>, key: &str) -> DomainResult<String> {
    let value = obj
        .get(key)
        .ok_or_else(|| fail(format!("Thiếu trường snapshot: {key}")))?;
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(fail(format!("Trường snapshot không hợp lệ: {key}"))),
    }
}

fn snapshot_i64(obj: &Map<String, Value>, key: &str) -> DomainResult<i64> {
    let value = obj
        .get(key)
        .ok_or_else(|| fail(format!("Thiếu trường snapshot: {key}")))?;
    match value {
        Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| fail(format!("Giá trị số không hợp lệ trong snapshot: {key}"))),
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| fail(format!("Giá trị số không hợp lệ trong snapshot: {key}"))),
        _ => Err(fail(format!("Giá trị số không hợp lệ trong snapshot: {key}"))),
    }
}

/// Restore commission rows and frozen doctor names from a closed period's JSON snapshot.
pub fn rows_from_snapshot(snapshot: &[Value]) -> DomainResult<Vec<(Row, String)>> {
    let mut out = Vec::with_capacity(snapshot.len());
    for item in snapshot {
        let obj = item
            .as_object()
            .ok_or_else(|| fail("Phần tử snapshot không hợp lệ"))?;
        let entry_id = Uuid::parse_str(&snapshot_str(obj, "entry_id")?)
            .map_err(|_| fail("Mã lượt không hợp lệ trong snapshot"))?;
        let date = NaiveDate::parse_from_str(&snapshot_str(obj, "date")?, "%Y-%m-%d")
            .map_err(|_| fail(INVALID_DAY_MESSAGE))?;
        let doctor_id = Uuid::parse_str(&snapshot_str(obj, "doctor_id")?)
            .map_err(|_| fail(INVALID_PERFORMER_MESSAGE))?;
        let row = Row {
            entry_id,
            date,
            patient_code: snapshot_str(obj, "patient_code")?,
            service_name: snapshot_str(obj, "service_name")?,
            doctor_id,
            status: snapshot_str(obj, "status")?,
            basis: snapshot_str(obj, "basis")?,
            base_vnd: snapshot_i64(obj, "base_vnd")?,
            rate_bp: snapshot_i64(obj, "rate_bp")?,
            share_bp: snapshot_i64(obj, "share_bp")?,
            revenue_vnd: snapshot_i64(obj, "revenue_vnd")?,
            fee_vnd: snapshot_i64(obj, "fee_vnd")?,
            note: snapshot_str(obj, "note")?,
        };
        let doctor_name = snapshot_str(obj, "doctor_name")?;
        out.push((row, doctor_name));
    }
    Ok(out)
}
