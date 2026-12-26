//! 6 công cụ nội bộ: tạo/hủy đơn GHTK, đồng bộ và đối soát MISA, kiểm tra và gửi đơn thuốc quốc gia.
//!
//! Khai `ToolAudience::Internal` và từ chối trong nhóm chat. Bốn công cụ ghi còn từ chối ở tin chủ động và lượt của ca,
//! vì ở đó không có người ra lệnh. Lệnh ghi không bao giờ tự gửi lại.

use std::sync::Arc;

use agent_proto::{ToolAudience, ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::ghtk_public::{Transport, SHIPMENTS_PATH};
use crate::hub_client::{
    code_segment, parse_args, unknown_outcome, valid_code, HubClient, READ_TIMEOUT_S,
    TOOL_TIMEOUT_MARGIN_S, WRITE_TIMEOUT_S,
};

const MISA_SYNC_PATH: &str = "/api/v1/hub-internal/misa/vouchers/sync";
const MISA_RECONCILE_PATH: &str = "/api/v1/hub-internal/misa/reconcile";
const RX_VALIDATE_PATH: &str = "/api/v1/hub-internal/prescriptions/validate";
const RX_SUBMIT_PATH: &str = "/api/v1/hub-internal/prescriptions/submit";
const GHTK_CANCELLED: i64 = -1;
const MAX_RECONCILE_ROWS: usize = 40;

const CHECK_GHTK: &str =
    "Kiểm tra trong danh sách vận đơn GHTK của CRM trước; không tạo lại bằng mã đơn khác.";
const CHECK_CANCEL: &str = "Xem lại trạng thái bằng ghtk_track_order.";
const CHECK_MISA: &str = "Xem lại bằng misa_reconcile.";
const CHECK_RX: &str = "Kiểm tra trên cổng Đơn thuốc Quốc gia; không gửi lại bằng mã đơn khác.";

const SHIPMENT_FIELDS: &[&str] = &[
    "id",
    "partner_id",
    "tracking_code",
    "state",
    "status_code",
    "status_text",
    "order_id",
    "weight_grams",
    "cod_vnd",
    "value_vnd",
    "fee_vnd",
    "insurance_fee_vnd",
    "transport",
    "cancellable",
    "error",
    "estimated_pick_at",
    "estimated_deliver_at",
];
const VOUCHER_FIELDS: &[&str] = &[
    "id",
    "ref_no",
    "misa_ref_no",
    "order_id",
    "patient_code",
    "customer_code",
    "status",
    "total_vnd",
    "received_vnd",
    "lines",
    "error",
    "attempts",
    "synced_at",
];
const RECONCILE_FIELDS: &[&str] = &[
    "generated_at",
    "from_date",
    "to_date",
    "order_count",
    "order_total_vnd",
    "voucher_count",
    "voucher_total_vnd",
    "difference_vnd",
    "matched_count",
    "issue_count",
];
const RECONCILE_ROW_FIELDS: &[&str] = &[
    "order_id",
    "order_date",
    "patient_code",
    "order_total_vnd",
    "voucher_id",
    "voucher_ref_no",
    "voucher_total_vnd",
    "difference_vnd",
    "status",
];
const RX_FIELDS: &[&str] = &[
    "id",
    "code",
    "status",
    "portal_message",
    "diagnosis_code",
    "drug_count",
    "prescribed_at",
    "submitted_at",
];

pub(crate) fn tools(hub: &Arc<HubClient>) -> Vec<Arc<dyn ToolHandler>> {
    [
        Action::GhtkCreateOrder,
        Action::GhtkCancelOrder,
        Action::MisaSyncVoucher,
        Action::MisaReconcile,
        Action::RxValidate,
        Action::RxSubmit,
    ]
    .into_iter()
    .map(|action| {
        Arc::new(InternalTool {
            hub: Arc::clone(hub),
            action,
            spec: action.spec(),
        }) as Arc<dyn ToolHandler>
    })
    .collect()
}

#[derive(Debug, Clone, Copy)]
enum Action {
    GhtkCreateOrder,
    GhtkCancelOrder,
    MisaSyncVoucher,
    MisaReconcile,
    RxValidate,
    RxSubmit,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::GhtkCreateOrder => "ghtk_create_order",
            Self::GhtkCancelOrder => "ghtk_cancel_order",
            Self::MisaSyncVoucher => "misa_sync_voucher",
            Self::MisaReconcile => "misa_reconcile",
            Self::RxValidate => "rx_validate",
            Self::RxSubmit => "rx_submit",
        }
    }

    fn read_only(self) -> bool {
        matches!(self, Self::MisaReconcile | Self::RxValidate)
    }

    fn description(self) -> &'static str {
        match self {
            Self::GhtkCreateOrder => "Tạo đơn giao hàng GHTK thật. Chỉ gọi khi người dùng đã ra lệnh rõ và đủ người nhận, địa chỉ, hàng, tiền thu hộ, ai trả phí. Mỗi partner_id là một kiện; chưa rõ kết quả thì không gọi lại.",
            Self::GhtkCancelOrder => "Hủy vận đơn GHTK thật theo mã. Chỉ gọi khi người dùng đã ra lệnh rõ hủy đúng mã đó. Chưa rõ kết quả thì tra lại, không gọi lại.",
            Self::MisaSyncVoucher => "Gửi chứng từ bán hàng của một đơn CRM sang MISA AMIS. Chỉ gọi khi người dùng đã ra lệnh rõ cho đúng đơn đó. Chưa rõ kết quả thì đối soát, không gọi lại.",
            Self::MisaReconcile => "Đối soát đơn CRM với chứng từ MISA: tổng tiền hai bên, chênh lệch và các đơn thiếu, lệch hoặc lỗi. Chỉ đọc.",
            Self::RxValidate => "Kiểm tra một đơn thuốc theo quy định Đơn thuốc Quốc gia, trả danh sách lỗi. Không gửi đơn. Phải chạy và hết lỗi trước rx_submit.",
            Self::RxSubmit => "Gửi đơn thuốc thật lên cổng Đơn thuốc Quốc gia. Chỉ gọi khi người dùng đã ra lệnh rõ gửi đơn này và rx_validate không còn lỗi. Chưa rõ kết quả thì không gọi lại.",
        }
    }

    fn parameters(self) -> Value {
        match self {
            Self::GhtkCreateOrder => create_schema(),
            Self::GhtkCancelOrder => json!({
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Mã vận đơn GHTK, ví dụ S1.A1.17373471." }
                },
                "required": ["code"],
                "additionalProperties": false
            }),
            Self::MisaSyncVoucher => json!({
                "type": "object",
                "properties": {
                    "order_id": { "type": "string", "format": "uuid", "description": "ID đơn trong CRM (UUID)." },
                    "customer_code": { "type": "string", "description": "Mã đối tượng khách trên MISA; bỏ trống thì dùng mã bệnh nhân." }
                },
                "required": ["order_id"],
                "additionalProperties": false
            }),
            Self::MisaReconcile => json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            Self::RxValidate | Self::RxSubmit => rx_schema(),
        }
    }

    fn spec(self) -> ToolSpecMeta {
        let http_timeout_s = if self.read_only() {
            READ_TIMEOUT_S
        } else {
            WRITE_TIMEOUT_S
        };
        ToolSpecMeta {
            name: self.name().to_string(),
            description: self.description().to_string(),
            parameters: self.parameters(),
            timeout_s: (http_timeout_s + TOOL_TIMEOUT_MARGIN_S) as f64,
            max_result_chars: 16000,
            read_only: self.read_only(),
            prompt_args: vec![],
            network: ToolNetwork::Internal,
        }
    }
}

