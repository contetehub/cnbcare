//! Validation, carrier payload builders, GHTK status mapping, and carrier date/number parsers.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use crm_hub_types::{
    HubGhtkConfigInput, HubGhtkCreateShipmentInput, HubGhtkEnvironment, HubGhtkEstimateInput,
    HubGhtkPickup, HubGhtkProductInput, HubGhtkShipmentEvent, HubGhtkShipmentState,
    HubGhtkTransport,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{HubError, HubResult};

pub const MAX_WEIGHT_GRAMS: i32 = 50_000;
pub const MAX_NOTE_CHARS: usize = 120;
pub const MAX_CODE_CHARS: usize = 100;
pub const MAX_HISTORY_EVENTS: usize = 80;

const VN_OFFSET_SECS: i32 = 7 * 3600;
const DEFAULT_DEMO_PROVINCE: &str = "Hà Nội";
const DEFAULT_DEMO_DISTRICT: &str = "Quận Cầu Giấy";
const DEFAULT_DEMO_WARD: &str = "Phường Dịch Vọng";
const DEFAULT_DEMO_ADDRESS: &str = "Phòng khám Pema";

/// Tracking code or partner id: letters, digits, `.`, `_`, `-`; starts with letter/digit; no `..`.
pub fn is_code(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= MAX_CODE_CHARS
        && trimmed.chars().next().is_some_and(char::is_alphanumeric)
        && trimmed
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !trimmed.contains("..")
}

/// Parse an integer sent by GHTK as text (supports whole numbers or finite decimal strings).
pub fn whole_number(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = trimmed.parse::<i64>() {
        return Some(value);
    }
    let normalized = trimmed.replace(',', "");
    if let Ok(value) = normalized.parse::<i64>() {
        return Some(value);
    }
    normalized
        .parse::<f64>()
        .ok()
        .filter(|f| f.is_finite() && f.abs() < 9e15)
        .map(|f| f.round() as i64)
}

fn vn_offset() -> FixedOffset {
    FixedOffset::east_opt(VN_OFFSET_SECS).expect("UTC+7 offset is valid")
}

/// Parse a timestamp returned by GHTK (RFC 3339 or Vietnam local `YYYY-MM-DD HH:MM:SS`).
pub fn parse_carrier_time(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    let offset = vn_offset();
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return offset
                .from_local_datetime(&naive)
                .earliest()
                .map(|dt| dt.with_timezone(&Utc));
        }
    }
    parse_carrier_day(trimmed)
}

/// Parse an estimated pick/deliver day returned by GHTK, such as `"2026-12-26"`,
/// `"Sáng 2026-12-26"`, `"Chiều 2026-12-26"`, or an ISO timestamp.
pub fn parse_carrier_day(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    let offset = vn_offset();
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return offset
                .from_local_datetime(&naive)
                .earliest()
                .map(|dt| dt.with_timezone(&Utc));
        }
    }

    let date = extract_iso_date(trimmed)?;
    let lower = trimmed.to_lowercase();
    let hour = if lower.contains("sáng") || lower.contains("sang") {
        9
    } else if lower.contains("chiều") || lower.contains("chieu") {
        14
    } else if lower.contains("tối") || lower.contains("toi") {
        19
    } else {
        0
    };
    let time = NaiveTime::from_hms_opt(hour, 0, 0)?;
    let naive = date.and_time(time);
    offset
        .from_local_datetime(&naive)
        .earliest()
        .map(|dt| dt.with_timezone(&Utc))
}

fn extract_iso_date(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    for i in 0..=bytes.len() - 10 {
        if bytes[i + 4] == b'-' && bytes[i + 7] == b'-' {
            if let Ok(slice) = std::str::from_utf8(&bytes[i..i + 10]) {
                if let Ok(date) = NaiveDate::parse_from_str(slice, "%Y-%m-%d") {
                    return Some(date);
                }
            }
        }
    }
    None
}

