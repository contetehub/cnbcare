//! QĐ 808 rules of one prescription (ported from the hub's `care/model.mjs`).
//!
//! The rules run on the raw JSON, so a missing or wrongly typed cell is an error of that cell and
//! not a refused request. Error messages never repeat what was typed.

use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, Utc};
use crm_contracts::common::VN_TZ;
use crm_hub_types::{HubRxFieldError, HubRxPayload};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const LIST_DIAGNOSES: &str = "chan_doan";
const LIST_DRUGS: &str = "thong_tin_don_thuoc";

const TEXT_LIMIT: usize = 500;
const LONG_TEXT_LIMIT: usize = 2000;
const DRUG_CODE_LIMIT: usize = 20;
/// Largest whole number a JavaScript client reads back exactly.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

const PAYLOAD_FIELDS: &[&str] = &[
    "patient_id",
    "loai_don_thuoc",
    "ma_don_thuoc",
    "ho_ten_benh_nhan",
    "ngay_sinh_benh_nhan",
    "gioi_tinh",
    "dia_chi",
    "chan_doan",
    "hinh_thuc_dieu_tri",
    "thong_tin_don_thuoc",
    "luu_y",
    "loi_dan",
    "ngay_gio_ke_don",
    "ngay_tai_kham",
];
const DIAGNOSIS_FIELDS: &[&str] = &["ma_chan_doan", "ten_chan_doan", "ket_luan"];
const DRUG_FIELDS: &[&str] = &[
    "ma_thuoc",
    "biet_duoc",
    "ten_thuoc",
    "don_vi_tinh",
    "so_luong",
    "cach_dung",
];

/// A prescription that passed every rule, with its text trimmed.
#[derive(Debug, Clone)]
pub struct CheckedRx {
    pub payload: HubRxPayload,
    /// What the portal receives: the payload without the CRM's own `patient_id`.
    pub portal_body: Value,
    pub patient_id: Option<Uuid>,
    /// `ngay_gio_ke_don`, read as Vietnam time.
    pub prescribed_at: DateTime<Utc>,
}

/// Where a cell sits: a field of the prescription itself, or of one line of a list.
#[derive(Clone, Copy)]
enum Place {
    Root,
    Line(&'static str, usize),
}

#[derive(Default)]
struct Errors(Vec<HubRxFieldError>);

impl Errors {
    fn add(&mut self, place: Place, field: &str, message: impl Into<String>) {
        let (list, row) = match place {
            Place::Root => (None, None),
            Place::Line(list, row) => (Some(list.to_string()), i32::try_from(row).ok()),
        };
        self.0.push(HubRxFieldError {
            field: field.to_string(),
            message: message.into(),
            list,
            row,
        });
    }

    fn unknown_fields(&mut self, place: Place, cells: &Map<String, Value>, known: &[&str]) {
        for key in cells.keys().filter(|key| !known.contains(&key.as_str())) {
            self.add(place, key, "Trường này không có trong đơn thuốc.");
        }
    }

    /// Trimmed text of a cell; empty when it is missing or wrong (the error is recorded).
    fn text(
        &mut self,
        place: Place,
        cells: &Map<String, Value>,
        field: &str,
        required_label: Option<&str>,
        limit: usize,
    ) -> String {
        let raw = match cells.get(field) {
            None | Some(Value::Null) => "",
            Some(Value::String(raw)) => raw.trim(),
            Some(_) => {
                self.add(place, field, "Ô này phải là chữ.");
                return String::new();
            }
        };
        if raw.is_empty() {
            if let Some(label) = required_label {
                self.add(place, field, format!("Nhập {label}."));
            }
            return String::new();
        }
        if raw.contains('\0') {
            self.add(place, field, "Có ký tự không hợp lệ.");
            return String::new();
        }
        if raw.chars().count() > limit {
            self.add(place, field, format!("Tối đa {limit} ký tự."));
            return String::new();
        }
        raw.to_string()
    }
}

/// Whole number of a JSON number (`5` or `5.0`), within what JavaScript keeps exactly.
fn whole_number(value: &Value) -> Option<i64> {
    let number = match value.as_i64() {
        Some(number) => number,
        None => {
            let float = value.as_f64()?;
            if float.fract() != 0.0 || float.abs() > MAX_SAFE_INTEGER as f64 {
                return None;
            }
            float as i64
        }
    };
    (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER)
        .contains(&number)
        .then_some(number)
}

/// `true` when `raw` has the shape of `pattern`, where `0` stands for any digit.
fn has_shape(raw: &str, pattern: &str) -> bool {
    raw.len() == pattern.len()
        && raw.bytes().zip(pattern.bytes()).all(|(byte, wanted)| {
            if wanted == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == wanted
            }
        })
}

fn parse_birth_date(raw: &str) -> Option<NaiveDate> {
    if !has_shape(raw, "00/00/0000") {
        return None;
    }
    NaiveDate::parse_from_str(raw, "%d/%m/%Y")
        .ok()
        .filter(|date| date.year() >= 100)
}