struct InternalTool {
    hub: Arc<HubClient>,
    action: Action,
    spec: ToolSpecMeta,
}

#[async_trait]
impl ToolHandler for InternalTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    fn audience(&self) -> ToolAudience {
        ToolAudience::Internal
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if ctx.is_group {
            return ToolOutput::err("Không dùng được công cụ này trong cuộc trò chuyện nhóm.");
        }
        if !self.action.read_only() && (ctx.is_proactive || ctx.case_turn_key.is_some()) {
            return ToolOutput::err(
                "Công cụ này chỉ chạy khi có người ra lệnh trực tiếp, không chạy ở tin chủ động hay lượt của ca.",
            );
        }
        let result = match self.action {
            Action::GhtkCreateOrder => self.create_order(args).await,
            Action::GhtkCancelOrder => self.cancel_order(args).await,
            Action::MisaSyncVoucher => self.sync_voucher(args).await,
            Action::MisaReconcile => self.reconcile(args).await,
            Action::RxValidate => self.rx_validate(args).await,
            Action::RxSubmit => self.rx_submit(args).await,
        };
        result.unwrap_or_else(|out| out)
    }
}

impl InternalTool {
    async fn create_order(&self, args: Value) -> Result<ToolOutput, ToolOutput> {
        let mut input: CreateArgs = parse_args(args)?;
        input.partner_id = input.partner_id.trim().to_string();
        input.check()?;
        let answer = self
            .hub
            .write(self.action.name(), SHIPMENTS_PATH, Some(&input))
            .await
            .map_err(|err| err.write_error(CHECK_GHTK))?;
        let view = pick(&answer, SHIPMENT_FIELDS);
        Ok(match text_of(&answer, "state") {
            "confirmed" => ToolOutput::ok(format!("GHTK đã nhận đơn. {view}")),
            "rejected" => ToolOutput::err(format!("GHTK từ chối, chưa có đơn nào được tạo. {view}")),
            _ => unknown_outcome(&format!("GHTK chưa xác nhận đơn. {view}"), CHECK_GHTK),
        })
    }