/// Vietnamese label for a GHTK numeric status code.
pub fn status_text(code: i32) -> String {
    match code {
        -1 => "Đã hủy".to_string(),
        1 => "Chờ tiếp nhận".to_string(),
        2 => "Đã tiếp nhận".to_string(),
        3 => "Đã lấy hàng".to_string(),
        4 => "Đang giao".to_string(),
        5 => "Đã giao, chờ đối soát".to_string(),
        6 => "Đã đối soát".to_string(),
        7 => "Lấy không thành công".to_string(),
        8 => "Hoãn lấy".to_string(),
        9 => "Giao không thành công".to_string(),
        10 => "Hoãn giao".to_string(),
        11 => "Đối soát công nợ trả hàng".to_string(),
        12 => "Đang lấy hàng".to_string(),
        13 => "Đã bồi thường".to_string(),
        20 => "Đang hoàn".to_string(),
        21 => "Đã hoàn".to_string(),
        45 => "Shipper báo đã giao".to_string(),
        49 => "Shipper báo không giao được".to_string(),
        123 => "Shipper báo đã lấy hàng".to_string(),
        127 => "Shipper báo không lấy được hàng".to_string(),
        128 => "Shipper báo hoãn lấy hàng".to_string(),
        410 => "Shipper báo hoãn giao hàng".to_string(),
        other => format!("Trạng thái GHTK ({other})"),
    }
}

/// Vietnamese wording combining our request state and GHTK's status number.
pub fn shipment_status_text(state: HubGhtkShipmentState, status_code: Option<i32>) -> String {
    match state {
        HubGhtkShipmentState::Confirmed => status_code
            .map(status_text)
            .unwrap_or_else(|| "GHTK đã nhận đơn".to_string()),
        HubGhtkShipmentState::Sending => "Đang gửi yêu cầu sang GHTK".to_string(),
        HubGhtkShipmentState::UnknownOutcome => "Chưa rõ GHTK đã nhận đơn hay chưa".to_string(),
        HubGhtkShipmentState::Review => "Phòng khám đang kiểm tra lại đơn".to_string(),
        HubGhtkShipmentState::Rejected => "GHTK không nhận đơn".to_string(),
    }
}

/// Whether a shipment can still be cancelled via GHTK (confirmed and not yet picked up or cancelled).
pub fn is_cancellable(state: HubGhtkShipmentState, status_code: Option<i32>) -> bool {
    state == HubGhtkShipmentState::Confirmed
        && matches!(status_code, None | Some(1 | 2 | 7 | 8 | 12 | 127 | 128))
}

