//! 2 công cụ GHTK dùng được trên kênh khách, chỉ đọc: `ghtk_estimate_fee`, `ghtk_track_order`.
//!
//! Người chat có thể là bất kỳ ai, nên kết quả đi qua danh sách cho phép, từng trường kiểm kiểu; chữ trạng thái dựng từ
//! mã trạng thái, không lấy chữ tự do của API. Lỗi của API không bao giờ được chép ra.

use std::sync::Arc;

use agent_proto::{ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::hub_client::{
    code_segment, parse_args, valid_code, HubClient, HubError, READ_TIMEOUT_S,
    TOOL_TIMEOUT_MARGIN_S,
};

const ESTIMATE_PATH: &str = "/api/v1/hub-internal/ghtk/estimate-fee";
pub(crate) const SHIPMENTS_PATH: &str = "/api/v1/hub-internal/ghtk/shipments";
const MAX_WEIGHT_GRAMS: u32 = 50_000;
const MAX_HISTORY: usize = 40;
const MAX_EXTRAS: usize = 20;
const MAX_EXTRA_NAME_CHARS: usize = 80;

pub(crate) fn tools(hub: &Arc<HubClient>) -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(GhtkEstimateFeeTool::new(Arc::clone(hub))),
        Arc::new(GhtkTrackOrderTool::new(Arc::clone(hub))),
    ]
}

fn read_spec(name: &str, description: &str, parameters: Value) -> ToolSpecMeta {
    ToolSpecMeta {
        name: name.to_string(),
        description: description.to_string(),
        parameters,
        timeout_s: (READ_TIMEOUT_S + TOOL_TIMEOUT_MARGIN_S) as f64,
        max_result_chars: 8000,
        read_only: true,
        prompt_args: vec![],
        network: ToolNetwork::Internal,
    }
}

fn public_error(err: &HubError, not_found: &str) -> ToolOutput {
    let text = match err {
        HubError::MissingKey => return ToolOutput::err(err.describe()),
        HubError::Status { status: 404, .. } => not_found,
        HubError::Status {
            status: 400 | 422, ..
        } => "Thông tin gửi đi chưa được chấp nhận. Kiểm tra lại với khách rồi thử lại.",
        HubError::Status { status: 429, .. } => {
            "Đang có quá nhiều yêu cầu tới GHTK. Thử lại sau ít phút."
        }
        _ => "Chưa lấy được thông tin từ GHTK lúc này. Không đoán số liệu; hẹn khách kiểm tra lại sau.",
    };
    ToolOutput::err(text)
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Transport {
    Road,
    Fly,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EstimateArgs {
    province: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    district: Option<String>,
    ward: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    weight_grams: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value_vnd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transport: Option<Transport>,
}

struct GhtkEstimateFeeTool {
    hub: Arc<HubClient>,
    spec: ToolSpecMeta,
}

impl GhtkEstimateFeeTool {
    fn new(hub: Arc<HubClient>) -> Self {
        let spec = read_spec(
            "ghtk_estimate_fee",
            "Báo phí giao hàng GHTK từ phòng khám tới địa chỉ nhận, theo cân nặng. Chỉ tính phí, không tạo đơn. Thiếu tỉnh, phường/xã hoặc cân nặng thì hỏi khách trước, không đoán.",
            json!({
                "type": "object",
                "properties": {
                    "province": { "type": "string", "description": "Tỉnh/thành phố nhận hàng." },
                    "district": { "type": "string", "description": "Quận/huyện nhận hàng; bỏ trống nếu địa chỉ chỉ có hai cấp." },
                    "ward": { "type": "string", "description": "Phường/xã nhận hàng." },
                    "address": { "type": "string", "description": "Số nhà, đường (tùy chọn)." },
                    "weight_grams": { "type": "integer", "minimum": 1, "maximum": MAX_WEIGHT_GRAMS, "description": "Tổng cân nặng, gam." },
                    "value_vnd": { "type": "integer", "minimum": 0, "description": "Giá trị hàng khai báo, đồng (tùy chọn)." },
                    "transport": { "type": "string", "enum": ["road", "fly"], "description": "Đường bộ (mặc định) hoặc đường bay." }
                },
                "required": ["province", "ward", "weight_grams"],
                "additionalProperties": false
            }),
        );
        Self { hub, spec }
    }
}

#[async_trait]
impl ToolHandler for GhtkEstimateFeeTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let input: EstimateArgs = match parse_args(args) {
            Ok(input) => input,
            Err(out) => return out,
        };
        if input.province.trim().is_empty() || input.ward.trim().is_empty() {
            return ToolOutput::err("Cần tỉnh/thành phố và phường/xã nhận hàng.");
        }
        if !(1..=MAX_WEIGHT_GRAMS).contains(&input.weight_grams) {
            return ToolOutput::err("Cân nặng phải từ 1 đến 50000 gam.");
        }
        match self
            .hub
            .query("ghtk_estimate_fee", ESTIMATE_PATH, &input)
            .await
        {
            Ok(answer) => fee_output(&answer),
            Err(err) => public_error(&err, "Chưa báo phí được cho địa chỉ này."),
        }
    }
}