    async fn cancel_order(&self, args: Value) -> Result<ToolOutput, ToolOutput> {
        let input: CancelArgs = parse_args(args)?;
        let segment = code_segment(&input.code)?;
        let answer = self
            .hub
            .write(
                self.action.name(),
                &format!("{SHIPMENTS_PATH}/{segment}/cancel"),
                None::<&Value>,
            )
            .await
            .map_err(|err| err.write_error(CHECK_CANCEL))?;
        let view = pick(&answer, SHIPMENT_FIELDS);
        let cancelled =
            answer.get("status_code").and_then(Value::as_i64) == Some(GHTK_CANCELLED);
        Ok(if cancelled {
            ToolOutput::ok(format!("Vận đơn đã hủy. {view}"))
        } else {
            unknown_outcome(
                &format!("Vận đơn chưa về trạng thái đã hủy. {view}"),
                CHECK_CANCEL,
            )
        })
    }

    async fn sync_voucher(&self, args: Value) -> Result<ToolOutput, ToolOutput> {
        let input: MisaSyncArgs = parse_args(args)?;
        let answer = self
            .hub
            .write(self.action.name(), MISA_SYNC_PATH, Some(&input))
            .await
            .map_err(|err| err.write_error(CHECK_MISA))?;
        let view = pick(&answer, VOUCHER_FIELDS);
        Ok(match text_of(&answer, "status") {
            "synced" => ToolOutput::ok(format!("MISA đã nhận chứng từ. {view}")),
            "pending" => ToolOutput::ok(format!(
                "Chứng từ đang chờ, MISA CHƯA xác nhận: đừng báo là đã xong. {CHECK_MISA} {view}"
            )),
            "failed" => ToolOutput::err(format!("Đồng bộ MISA không thành công. {view}")),
            _ => unknown_outcome(&format!("MISA chưa trả lời. {view}"), CHECK_MISA),
        })
    }