/// Collapse whitespace and control characters into a single clean line.
pub fn clean_line(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalize a Vietnamese phone number to local `0...` digits (9-12 digits).
pub fn normalize_phone(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let local = if let Some(rest) = digits.strip_prefix("84") {
        if rest.len() >= 8 {
            format!("0{rest}")
        } else {
            digits
        }
    } else {
        digits
    };
    if (9..=12).contains(&local.len()) {
        Some(local)
    } else {
        None
    }
}

/// Validated GHTK shop configuration ready to authenticate and persist.
pub struct CheckedConfig {
    pub environment: HubGhtkEnvironment,
    pub shop_code: String,
    pub token: Option<String>,
    pub pick_name: String,
    pub pick_tel: String,
    pub pick_address: String,
    pub pick_province: String,
    pub pick_district: String,
    pub pick_ward: String,
}

pub fn check_config(input: HubGhtkConfigInput) -> HubResult<CheckedConfig> {
    let shop_code = clean_line(&input.shop_code);
    let pick_name = clean_line(&input.pick_name);
    let pick_address = clean_line(&input.pick_address);
    let pick_province = clean_line(&input.pick_province);
    let pick_district = clean_line(&input.pick_district);
    let pick_ward = clean_line(&input.pick_ward);
    let pick_tel = normalize_phone(&input.pick_tel)
        .ok_or_else(|| HubError::invalid("Số điện thoại nơi lấy hàng không hợp lệ."))?;
    let token = input
        .token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    if pick_name.is_empty()
        || pick_address.is_empty()
        || pick_province.is_empty()
        || pick_ward.is_empty()
    {
        return Err(HubError::invalid(
            "Vui lòng nhập đầy đủ tên, địa chỉ, tỉnh/thành và phường/xã lấy hàng.",
        ));
    }
    if token.is_some() && shop_code.is_empty() {
        return Err(HubError::invalid(
            "Vui lòng nhập mã shop (X-Client-Source) khi lưu token GHTK.",
        ));
    }

    Ok(CheckedConfig {
        environment: input.environment,
        shop_code,
        token,
        pick_name,
        pick_tel,
        pick_address,
        pick_province,
        pick_district,
        pick_ward,
    })
}

/// Validated fee-estimation request plus ready-to-send GHTK query pairs.
pub struct CheckedEstimate {
    pub pick_province: String,
    pub province: String,
    pub weight_grams: i32,
    pub value_vnd: i64,
    pub transport: HubGhtkTransport,
    pub query: Vec<(&'static str, String)>,
}

pub fn check_estimate(
    input: HubGhtkEstimateInput,
    stored_pickup: &HubGhtkPickup,
    live: bool,
) -> HubResult<CheckedEstimate> {
    let province = clean_line(&input.province);
    let district = input
        .district
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty());
    let ward = clean_line(&input.ward);
    let address = input
        .address
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty());

    if province.is_empty() || ward.is_empty() {
        return Err(HubError::invalid(
            "Cần nhập đầy đủ tỉnh/thành phố và phường/xã nhận hàng.",
        ));
    }
    if !(1..=MAX_WEIGHT_GRAMS).contains(&input.weight_grams) {
        return Err(HubError::invalid(
            "Khối lượng phải từ 1 đến 50000 gam.",
        ));
    }
    let value_vnd = input.value_vnd.unwrap_or(0);
    if value_vnd < 0 {
        return Err(HubError::invalid("Giá trị hàng khai báo không được âm."));
    }
    let transport = input.transport.unwrap_or(HubGhtkTransport::Road);

    let pick_province = pick_field(input.pick_province, &stored_pickup.pick_province);
    let pick_district = pick_field(input.pick_district, &stored_pickup.pick_district);
    let pick_ward = pick_field(input.pick_ward, &stored_pickup.pick_ward);
    let pick_address = pick_field(input.pick_address, &stored_pickup.pick_address);

    if live && (pick_province.is_empty() || pick_ward.is_empty()) {
        return Err(HubError::invalid(
            "Chưa có địa chỉ lấy hàng của phòng khám. Hãy cấu hình GHTK trước.",
        ));
    }

    let effective_pick_province = if pick_province.is_empty() {
        DEFAULT_DEMO_PROVINCE.to_string()
    } else {
        pick_province
    };
    let effective_pick_district = if pick_district.is_empty() && !live {
        DEFAULT_DEMO_DISTRICT.to_string()
    } else {
        pick_district
    };
    let effective_pick_ward = if pick_ward.is_empty() && !live {
        DEFAULT_DEMO_WARD.to_string()
    } else {
        pick_ward
    };
    let effective_pick_address = if pick_address.is_empty() && !live {
        DEFAULT_DEMO_ADDRESS.to_string()
    } else {
        pick_address
    };

    let mut query: Vec<(&'static str, String)> = vec![
        ("pick_province", effective_pick_province.clone()),
        ("province", province.clone()),
        ("ward", ward.clone()),
        ("weight", input.weight_grams.to_string()),
        ("transport", transport.as_str().to_string()),
        ("deliver_option", "none".to_string()),
    ];
    if !effective_pick_district.is_empty() {
        query.push(("pick_district", effective_pick_district));
    }
    if !effective_pick_ward.is_empty() {
        query.push(("pick_ward", effective_pick_ward));
    }
    if !effective_pick_address.is_empty() {
        query.push(("pick_address", effective_pick_address));
    }
    if let Some(d) = district {
        query.push(("district", d));
    }
    if let Some(a) = address {
        query.push(("address", a));
    }
    if value_vnd > 0 {
        query.push(("value", value_vnd.to_string()));
    }

    Ok(CheckedEstimate {
        pick_province: effective_pick_province,
        province,
        weight_grams: input.weight_grams,
        value_vnd,
        transport,
        query,
    })
}