fn fee_output(answer: &Value) -> ToolOutput {
    match (
        answer.get("deliverable").and_then(Value::as_bool),
        vnd(answer, "fee_vnd"),
    ) {
        (Some(false), _) => ToolOutput::ok(
            json!({ "deliverable": false, "message": "GHTK không giao tới địa chỉ này." })
                .to_string(),
        ),
        (Some(true), Some(fee)) => {
            let extras: Vec<Value> = answer
                .get("extras")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|extra| {
                    let name: String = extra
                        .get("name")?
                        .as_str()?
                        .chars()
                        .take(MAX_EXTRA_NAME_CHARS)
                        .collect();
                    Some(json!({ "name": name, "amount_vnd": extra.get("amount_vnd")?.as_i64()? }))
                })
                .take(MAX_EXTRAS)
                .collect();
            ToolOutput::ok(
                json!({
                    "deliverable": true,
                    "fee_vnd": fee,
                    "insurance_fee_vnd": vnd(answer, "insurance_fee_vnd"),
                    "extras": extras,
                    "transport": transport(answer),
                    "note": "Báo khách fee_vnd, là phí GHTK tạm tính. Không cộng thêm insurance_fee_vnd hay extras vào fee_vnd."
                })
                .to_string(),
            )
        }
        _ => ToolOutput::err("Chưa đọc được phí GHTK trả về. Không đoán phí; hẹn khách báo lại sau."),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackArgs {
    code: String,
}

struct GhtkTrackOrderTool {
    hub: Arc<HubClient>,
    spec: ToolSpecMeta,
}

impl GhtkTrackOrderTool {
    fn new(hub: Arc<HubClient>) -> Self {
        let spec = read_spec(
            "ghtk_track_order",
            "Tra trạng thái một vận đơn GHTK theo đúng mã khách đưa: đang ở đâu, dự kiến giao, phí, tiền thu hộ. Không có tên, số điện thoại hay địa chỉ người nhận. Chưa có mã thì hỏi khách, không đoán mã.",
            json!({
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Mã vận đơn GHTK, ví dụ S1.A1.17373471." }
                },
                "required": ["code"],
                "additionalProperties": false
            }),
        );
        Self { hub, spec }
    }
}

#[async_trait]
impl ToolHandler for GhtkTrackOrderTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let input: TrackArgs = match parse_args(args) {
            Ok(input) => input,
            Err(out) => return out,
        };
        let segment = match code_segment(&input.code) {
            Ok(segment) => segment,
            Err(out) => return out,
        };
        match self
            .hub
            .get("ghtk_track_order", &format!("{SHIPMENTS_PATH}/{segment}"))
            .await
        {
            Ok(answer) => track_output(&answer),
            Err(err) => public_error(&err, "Không tìm thấy vận đơn với mã này."),
        }
    }
}