    async fn reconcile(&self, args: Value) -> Result<ToolOutput, ToolOutput> {
        if !args.is_null() {
            parse_args::<NoArgs>(args)?;
        }
        let answer = self
            .hub
            .get(self.action.name(), MISA_RECONCILE_PATH)
            .await
            .map_err(|err| err.read_error())?;
        let Some(rows) = answer.get("rows").and_then(Value::as_array) else {
            return Err(ToolOutput::err("Không đọc được báo cáo đối soát MISA."));
        };
        let issues: Vec<&Value> = rows
            .iter()
            .filter(|row| text_of(row, "status") != "matched")
            .collect();
        let shown: Vec<Value> = issues
            .iter()
            .take(MAX_RECONCILE_ROWS)
            .map(|row| pick(row, RECONCILE_ROW_FIELDS))
            .collect();
        Ok(ToolOutput::ok(
            json!({
                "summary": pick(&answer, RECONCILE_FIELDS),
                "issues_not_shown": issues.len() - shown.len(),
                "issues": shown
            })
            .to_string(),
        ))
    }

    async fn rx_validate(&self, args: Value) -> Result<ToolOutput, ToolOutput> {
        let input: RxPayload = parse_args(args)?;
        let answer = self
            .hub
            .query(self.action.name(), RX_VALIDATE_PATH, &input)
            .await
            .map_err(|err| err.read_error())?;
        let errors = answer
            .get("errors")
            .and_then(Value::as_array)
            .filter(|_| answer.get("valid").is_some_and(Value::is_boolean))
            .ok_or_else(|| ToolOutput::err("Không đọc được kết quả kiểm tra đơn thuốc."))?;
        let valid = answer["valid"] == Value::Bool(true) && errors.is_empty();
        Ok(ToolOutput::ok(
            json!({ "valid": valid, "errors": errors }).to_string(),
        ))
    }

    async fn rx_submit(&self, args: Value) -> Result<ToolOutput, ToolOutput> {
        let input: RxPayload = parse_args(args)?;
        if input.ma_don_thuoc.trim().is_empty() {
            return Err(ToolOutput::err("Thiếu ma_don_thuoc: mỗi mã đơn chỉ gửi một lần."));
        }
        let answer = self
            .hub
            .write(self.action.name(), RX_SUBMIT_PATH, Some(&input))
            .await
            .map_err(|err| err.write_error(CHECK_RX))?;
        let view = pick(&answer, RX_FIELDS);
        Ok(match text_of(&answer, "status") {
            "submitted" => ToolOutput::ok(format!("Cổng Đơn thuốc Quốc gia đã nhận đơn. {view}")),
            "rejected" => ToolOutput::err(format!("Cổng Đơn thuốc Quốc gia từ chối đơn. {view}")),
            _ => unknown_outcome(&format!("Cổng chưa xác nhận đơn. {view}"), CHECK_RX),
        })
    }
}

fn pick(source: &Value, keys: &[&str]) -> Value {
    let picked: Map<String, Value> = keys
        .iter()
        .filter_map(|key| {
            source
                .get(*key)
                .map(|value| ((*key).to_string(), value.clone()))
        })
        .collect();
    Value::Object(picked)
}