/// Validated shipment-creation payload ready for DB claim and GHTK API submission.
pub struct CheckedCreate {
    pub partner_id: String,
    pub order_id: Option<Uuid>,
    pub patient_id: Option<Uuid>,
    pub pick_province: String,
    pub recipient_name: String,
    pub recipient_tel: String,
    pub recipient_address: String,
    pub province: String,
    pub district: Option<String>,
    pub ward: String,
    pub weight_grams: i32,
    pub cod_vnd: i64,
    pub value_vnd: i64,
    pub transport: HubGhtkTransport,
    pub shop_pays_fee: bool,
    pub pick_option: String,
    pub pick_date: Option<String>,
    pub pick_shift: Option<i32>,
    pub products_json: Value,
    pub note: String,
    pub carrier_payload: Value,
}

pub fn check_create(
    input: HubGhtkCreateShipmentInput,
    stored_pickup: &HubGhtkPickup,
    live: bool,
) -> HubResult<CheckedCreate> {
    let partner_id = input.partner_id.trim().to_string();
    if !is_code(&partner_id) {
        return Err(HubError::invalid(
            "Mã đơn hàng (partner_id) không hợp lệ: chỉ gồm chữ, số, dấu chấm, gạch dưới, gạch ngang.",
        ));
    }
    let recipient_name = clean_line(&input.recipient_name);
    let recipient_tel = normalize_phone(&input.recipient_tel)
        .ok_or_else(|| HubError::invalid("Số điện thoại người nhận không hợp lệ."))?;
    let province = clean_line(&input.province);
    let district = input
        .district
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty());
    let ward = clean_line(&input.ward);
    let address = clean_line(&input.address);
    let street = input
        .street
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty());
    let hamlet = input
        .hamlet
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty());

    if recipient_name.is_empty()
        || province.is_empty()
        || ward.is_empty()
        || address.is_empty()
    {
        return Err(HubError::invalid(
            "Vui lòng nhập đầy đủ tên người nhận, địa chỉ, phường/xã và tỉnh/thành phố.",
        ));
    }
    if input.cod_vnd < 0 || input.value_vnd < 0 {
        return Err(HubError::invalid(
            "Tiền thu hộ và giá trị hàng hóa không được âm.",
        ));
    }

    let pick_option = match input.pick_option.as_deref().map(str::trim) {
        None | Some("") | Some("cod") => "cod".to_string(),
        Some("post") => "post".to_string(),
        Some(_) => {
            return Err(HubError::invalid(
                "Hình thức lấy hàng (pick_option) chỉ nhận 'cod' hoặc 'post'.",
            ))
        }
    };
    let pick_date = match input.pick_date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            NaiveDate::parse_from_str(raw, "%Y-%m-%d")
                .map_err(|_| HubError::invalid("Ngày lấy hàng (pick_date) phải theo định dạng YYYY-MM-DD."))?;
            Some(raw.to_string())
        }
        None => None,
    };
    if let Some(shift) = input.pick_shift {
        if !matches!(shift, 1 | 2) {
            return Err(HubError::invalid(
                "Ca lấy hàng (pick_shift) chỉ nhận 1 (sáng) hoặc 2 (chiều).",
            ));
        }
    }
    let note = input.note.as_deref().map(clean_line).unwrap_or_default();
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(HubError::invalid("Ghi chú tối đa 120 ký tự."));
    }

    if input.products.is_empty() {
        return Err(HubError::invalid("Cần ít nhất một sản phẩm trong đơn hàng."));
    }
    let mut total_weight_grams: i64 = 0;
    let mut stored_products = Vec::with_capacity(input.products.len());
    let mut carrier_products = Vec::with_capacity(input.products.len());

    for product in &input.products {
        let checked_p = check_product(product)?;
        let line_weight = i64::from(checked_p.quantity)
            .checked_mul(i64::from(checked_p.weight_grams))
            .ok_or_else(|| HubError::invalid("Tổng khối lượng sản phẩm vượt giới hạn."))?;
        total_weight_grams = total_weight_grams
            .checked_add(line_weight)
            .ok_or_else(|| HubError::invalid("Tổng khối lượng sản phẩm vượt giới hạn."))?;

        let mut cp = Map::new();
        cp.insert("name".to_string(), json!(checked_p.name));
        let weight_kg = ((f64::from(checked_p.weight_grams) / 1000.0) * 1000.0).round() / 1000.0;
        cp.insert("weight".to_string(), json!(weight_kg));
        cp.insert("quantity".to_string(), json!(checked_p.quantity));
        if let Some(price) = checked_p.price_vnd {
            cp.insert("price".to_string(), json!(price));
        }
        if let Some(ref code) = checked_p.product_code {
            cp.insert("product_code".to_string(), json!(code));
        }
        carrier_products.push(Value::Object(cp));
        stored_products.push(checked_p);
    }

    if !(1..=i64::from(MAX_WEIGHT_GRAMS)).contains(&total_weight_grams) {
        return Err(HubError::invalid(
            "Tổng khối lượng đơn hàng phải từ 1 đến 50000 gam.",
        ));
    }
    let weight_grams = i32::try_from(total_weight_grams)
        .map_err(|_| HubError::invalid("Tổng khối lượng đơn hàng không hợp lệ."))?;

    let pick_name = pick_field(input.pick_name, &stored_pickup.pick_name);
    let pick_tel_raw = pick_field(input.pick_tel, &stored_pickup.pick_tel);
    let pick_address = pick_field(input.pick_address, &stored_pickup.pick_address);
    let pick_province = pick_field(input.pick_province, &stored_pickup.pick_province);
    let pick_district = pick_field(input.pick_district, &stored_pickup.pick_district);
    let pick_ward = pick_field(input.pick_ward, &stored_pickup.pick_ward);

    let pick_tel = if pick_tel_raw.is_empty() && !live {
        "0900000000".to_string()
    } else {
        normalize_phone(&pick_tel_raw)
            .ok_or_else(|| HubError::invalid("Số điện thoại lấy hàng không hợp lệ. Hãy kiểm tra cấu hình GHTK."))?
    };

    if live
        && (pick_name.is_empty()
            || pick_address.is_empty()
            || pick_province.is_empty()
            || pick_ward.is_empty())
    {
        return Err(HubError::invalid(
            "Chưa đủ thông tin nơi lấy hàng của phòng khám. Hãy cập nhật cấu hình GHTK.",
        ));
    }

    let effective_pick_name = if pick_name.is_empty() {
        "Pema Clinic".to_string()
    } else {
        pick_name
    };
    let effective_pick_address = if pick_address.is_empty() {
        DEFAULT_DEMO_ADDRESS.to_string()
    } else {
        pick_address
    };
    let effective_pick_province = if pick_province.is_empty() {
        DEFAULT_DEMO_PROVINCE.to_string()
    } else {
        pick_province
    };
    let effective_pick_district = if pick_district.is_empty() && !live {
        DEFAULT_DEMO_DISTRICT.to_string()
    } else {
        pick_district
    };
    let effective_pick_ward = if pick_ward.is_empty() {
        DEFAULT_DEMO_WARD.to_string()
    } else {
        pick_ward
    };

    let transport = input.transport.unwrap_or(HubGhtkTransport::Road);

    let mut recipient_parts = vec![address.as_str(), ward.as_str()];
    if let Some(ref d) = district {
        recipient_parts.push(d.as_str());
    }
    recipient_parts.push(province.as_str());
    let recipient_address = recipient_parts.join(", ");

    let mut order = Map::new();
    order.insert("id".to_string(), json!(partner_id));
    order.insert("pick_name".to_string(), json!(effective_pick_name));
    order.insert("pick_address".to_string(), json!(effective_pick_address));
    order.insert("pick_province".to_string(), json!(effective_pick_province));
    if !effective_pick_district.is_empty() {
        order.insert("pick_district".to_string(), json!(effective_pick_district));
    }
    order.insert("pick_ward".to_string(), json!(effective_pick_ward));
    order.insert("pick_tel".to_string(), json!(pick_tel));
    order.insert("tel".to_string(), json!(recipient_tel));
    order.insert("name".to_string(), json!(recipient_name));
    order.insert("address".to_string(), json!(address));
    order.insert("province".to_string(), json!(province));
    if let Some(ref d) = district {
        order.insert("district".to_string(), json!(d));
    }
    order.insert("ward".to_string(), json!(ward));
    if let Some(ref s) = street {
        order.insert("street".to_string(), json!(s));
    }
    // GHTK requires a street or a hamlet; send "Khác" when hamlet is missing.
    let hamlet_value = hamlet.as_deref().unwrap_or("Khác");
    order.insert("hamlet".to_string(), json!(hamlet_value));
    order.insert(
        "is_freeship".to_string(),
        json!(if input.shop_pays_fee { 1 } else { 0 }),
    );
    order.insert("pick_money".to_string(), json!(input.cod_vnd));
    order.insert("value".to_string(), json!(input.value_vnd));
    order.insert("transport".to_string(), json!(transport.as_str()));
    order.insert("pick_option".to_string(), json!(pick_option));
    if let Some(ref date) = pick_date {
        order.insert("pick_date".to_string(), json!(date));
    }
    if let Some(shift) = input.pick_shift {
        order.insert("pick_work_shift".to_string(), json!(shift));
    }
    if !note.is_empty() {
        order.insert("note".to_string(), json!(note));
    }

    let carrier_payload = json!({
        "products": carrier_products,
        "order": Value::Object(order),
    });
    let products_json = serde_json::to_value(&stored_products)
        .map_err(|_| HubError::invalid("Danh sách sản phẩm không hợp lệ."))?;

    Ok(CheckedCreate {
        partner_id,
        order_id: input.order_id,
        patient_id: input.patient_id,
        pick_province: effective_pick_province,
        recipient_name,
        recipient_tel,
        recipient_address,
        province,
        district,
        ward,
        weight_grams,
        cod_vnd: input.cod_vnd,
        value_vnd: input.value_vnd,
        transport,
        shop_pays_fee: input.shop_pays_fee,
        pick_option,
        pick_date,
        pick_shift: input.pick_shift,
        products_json,
        note,
        carrier_payload,
    })
}