fn track_output(shipment: &Value) -> ToolOutput {
    let state = shipment_state(shipment);
    let status_code = shipment.get("status_code").and_then(Value::as_i64);
    if state.is_none() && status_code.is_none() {
        return ToolOutput::err(
            "Chưa đọc được trạng thái vận đơn. Không đoán; hẹn khách kiểm tra lại sau.",
        );
    }
    let events = shipment
        .get("history")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    // API xếp cũ trước, mới sau: giữ phần mới nhất.
    let history: Vec<Value> = events[events.len().saturating_sub(MAX_HISTORY)..]
        .iter()
        .map(|event| {
            let code = event.get("status_code").and_then(Value::as_i64);
            json!({
                "at": instant(event, "at"),
                "status_code": code,
                "status_text": code.and_then(status_text)
            })
        })
        .collect();
    ToolOutput::ok(
        json!({
            "tracking_code": code_field(shipment, "tracking_code"),
            "partner_id": code_field(shipment, "partner_id"),
            "state": state.map(|(name, _)| name),
            "status_code": status_code,
            "status_text": status_code.and_then(status_text).or(state.map(|(_, text)| text)),
            "fee_vnd": vnd(shipment, "fee_vnd"),
            "cod_vnd": vnd(shipment, "cod_vnd"),
            "transport": transport(shipment),
            "estimated_pick_at": instant(shipment, "estimated_pick_at"),
            "estimated_deliver_at": instant(shipment, "estimated_deliver_at"),
            "history": history
        })
        .to_string(),
    )
}

fn vnd(source: &Value, key: &str) -> Option<i64> {
    source.get(key)?.as_i64().filter(|amount| *amount >= 0)
}

fn transport(source: &Value) -> Option<Transport> {
    Transport::deserialize(source.get("transport")?).ok()
}

fn code_field<'a>(source: &'a Value, key: &str) -> Option<&'a str> {
    source.get(key)?.as_str().filter(|code| valid_code(code))
}

/// Chỉ trả thời điểm RFC 3339 hoặc ngày `YYYY-MM-DD`; chữ khác đi kèm bị bỏ.
fn instant(source: &Value, key: &str) -> Option<String> {
    let raw = source.get(key)?.as_str()?;
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.to_rfc3339());
    }
    let day = NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()?;
    Some(day.to_string())
}

fn shipment_state(shipment: &Value) -> Option<(&'static str, &'static str)> {
    Some(match shipment.get("state")?.as_str()? {
        "sending" => ("sending", "Đang gửi yêu cầu sang GHTK"),
        "unknown_outcome" => ("unknown_outcome", "Chưa rõ GHTK đã nhận đơn hay chưa"),
        "review" => ("review", "Phòng khám đang kiểm tra lại đơn"),
        "rejected" => ("rejected", "GHTK không nhận đơn"),
        "confirmed" => ("confirmed", "GHTK đã nhận đơn"),
        _ => return None,
    })
}

/// Bảng mã trạng thái của GHTK; mã lạ thì chỉ trả số.
fn status_text(code: i64) -> Option<&'static str> {
    Some(match code {
        -1 => "Đã hủy",
        1 => "Chờ tiếp nhận",
        2 => "Đã tiếp nhận",
        3 => "Đã lấy hàng",
        4 => "Đang giao",
        5 => "Đã giao, chờ đối soát",
        6 => "Đã đối soát",
        7 => "Lấy không thành công",
        8 => "Hoãn lấy",
        9 => "Giao không thành công",
        10 => "Hoãn giao",
        11 => "Đối soát công nợ trả hàng",
        12 => "Đang lấy hàng",
        13 => "Đã bồi thường",
        20 => "Đang hoàn",
        21 => "Đã hoàn",
        45 => "Shipper báo đã giao",
        49 => "Shipper báo không giao được",
        123 => "Shipper báo đã lấy hàng",
        127 => "Shipper báo không lấy được hàng",
        128 => "Shipper báo hoãn lấy hàng",
        410 => "Shipper báo hoãn giao hàng",
        _ => return None,
    })
}