fn text_of<'a>(source: &'a Value, key: &str) -> &'a str {
    source.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelArgs {
    code: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MisaSyncArgs {
    order_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_code: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum PickOption {
    Cod,
    Post,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProductArgs {
    name: String,
    quantity: u32,
    weight_grams: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    price_vnd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_code: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    partner_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patient_id: Option<Uuid>,
    recipient_name: String,
    recipient_tel: String,
    province: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    district: Option<String>,
    ward: String,
    address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hamlet: Option<String>,
    products: Vec<ProductArgs>,
    cod_vnd: u64,
    value_vnd: u64,
    shop_pays_fee: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transport: Option<Transport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pick_option: Option<PickOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pick_date: Option<chrono::NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pick_shift: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

impl CreateArgs {
    fn check(&self) -> Result<(), ToolOutput> {
        let blank = [
            ("recipient_name", &self.recipient_name),
            ("recipient_tel", &self.recipient_tel),
            ("province", &self.province),
            ("ward", &self.ward),
            ("address", &self.address),
        ]
        .into_iter()
        .find(|(_, value)| value.trim().is_empty());
        let problem = if let Some((field, _)) = blank {
            format!("thiếu {field}")
        } else if !valid_code(&self.partner_id) {
            "partner_id chỉ gồm chữ, số, dấu chấm, gạch dưới, gạch ngang".to_string()
        } else if self.products.is_empty() {
            "cần ít nhất một dòng hàng trong products".to_string()
        } else if self
            .products
            .iter()
            .any(|p| p.name.trim().is_empty() || p.quantity == 0 || p.weight_grams == 0)
        {
            "mỗi dòng hàng cần tên, số lượng và cân nặng lớn hơn 0".to_string()
        } else if self.pick_shift.is_some_and(|shift| !matches!(shift, 1 | 2)) {
            "pick_shift là 1 (sáng) hoặc 2 (chiều)".to_string()
        } else if self
            .note
            .as_ref()
            .is_some_and(|note| note.chars().count() > 120)
        {
            "note tối đa 120 ký tự".to_string()
        } else {
            return Ok(());
        };
        Err(ToolOutput::err(format!("Chưa tạo đơn: {problem}.")))
    }
}

fn create_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "partner_id": { "type": "string", "description": "Mã đơn riêng của phòng khám, mỗi mã một kiện. Dùng mã người dùng đưa; giữ nguyên mã khi nói về cùng một kiện." },
            "order_id": { "type": "string", "format": "uuid", "description": "ID đơn trong CRM (UUID), nếu có." },
            "patient_id": { "type": "string", "format": "uuid", "description": "ID bệnh nhân trong CRM (UUID), nếu có." },
            "recipient_name": { "type": "string", "description": "Tên người nhận." },
            "recipient_tel": { "type": "string", "description": "Số điện thoại người nhận." },
            "province": { "type": "string", "description": "Tỉnh/thành phố." },
            "district": { "type": "string", "description": "Quận/huyện; bỏ trống nếu địa chỉ chỉ có hai cấp." },
            "ward": { "type": "string", "description": "Phường/xã." },
            "address": { "type": "string", "description": "Số nhà, đường." },
            "street": { "type": "string", "description": "Tên đường (tùy chọn)." },
            "hamlet": { "type": "string", "description": "Thôn, ấp, tổ (tùy chọn)." },
            "products": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Tên hàng." },
                        "quantity": { "type": "integer", "minimum": 1 },
                        "weight_grams": { "type": "integer", "minimum": 1, "description": "Cân nặng MỘT đơn vị, gam." },
                        "price_vnd": { "type": "integer", "minimum": 0, "description": "Giá MỘT đơn vị, đồng." },
                        "product_code": { "type": "string" }
                    },
                    "required": ["name", "quantity", "weight_grams"],
                    "additionalProperties": false
                }
            },
            "cod_vnd": { "type": "integer", "minimum": 0, "description": "Tiền thu hộ, đồng; 0 nếu khách đã trả." },
            "value_vnd": { "type": "integer", "minimum": 0, "description": "Giá trị hàng khai báo để tính bảo hiểm, đồng." },
            "shop_pays_fee": { "type": "boolean", "description": "true: phòng khám trả phí giao. false: GHTK thu phí của người nhận, ngoài cod_vnd." },
            "transport": { "type": "string", "enum": ["road", "fly"], "description": "Đường bộ (mặc định) hoặc đường bay." },
            "pick_option": { "type": "string", "enum": ["cod", "post"], "description": "cod: GHTK tới lấy (mặc định). post: mang ra bưu cục." },
            "pick_date": { "type": "string", "format": "date", "description": "Ngày lấy hàng YYYY-MM-DD." },
            "pick_shift": { "type": "integer", "enum": [1, 2], "description": "1 sáng, 2 chiều." },
            "note": { "type": "string", "maxLength": 120, "description": "Ghi chú cho shipper." }
        },
        "required": ["partner_id", "recipient_name", "recipient_tel", "province", "ward", "address", "products", "cod_vnd", "value_vnd", "shop_pays_fee"],
        "additionalProperties": false
    })
}