fn parse_issued_at(raw: &str) -> Option<NaiveDateTime> {
    // Second 60 is refused here: chrono would read it as a leap second.
    if !has_shape(raw, "0000-00-00 00:00:00") || raw.as_bytes()[17] > b'5' {
        return None;
    }
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
        .ok()
        .filter(|at| at.year() >= 100)
}

fn follow_up_exists(issued_on: NaiveDate, days: i64) -> bool {
    u64::try_from(days)
        .ok()
        .and_then(|days| issued_on.checked_add_days(Days::new(days)))
        .is_some_and(|date| date.year() <= 9999)
}

/// The lines of a list; a missing list, or a line that is not an object, is an error.
fn lines<'a>(
    errors: &mut Errors,
    root: &'a Map<String, Value>,
    list: &'static str,
    empty_message: &str,
) -> Vec<(usize, &'a Map<String, Value>)> {
    let rows = match root.get(list) {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(rows)) => rows.as_slice(),
        Some(_) => {
            errors.add(Place::Root, list, "Ô này phải là danh sách.");
            return Vec::new();
        }
    };
    if rows.is_empty() {
        errors.add(Place::Root, list, empty_message);
    }
    let mut out = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        match row {
            Value::Object(cells) => out.push((index, cells)),
            _ => errors.add(
                Place::Line(list, index),
                list,
                "Dòng này không đúng cấu trúc.",
            ),
        }
    }
    out
}

fn check_diagnosis(errors: &mut Errors, index: usize, cells: &Map<String, Value>) -> Value {
    let place = Place::Line(LIST_DIAGNOSES, index);
    let code = errors.text(place, cells, "ma_chan_doan", Some("mã chẩn đoán"), TEXT_LIMIT);
    let name = errors.text(place, cells, "ten_chan_doan", Some("tên chẩn đoán"), TEXT_LIMIT);
    let conclusion = errors.text(place, cells, "ket_luan", Some("kết luận"), TEXT_LIMIT);
    errors.unknown_fields(place, cells, DIAGNOSIS_FIELDS);
    json!({"ma_chan_doan": code, "ten_chan_doan": name, "ket_luan": conclusion})
}

fn check_drug(errors: &mut Errors, index: usize, cells: &Map<String, Value>) -> Value {
    let place = Place::Line(LIST_DRUGS, index);
    let code = errors.text(place, cells, "ma_thuoc", Some("mã thuốc"), DRUG_CODE_LIMIT);
    let brand = errors.text(
        place,
        cells,
        "biet_duoc",
        Some("biệt dược / hoạt chất"),
        TEXT_LIMIT,
    );
    let name = errors.text(place, cells, "ten_thuoc", Some("tên thuốc"), TEXT_LIMIT);
    let unit = errors.text(place, cells, "don_vi_tinh", Some("đơn vị tính"), TEXT_LIMIT);
    let quantity = check_quantity(errors, place, cells.get("so_luong"));
    let usage = errors.text(place, cells, "cach_dung", Some("cách dùng"), TEXT_LIMIT);
    errors.unknown_fields(place, cells, DRUG_FIELDS);
    json!({
        "ma_thuoc": code,
        "biet_duoc": brand,
        "ten_thuoc": name,
        "don_vi_tinh": unit,
        "so_luong": quantity,
        "cach_dung": usage,
    })
}

fn check_quantity(errors: &mut Errors, place: Place, cell: Option<&Value>) -> i64 {
    let message = match cell {
        None | Some(Value::Null) => "Nhập số lượng.",
        Some(value) => match (value.as_f64(), whole_number(value)) {
            (None, _) => "Ô này phải là số.",
            (Some(quantity), _) if quantity <= 0.0 => "Số lượng phải lớn hơn 0.",
            (Some(_), Some(quantity)) => return quantity,
            (Some(_), None) => "Số lượng phải là số nguyên.",
        },
    };
    errors.add(place, "so_luong", message);
    0
}