fn check_product(input: &HubGhtkProductInput) -> HubResult<HubGhtkProductInput> {
    let name = clean_line(&input.name);
    if name.is_empty() {
        return Err(HubError::invalid("Tên sản phẩm không được để trống."));
    }
    if input.quantity <= 0 {
        return Err(HubError::invalid("Số lượng sản phẩm phải lớn hơn 0."));
    }
    if input.weight_grams <= 0 {
        return Err(HubError::invalid("Khối lượng mỗi sản phẩm phải lớn hơn 0 gam."));
    }
    if input.price_vnd.is_some_and(|price| price < 0) {
        return Err(HubError::invalid("Giá sản phẩm không được âm."));
    }
    let product_code = input
        .product_code
        .as_deref()
        .map(clean_line)
        .filter(|s| !s.is_empty());
    Ok(HubGhtkProductInput {
        name,
        quantity: input.quantity,
        weight_grams: input.weight_grams,
        price_vnd: input.price_vnd,
        product_code,
    })
}

fn pick_field(override_val: Option<String>, fallback: &str) -> String {
    override_val
        .map(|s| clean_line(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| clean_line(fallback))
}

/// Parsed GHTK webhook payload with deterministic deduplication key.
pub struct ParsedWebhook {
    pub dedup_key: String,
    pub event_at: Option<DateTime<Utc>>,
    pub tracking_code: String,
    pub partner_id: Option<String>,
    pub status_code: i32,
    pub status_text: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub fee_vnd: Option<i64>,
    pub cod_vnd: Option<i64>,
    pub weight_grams: Option<i32>,
    pub raw_json: Value,
}

pub fn parse_webhook(clinic_id: Uuid, raw_json: Value) -> HubResult<ParsedWebhook> {
    let obj = raw_json
        .as_object()
        .ok_or_else(|| HubError::invalid("Nội dung webhook GHTK phải là JSON object."))?;

    let tracking_code = json_text(obj.get("label_id"))
        .or_else(|| json_text(obj.get("tracking_code")))
        .or_else(|| json_text(obj.get("label")))
        .filter(|code| is_code(code))
        .ok_or_else(|| HubError::invalid("Webhook thiếu hoặc sai mã vận đơn (label_id)."))?;

    let status_code = obj
        .get("status_id")
        .or_else(|| obj.get("status"))
        .and_then(json_i32)
        .ok_or_else(|| HubError::invalid("Webhook thiếu hoặc sai mã trạng thái (status_id)."))?;

    let partner_id = json_text(obj.get("partner_id")).filter(|id| is_code(id));
    let action_time_raw = json_text(obj.get("action_time")).unwrap_or_default();
    let event_at = if action_time_raw.is_empty() {
        None
    } else {
        parse_carrier_time(&action_time_raw)
    };
    let reason_code = json_text(obj.get("reason_code"));
    let reason = json_text(obj.get("reason")).map(|r| clean_line(&r));
    let fee_vnd = obj.get("fee").and_then(json_nonneg_i64);
    let cod_vnd = obj.get("pick_money").and_then(json_nonneg_i64);
    let weight_grams = obj.get("weight").and_then(parse_webhook_weight_grams);

    let mut hasher = Sha256::new();
    hasher.update(clinic_id.as_bytes());
    hasher.update(b"|");
    hasher.update(tracking_code.as_bytes());
    hasher.update(b"|");
    hasher.update(status_code.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(action_time_raw.as_bytes());
    hasher.update(b"|");
    hasher.update(reason_code.as_deref().unwrap_or("").as_bytes());
    let dedup_key = hex::encode(hasher.finalize());

    Ok(ParsedWebhook {
        dedup_key,
        event_at,
        tracking_code,
        partner_id,
        status_code,
        status_text: status_text(status_code),
        reason_code,
        reason,
        fee_vnd,
        cod_vnd,
        weight_grams,
        raw_json,
    })
}

/// Append one shipment history event, keeping the newest `MAX_HISTORY_EVENTS` items oldest-first.
pub fn append_history(history: &mut Vec<HubGhtkShipmentEvent>, event: HubGhtkShipmentEvent) {
    history.push(event);
    if history.len() > MAX_HISTORY_EVENTS {
        let drop_count = history.len() - MAX_HISTORY_EVENTS;
        history.drain(0..drop_count);
    }
}

fn json_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn json_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.abs() < 9e15)
                .map(|f| f.round() as i64)
        }),
        Value::String(s) => whole_number(s),
        _ => None,
    }
}

fn json_i32(value: &Value) -> Option<i32> {
    json_i64(value).and_then(|n| i32::try_from(n).ok())
}

fn json_nonneg_i64(value: &Value) -> Option<i64> {
    json_i64(value).filter(|n| *n >= 0)
}

/// GHTK webhooks commonly send `weight` in kilograms (e.g. `0.5` or `1.25`), though some sources
/// send whole grams (>= 50). Values in `(0, 50)` are treated as kilograms and converted to grams.
fn parse_webhook_weight_grams(value: &Value) -> Option<i32> {
    let raw = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().replace(',', "").parse::<f64>().ok()?,
        _ => return None,
    };
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let grams = if raw < 50.0 {
        (raw * 1000.0).round() as i64
    } else {
        raw.round() as i64
    };
    i32::try_from(grams)
        .ok()
        .filter(|g| (1..=MAX_WEIGHT_GRAMS).contains(g))
}