/// Loại đơn duy nhất được hỗ trợ: đơn thường.
#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize)]
enum RxKind {
    #[default]
    #[serde(rename = "c")]
    Ordinary,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RxDiagnosis {
    ma_chan_doan: String,
    ten_chan_doan: String,
    ket_luan: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RxDrug {
    ma_thuoc: String,
    biet_duoc: String,
    ten_thuoc: String,
    don_vi_tinh: String,
    so_luong: i64,
    cach_dung: String,
}

/// Tên trường theo cổng Đơn thuốc Quốc gia, trừ `patient_id` chỉ CRM dùng.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RxPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patient_id: Option<Uuid>,
    #[serde(default)]
    loai_don_thuoc: RxKind,
    ma_don_thuoc: String,
    ho_ten_benh_nhan: String,
    ngay_sinh_benh_nhan: String,
    gioi_tinh: u8,
    dia_chi: String,
    chan_doan: Vec<RxDiagnosis>,
    hinh_thuc_dieu_tri: i64,
    thong_tin_don_thuoc: Vec<RxDrug>,
    #[serde(default)]
    luu_y: String,
    #[serde(default)]
    loi_dan: String,
    ngay_gio_ke_don: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ngay_tai_kham: Option<u32>,
}

fn rx_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "patient_id": { "type": "string", "format": "uuid", "description": "ID bệnh nhân trong CRM (UUID), nếu có." },
            "loai_don_thuoc": { "type": "string", "enum": ["c"], "description": "c: đơn thường, loại duy nhất hỗ trợ." },
            "ma_don_thuoc": { "type": "string", "description": "Mã đơn thuốc; mỗi mã gửi một lần. Dùng mã người dùng đưa, không tự đặt." },
            "ho_ten_benh_nhan": { "type": "string" },
            "ngay_sinh_benh_nhan": { "type": "string", "description": "dd/mm/yyyy." },
            "gioi_tinh": { "type": "integer", "enum": [1, 2, 3], "description": "1 chưa có thông tin, 2 nam, 3 nữ." },
            "dia_chi": { "type": "string" },
            "chan_doan": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "ma_chan_doan": { "type": "string", "description": "Mã ICD-10." },
                        "ten_chan_doan": { "type": "string" },
                        "ket_luan": { "type": "string" }
                    },
                    "required": ["ma_chan_doan", "ten_chan_doan", "ket_luan"],
                    "additionalProperties": false
                }
            },
            "hinh_thuc_dieu_tri": { "type": "integer", "description": "Mã hình thức điều trị của cổng; chưa biết thì hỏi người dùng." },
            "thong_tin_don_thuoc": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "ma_thuoc": { "type": "string", "description": "Tối đa 20 ký tự." },
                        "biet_duoc": { "type": "string" },
                        "ten_thuoc": { "type": "string" },
                        "don_vi_tinh": { "type": "string" },
                        "so_luong": { "type": "integer", "minimum": 1, "description": "Số nguyên theo don_vi_tinh." },
                        "cach_dung": { "type": "string" }
                    },
                    "required": ["ma_thuoc", "biet_duoc", "ten_thuoc", "don_vi_tinh", "so_luong", "cach_dung"],
                    "additionalProperties": false
                }
            },
            "luu_y": { "type": "string" },
            "loi_dan": { "type": "string" },
            "ngay_gio_ke_don": { "type": "string", "description": "yyyy-mm-dd HH:MM:SS, giờ Việt Nam." },
            "ngay_tai_kham": { "type": "integer", "minimum": 0, "description": "Số ngày tới lần tái khám." }
        },
        "required": ["ma_don_thuoc", "ho_ten_benh_nhan", "ngay_sinh_benh_nhan", "gioi_tinh", "dia_chi", "chan_doan", "hinh_thuc_dieu_tri", "thong_tin_don_thuoc", "ngay_gio_ke_don"],
        "additionalProperties": false
    })
}