/// Check every rule and collect every error, in the order of the form.
pub fn check(value: &Value) -> Result<CheckedRx, Vec<HubRxFieldError>> {
    let mut errors = Errors::default();
    let Value::Object(root) = value else {
        errors.add(Place::Root, "payload", "Đơn thuốc không đúng cấu trúc.");
        return Err(errors.0);
    };

    if root.get("loai_don_thuoc").and_then(Value::as_str) != Some("c") {
        errors.add(
            Place::Root,
            "loai_don_thuoc",
            "Chỉ hỗ trợ đơn thuốc cơ bản (loại c).",
        );
    }
    let code = errors.text(
        Place::Root,
        root,
        "ma_don_thuoc",
        Some("mã đơn thuốc"),
        TEXT_LIMIT,
    );
    let patient_id = match root.get("patient_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) if raw.trim().is_empty() => None,
        Some(cell) => {
            let parsed = cell.as_str().and_then(|raw| Uuid::parse_str(raw.trim()).ok());
            if parsed.is_none() {
                errors.add(Place::Root, "patient_id", "Mã khách không hợp lệ.");
            }
            parsed
        }
    };
    let patient_name = errors.text(
        Place::Root,
        root,
        "ho_ten_benh_nhan",
        Some("họ tên người bệnh"),
        TEXT_LIMIT,
    );
    let birth = errors.text(
        Place::Root,
        root,
        "ngay_sinh_benh_nhan",
        Some("ngày sinh"),
        TEXT_LIMIT,
    );
    let birth_date = parse_birth_date(&birth);
    if !birth.is_empty() && birth_date.is_none() {
        errors.add(
            Place::Root,
            "ngay_sinh_benh_nhan",
            "Nhập ngày hợp lệ theo dạng dd/mm/yyyy.",
        );
    }
    let gender = root
        .get("gioi_tinh")
        .and_then(whole_number)
        .filter(|gender| (1..=3).contains(gender));
    if gender.is_none() {
        errors.add(Place::Root, "gioi_tinh", "Chọn giới tính.");
    }
    let address = errors.text(Place::Root, root, "dia_chi", Some("địa chỉ"), TEXT_LIMIT);

    let diagnosis_rows = lines(
        &mut errors,
        root,
        LIST_DIAGNOSES,
        "Thêm ít nhất một chẩn đoán.",
    );
    let diagnoses: Vec<Value> = diagnosis_rows
        .into_iter()
        .map(|(index, cells)| check_diagnosis(&mut errors, index, cells))
        .collect();

    let treatment = match root.get("hinh_thuc_dieu_tri") {
        None | Some(Value::Null) => {
            errors.add(
                Place::Root,
                "hinh_thuc_dieu_tri",
                "Nhập mã hình thức điều trị.",
            );
            0
        }
        Some(cell) => match whole_number(cell).filter(|code| *code >= 0) {
            Some(code) => code,
            None => {
                errors.add(Place::Root, "hinh_thuc_dieu_tri", "Nhập mã bằng chữ số.");
                0
            }
        },
    };

    let drug_rows = lines(
        &mut errors,
        root,
        LIST_DRUGS,
        "Thêm ít nhất một dòng thuốc kê đơn.",
    );
    let drugs: Vec<Value> = drug_rows
        .into_iter()
        .map(|(index, cells)| check_drug(&mut errors, index, cells))
        .collect();

    let caution = errors.text(Place::Root, root, "luu_y", None, LONG_TEXT_LIMIT);
    let advice = errors.text(Place::Root, root, "loi_dan", None, LONG_TEXT_LIMIT);

    let issued = errors.text(
        Place::Root,
        root,
        "ngay_gio_ke_don",
        Some("ngày giờ kê đơn"),
        TEXT_LIMIT,
    );
    let issued_at = parse_issued_at(&issued);
    if !issued.is_empty() && issued_at.is_none() {
        errors.add(
            Place::Root,
            "ngay_gio_ke_don",
            "Chọn ngày giờ kê đơn hợp lệ.",
        );
    }
    if let (Some(birth_date), Some(issued_at)) = (birth_date, issued_at) {
        if birth_date > issued_at.date() {
            errors.add(
                Place::Root,
                "ngay_sinh_benh_nhan",
                "Ngày sinh phải trước hoặc trùng ngày kê.",
            );
        }
    }
    let follow_up_days = match root.get("ngay_tai_kham") {
        None | Some(Value::Null) => None,
        Some(cell) => {
            let days = whole_number(cell).filter(|days| {
                *days >= 0 && issued_at.map_or(true, |at| follow_up_exists(at.date(), *days))
            });
            if days.is_none() {
                errors.add(
                    Place::Root,
                    "ngay_tai_kham",
                    "Nhập số ngày nguyên từ 0 để tính ngày tái khám hợp lệ.",
                );
            }
            days
        }
    };
    errors.unknown_fields(Place::Root, root, PAYLOAD_FIELDS);

    let prescribed_at = issued_at
        .and_then(|at| at.and_local_timezone(VN_TZ).single())
        .map(|at| at.with_timezone(&Utc));
    let (Some(prescribed_at), true) = (prescribed_at, errors.0.is_empty()) else {
        if errors.0.is_empty() {
            errors.add(
                Place::Root,
                "ngay_gio_ke_don",
                "Chọn ngày giờ kê đơn hợp lệ.",
            );
        }
        return Err(errors.0);
    };

    let mut portal_body = json!({
        "loai_don_thuoc": "c",
        "ma_don_thuoc": code,
        "ho_ten_benh_nhan": patient_name,
        "ngay_sinh_benh_nhan": birth,
        "gioi_tinh": gender,
        "dia_chi": address,
        "chan_doan": diagnoses,
        "hinh_thuc_dieu_tri": treatment,
        "thong_tin_don_thuoc": drugs,
        "luu_y": caution,
        "loi_dan": advice,
        "ngay_gio_ke_don": issued,
    });
    if let Some(days) = follow_up_days {
        portal_body["ngay_tai_kham"] = json!(days);
    }
    match serde_json::from_value::<HubRxPayload>(portal_body.clone()) {
        Ok(payload) => Ok(CheckedRx {
            payload,
            portal_body,
            patient_id,
            prescribed_at,
        }),
        Err(_) => {
            errors.add(Place::Root, "payload", "Đơn thuốc không đúng cấu trúc.");
            Err(errors.0)
        }
    }
}
