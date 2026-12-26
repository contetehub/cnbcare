//! Phanh cho tin gửi đi (việc 1, kế hoạch 22/12/2026).
//!
//! - Trần theo người nhận mỗi ngày (ngày theo giờ Việt Nam), đếm theo cặp
//!   (tài khoản Zalo, mã người nhận), chung cho mọi nguồn (khóa Kết nối nhanh và agent).
//!   Kiểu "giữ chỗ rồi xác nhận" như `SendQuotaPermit`: xin phép trước khi gửi, gửi được mới
//!   tính, gửi lỗi hay bỏ ngang thì nhả chỗ.
//! - Sổ gửi: mỗi lần gửi (được, bị chặn, lỗi, thành nháp) một dòng. KHÔNG lưu nội dung tin,
//!   chỉ số ký tự. Giữ 30 ngày, tối đa `MAX_LEDGER_PER_DAY` dòng mỗi ngày.
//! - Nháp chờ duyệt cho agent: hết hạn sau 24 giờ; rời trạng thái `pending` thì xóa `text`
//!   và `args` khỏi kho, chỉ giữ siêu dữ liệu.
//!
//! Lưu trong kho ghi của plugin `web` (cùng kho với `qc:*` của `QuickConnectStore`), khóa tiền tố
//! `sg:`; không thêm bảng, không migration. Các tầng khác lấy `Arc<SendGuard>` qua
//! `QuickConnectStore::send_guard()`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use agent_proto::PluginStorage;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use chrono_tz::Asia::Ho_Chi_Minh;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::quick_connect::{vn_day_key, QuickConnectError};
use crate::web::users::sha256_hex;

/// Lỗi của phanh gửi dùng chung kiểu lỗi của Kết nối nhanh (`status` là mã HTTP: 404, 409, 422, 429, 500).
pub type SendGuardError = QuickConnectError;

const SG_CONFIG_KEY: &str = "sg:config";
const SG_COUNT_PREFIX: &str = "sg:cnt:";
const SG_LOG_PREFIX: &str = "sg:log:";
const SG_LOG_META_PREFIX: &str = "sg:logmeta:";
const SG_DRAFT_PREFIX: &str = "sg:draft:";

pub const DEFAULT_PER_PERSON_DAILY: u32 = 5;
pub const DEFAULT_PER_GROUP_DAILY: u32 = 20;
pub const MIN_DAILY_LIMIT: u32 = 1;
pub const MAX_DAILY_LIMIT: u32 = 500;
pub const LEDGER_RETENTION_DAYS: i64 = 30;
pub const MAX_LEDGER_PER_DAY: u32 = 1000;
pub const DRAFT_TTL_HOURS: i64 = 24;
pub const MAX_PENDING_DRAFTS: usize = 50;
pub const MAX_DRAFT_TEXT_CHARS: usize = 4000;
pub const MAX_DRAFT_ARGS_BYTES: usize = 32 * 1024;

/// Nháp kẹt ở `approving` quá lâu (tiến trình chết giữa lúc gửi) thì thành `failed`.
const APPROVING_STALE_MINUTES: i64 = 10;
const MAX_STORED_DRAFTS: usize = 500;
const STORAGE_PAGE: usize = 1000;
const PRUNE_MAX_ROUNDS: usize = 20;
const MAX_ID_CHARS: usize = 128;
const MAX_NAME_CHARS: usize = 120;
const MAX_ACTION_CHARS: usize = 80;
const MAX_REASON_CHARS: usize = 300;
const DEFAULT_ACCOUNT: &str = "default";

// ---------------------------------------------------------------------------
// Tiện ích
// ---------------------------------------------------------------------------

fn clean_text(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

fn clean_opt(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let v = clean_text(raw?, max_chars);
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn normalize_account(raw: &str) -> String {
    let v = clean_text(raw, MAX_ID_CHARS);
    if v.is_empty() {
        DEFAULT_ACCOUNT.to_string()
    } else {
        v
    }
}

/// Nháp / dòng sổ của kênh Pancake, TikTok (`connectors::social_tools`); còn lại là của Zalo.
pub(crate) fn is_social_action(action: &str) -> bool {
    action.trim().to_ascii_lowercase().starts_with("social.")
}

/// Tài khoản của kênh mạng xã hội đã có tên kênh ở đầu mã (`pancake:<mã>`).
pub(crate) fn account_label(action: &str) -> &'static str {
    if is_social_action(action) {
        "tài khoản"
    } else {
        "tài khoản Zalo"
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Mã sắp theo thời gian (13 chữ số mili giây + 12 hex), chỉ gồm ký tự hex nên qua được
/// `is_valid_qc_id`, và khóa lưu sắp theo `ORDER BY key` cũng là theo giờ tạo.
fn time_ordered_id(now: DateTime<Utc>) -> String {
    format!("{:013}{}", now.timestamp_millis().max(0), random_hex(6))
}

fn pair_hash(account_id: &str, recipient_id: &str) -> String {
    let full = sha256_hex(&format!("{account_id}\n{recipient_id}"));
    full.chars().take(32).collect()
}

fn cutoff_day(now: DateTime<Utc>) -> String {
    let today = now.with_timezone(&Ho_Chi_Minh).date_naive();
    (today - Duration::days(LEDGER_RETENTION_DAYS - 1))
        .format("%Y-%m-%d")
        .to_string()
}

/// Đếm ký tự của một tin (để ghi `text_chars`, không ghi nội dung).
pub fn count_chars(text: &str) -> u32 {
    u32::try_from(text.chars().count()).unwrap_or(u32::MAX)
}

/// Mã nháp hợp lệ: 1..=32 ký tự hex thường (cùng luật với `is_valid_qc_id`).
pub fn is_valid_draft_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// ---------------------------------------------------------------------------
// Kiểu công khai
// ---------------------------------------------------------------------------

/// Cấu hình phanh gửi. Dữ liệu cũ thiếu trường thì lấy mặc định (duyệt nháp: bật).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendGuardConfig {
    #[serde(default = "default_per_person")]
    pub per_person_daily: u32,
    #[serde(default = "default_per_group")]
    pub per_group_daily: u32,
    #[serde(default = "default_true")]
    pub agent_requires_approval: bool,
}

fn default_per_person() -> u32 {
    DEFAULT_PER_PERSON_DAILY
}

fn default_per_group() -> u32 {
    DEFAULT_PER_GROUP_DAILY
}

fn default_true() -> bool {
    true
}

impl Default for SendGuardConfig {
    fn default() -> Self {
        Self {
            per_person_daily: DEFAULT_PER_PERSON_DAILY,
            per_group_daily: DEFAULT_PER_GROUP_DAILY,
            agent_requires_approval: true,
        }
    }
}

impl SendGuardConfig {
    /// 422 nếu một trần nằm ngoài `MIN_DAILY_LIMIT..=MAX_DAILY_LIMIT`.
    pub fn validate(&self) -> Result<(), SendGuardError> {
        let range = MIN_DAILY_LIMIT..=MAX_DAILY_LIMIT;
        if !range.contains(&self.per_person_daily) {
            return Err(SendGuardError::bad_input(format!(
                "Trần tin mỗi ngày tới một người phải từ {MIN_DAILY_LIMIT} đến {MAX_DAILY_LIMIT}"
            )));
        }
        if !range.contains(&self.per_group_daily) {
            return Err(SendGuardError::bad_input(format!(
                "Trần tin mỗi ngày tới một nhóm phải từ {MIN_DAILY_LIMIT} đến {MAX_DAILY_LIMIT}"
            )));
        }
        Ok(())
    }

    /// Trần áp cho loại người nhận; `Unknown` áp trần của người.
    pub fn limit_for(&self, kind: RecipientKind) -> u32 {
        match kind {
            RecipientKind::Group => self.per_group_daily,
            RecipientKind::Person | RecipientKind::Unknown => self.per_person_daily,
        }
    }

    fn sanitized(self) -> Self {
        Self {
            per_person_daily: self.per_person_daily.clamp(MIN_DAILY_LIMIT, MAX_DAILY_LIMIT),
            per_group_daily: self.per_group_daily.clamp(MIN_DAILY_LIMIT, MAX_DAILY_LIMIT),
            agent_requires_approval: self.agent_requires_approval,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecipientKind {
    Person,
    Group,
    #[default]
    Unknown,
}

impl RecipientKind {
    /// "person"/"user"/"0" → Person; "group"/"1" → Group (mã `ThreadType` của Zalo: 0 người, 1 nhóm);
    /// còn lại → Unknown (áp trần của người).
    pub fn from_hint(raw: Option<&str>) -> Self {
        let v = raw.map(str::trim).unwrap_or_default();
        if v.eq_ignore_ascii_case("person") || v.eq_ignore_ascii_case("user") || v == "0" {
            Self::Person
        } else if v.eq_ignore_ascii_case("group") || v == "1" {
            Self::Group
        } else {
            Self::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Group => "group",
            Self::Unknown => "unknown",
        }
    }

    fn label_vi(self) -> &'static str {
        match self {
            Self::Person => "người này",
            Self::Group => "nhóm này",
            Self::Unknown => "người nhận này",
        }
    }
}

/// Người nhận của một lần gửi.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    pub id: String,
    pub kind: RecipientKind,
    #[serde(default)]
    pub name: Option<String>,
}

impl Recipient {
    pub fn new(id: impl Into<String>, kind: RecipientKind, name: Option<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendSource {
    /// Cửa Kết nối nhanh `/connect/v1/zalo/send`, `/connect/v1/zalo/call` (P1).
    Qc,
    /// Công cụ của agent `zalo_send_group_message`, `zalo_call_api` (P2), kể cả khi chủ duyệt nháp.
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendStatus {
    Sent,
    Refused,
    Failed,
    Drafted,
}

/// Mô tả một lần gửi (không có nội dung tin). Dùng để xin phép và ghi sổ.
#[derive(Debug, Clone)]
pub struct SendRequest {
    pub source: SendSource,
    /// Tên khóa Kết nối nhanh, hoặc tên nhân sự / "Điều hành".
    pub source_name: Option<String>,
    /// Tài khoản Zalo đã giải; rỗng thì tính là "default".
    pub account_id: String,
    pub action: String,
    pub recipient: Recipient,
    pub text_chars: u32,
}

/// Một dòng của sổ gửi (đúng hợp đồng HTTP `GET /quick-connect/send-guard/ledger`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendLogEntry {
    pub id: String,
    pub at: DateTime<Utc>,
    pub source: SendSource,
    #[serde(default)]
    pub source_name: Option<String>,
    pub account_id: String,
    pub action: String,
    pub recipient_id: String,
    pub recipient_kind: RecipientKind,
    #[serde(default)]
    pub recipient_name: Option<String>,
    pub status: SendStatus,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text_chars: u32,
}

/// Tổng theo người nhận trong một ngày; `limit` là trần theo cấu hình hiện tại.
#[derive(Debug, Clone, Serialize)]
pub struct RecipientTotal {
    pub account_id: String,
    pub recipient_id: String,
    pub recipient_name: Option<String>,
    pub recipient_kind: RecipientKind,
    pub sent: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerView {
    pub day: String,
    /// Mới nhất trước.
    pub entries: Vec<SendLogEntry>,
    /// Gửi nhiều nhất trước.
    pub totals: Vec<RecipientTotal>,
    /// Số dòng không ghi được vì đã chạm `MAX_LEDGER_PER_DAY`.
    pub dropped: u32,
}

/// Mức dùng hôm nay của một cặp (tài khoản, người nhận).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct UsageToday {
    pub sent: u32,
    pub in_flight: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DraftStatus {
    Pending,
    /// Chủ đã bấm Gửi, đang gửi (tạm thời; xong thì thành `sent` hoặc `failed`).
    Approving,
    Sent,
    Rejected,
    Expired,
    Failed,
}

impl DraftStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approving => "approving",
            Self::Sent => "sent",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Failed => "failed",
        }
    }

    /// "pending" | "approving" | "sent" | "rejected" | "expired" | "failed" (không phân biệt hoa thường).
    pub fn parse(raw: &str) -> Option<Self> {
        let v = raw.trim().to_ascii_lowercase();
        match v.as_str() {
            "pending" => Some(Self::Pending),
            "approving" => Some(Self::Approving),
            "sent" => Some(Self::Sent),
            "rejected" => Some(Self::Rejected),
            "expired" => Some(Self::Expired),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub fn is_final(self) -> bool {
        !matches!(self, Self::Pending | Self::Approving)
    }
}

/// Đầu vào tạo nháp từ công cụ của agent.
#[derive(Debug, Clone)]
pub struct NewDraft {
    pub session_id: Option<String>,
    pub source_name: Option<String>,
    pub account_id: String,
    pub action: String,
    /// Tham số gọi nguyên văn, dùng lại khi chủ bấm Gửi (tối đa `MAX_DRAFT_ARGS_BYTES` byte JSON).
    pub args: Value,
    pub recipient: Recipient,
    /// Câu chữ để chủ đọc (tối đa `MAX_DRAFT_TEXT_CHARS` ký tự).
    pub text: Option<String>,
    /// Số ký tự chữ của tin để ghi sổ, khi `text` là đoạn mô tả tổng hợp chứ không chỉ chữ của
    /// tin. `None` thì đếm trên `text` như cũ.
    pub text_chars: Option<u32>,
    pub attachments: u32,
}

/// Nháp như bảng điều khiển thấy (không có `args`). `text` chỉ còn khi `pending`.
#[derive(Debug, Clone, Serialize)]
pub struct DraftView {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    pub session_id: Option<String>,
    pub source_name: Option<String>,
    pub account_id: String,
    pub action: String,
    pub recipient_id: String,
    pub recipient_kind: RecipientKind,
    pub recipient_name: Option<String>,
    pub text: Option<String>,
    pub text_chars: u32,
    pub attachments: u32,
    pub status: DraftStatus,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredDraft {
    id: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    #[serde(default)]
    decided_at: Option<DateTime<Utc>>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    source_name: Option<String>,
    account_id: String,
    action: String,
    #[serde(default)]
    args: Option<Value>,
    recipient_id: String,
    #[serde(default)]
    recipient_kind: RecipientKind,
    #[serde(default)]
    recipient_name: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    text_chars: u32,
    #[serde(default)]
    attachments: u32,
    status: DraftStatus,
    #[serde(default)]
    reason: Option<String>,
}

impl StoredDraft {
    fn view(&self) -> DraftView {
        DraftView {
            id: self.id.clone(),
            created_at: self.created_at,
            expires_at: self.expires_at,
            decided_at: self.decided_at,
            session_id: self.session_id.clone(),
            source_name: self.source_name.clone(),
            account_id: self.account_id.clone(),
            action: self.action.clone(),
            recipient_id: self.recipient_id.clone(),
            recipient_kind: self.recipient_kind,
            recipient_name: self.recipient_name.clone(),
            text: if self.status == DraftStatus::Pending {
                self.text.clone()
            } else {
                None
            },
            text_chars: self.text_chars,
            attachments: self.attachments,
            status: self.status,
            reason: self.reason.clone(),
        }
    }

    /// Rời `pending`: xóa nội dung và tham số, chỉ giữ siêu dữ liệu.
    fn leave_pending(&mut self, status: DraftStatus, now: DateTime<Utc>, reason: Option<String>) {
        self.status = status;
        self.decided_at = Some(now);
        self.text = None;
        self.args = None;
        if reason.is_some() {
            self.reason = reason;
        }
    }

    fn request(&self, text_chars: u32) -> SendRequest {
        SendRequest {
            source: SendSource::Agent,
            source_name: self.source_name.clone(),
            account_id: self.account_id.clone(),
            action: self.action.clone(),
            recipient: Recipient::new(
                self.recipient_id.clone(),
                self.recipient_kind,
                self.recipient_name.clone(),
            ),
            text_chars,
        }
    }
}

/// Kết quả duyệt nháp: tham số gửi lại và giấy phép đã giữ chỗ trong trần.
/// Gửi xong gọi `permit.sent()` hoặc `permit.failed(..)`: nháp tự thành `sent` / `failed`.
pub struct ApprovedDraft {
    pub draft: DraftView,
    pub args: Value,
    pub permit: SendPermit,
}

/// Kết quả xác nhận một lần gửi: dòng sổ vừa ghi và nháp (nếu giấy phép đến từ nháp).
#[derive(Debug, Clone, Serialize)]
pub struct SendOutcome {
    pub entry: SendLogEntry,
    pub draft: Option<DraftView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCounter {
    account_id: String,
    recipient_id: String,
    #[serde(default)]
    recipient_kind: RecipientKind,
    #[serde(default)]
    recipient_name: Option<String>,
    sent: u32,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LogMeta {
    #[serde(default)]
    count: u32,
    #[serde(default)]
    dropped: u32,
}

// ---------------------------------------------------------------------------
// Giấy phép gửi (giữ chỗ rồi xác nhận)
// ---------------------------------------------------------------------------

/// Một chỗ đã giữ trong trần của cặp (tài khoản, người nhận). Bỏ ngang (drop) thì nhả chỗ,
/// không ghi sổ; gọi `sent()` hoặc `failed()` để kết thúc và ghi sổ.
pub struct SendPermit {
    guard: Arc<SendGuard>,
    request: SendRequest,
    flight_key: String,
    draft_id: Option<String>,
    done: bool,
}

impl SendPermit {
    pub fn request(&self) -> &SendRequest {
        &self.request
    }

    pub fn draft_id(&self) -> Option<&str> {
        self.draft_id.as_deref()
    }

    /// Gửi thành công: tính vào trần hôm nay, ghi sổ `sent`, nháp (nếu có) thành `sent`.
    /// Không trả lỗi vì tin đã đi; lỗi kho chỉ ghi `tracing::warn`.
    pub async fn sent(mut self) -> SendOutcome {
        self.done = true;
        self.guard.release_in_flight(&self.flight_key);
        self.guard
            .finish(&self.request, self.draft_id.as_deref(), SendStatus::Sent, None)
            .await
    }

    /// Gửi lỗi: nhả chỗ (không tính), ghi sổ `failed` kèm lý do, nháp (nếu có) thành `failed`.
    pub async fn failed(mut self, reason: &str) -> SendOutcome {
        self.done = true;
        self.guard.release_in_flight(&self.flight_key);
        self.guard
            .finish(
                &self.request,
                self.draft_id.as_deref(),
                SendStatus::Failed,
                clean_opt(Some(reason), MAX_REASON_CHARS),
            )
            .await
    }
}

impl Drop for SendPermit {
    fn drop(&mut self) {
        if !self.done {
            self.guard.release_in_flight(&self.flight_key);
        }
    }
}

// ---------------------------------------------------------------------------
// SendGuard
// ---------------------------------------------------------------------------

/// Lõi phanh gửi. Một bản cho cả tiến trình, nằm trong `QuickConnectStore`.
pub struct SendGuard {
    storage: Arc<dyn PluginStorage>,
    op_lock: Mutex<()>,
    in_flight: StdMutex<HashMap<String, u32>>,
    last_prune_day: StdMutex<Option<String>>,
}

impl SendGuard {
    pub fn new(storage: Arc<dyn PluginStorage>) -> Self {
        Self {
            storage,
            op_lock: Mutex::new(()),
            in_flight: StdMutex::new(HashMap::new()),
            last_prune_day: StdMutex::new(None),
        }
    }

    // ----- cấu hình -----

    async fn load_config(&self) -> Result<SendGuardConfig, SendGuardError> {
        let raw = self
            .storage
            .get(SG_CONFIG_KEY)
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi đọc cấu hình phanh gửi: {e}")))?;
        Ok(raw
            .and_then(|v| serde_json::from_value::<SendGuardConfig>(v).ok())
            .unwrap_or_default()
            .sanitized())
    }

    /// Cấu hình hiện tại (thiếu thì mặc định 5 / 20 / duyệt nháp bật).
    pub async fn config(&self) -> Result<SendGuardConfig, SendGuardError> {
        self.load_config().await
    }

    /// Lưu cấu hình; 422 nếu ngoài biên. Trả lại giá trị đã lưu.
    pub async fn set_config(
        &self,
        cfg: SendGuardConfig,
    ) -> Result<SendGuardConfig, SendGuardError> {
        cfg.validate()?;
        let _guard = self.op_lock.lock().await;
        let val = serde_json::to_value(cfg)
            .map_err(|e| SendGuardError::internal(format!("Lỗi mã hóa cấu hình phanh gửi: {e}")))?;
        self.storage
            .put(SG_CONFIG_KEY, &val)
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi lưu cấu hình phanh gửi: {e}")))?;
        Ok(cfg)
    }

    // ----- trần theo người nhận -----

    fn counter_key(day: &str, hash: &str) -> String {
        format!("{SG_COUNT_PREFIX}{day}:{hash}")
    }

    async fn load_counter(&self, day: &str, hash: &str) -> Option<StoredCounter> {
        let val = self
            .storage
            .get(&Self::counter_key(day, hash))
            .await
            .ok()
            .flatten()?;
        serde_json::from_value(val).ok()
    }

    fn in_flight_of(&self, key: &str) -> u32 {
        let map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        map.get(key).copied().unwrap_or(0)
    }

    fn release_in_flight(&self, key: &str) {
        let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = map.get_mut(key) {
            if *count <= 1 {
                map.remove(key);
            } else {
                *count -= 1;
            }
        }
    }

    fn normalized(req: &SendRequest) -> SendRequest {
        SendRequest {
            source: req.source,
            source_name: clean_opt(req.source_name.as_deref(), MAX_NAME_CHARS),
            account_id: normalize_account(&req.account_id),
            action: clean_text(&req.action, MAX_ACTION_CHARS),
            recipient: Recipient {
                id: clean_text(&req.recipient.id, MAX_ID_CHARS),
                kind: req.recipient.kind,
                name: clean_opt(req.recipient.name.as_deref(), MAX_NAME_CHARS),
            },
            text_chars: req.text_chars,
        }
    }

    /// Giữ một chỗ trong trần, gọi khi đã giữ `op_lock`. Vượt trần → `Err((sent, in_flight, limit))`.
    async fn try_hold_locked(
        &self,
        req: &SendRequest,
        cfg: &SendGuardConfig,
        now: DateTime<Utc>,
    ) -> Result<String, (u32, u32, u32)> {
        let day = vn_day_key(now);
        let hash = pair_hash(&req.account_id, &req.recipient.id);
        let flight_key = format!("{day}:{hash}");
        let sent = self.load_counter(&day, &hash).await.map(|c| c.sent).unwrap_or(0);
        let limit = cfg.limit_for(req.recipient.kind);
        let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let flying = map.get(&flight_key).copied().unwrap_or(0);
        if sent.saturating_add(flying) >= limit {
            return Err((sent, flying, limit));
        }
        *map.entry(flight_key.clone()).or_insert(0) += 1;
        Ok(flight_key)
    }

    fn over_limit_message(req: &SendRequest, sent: u32, flying: u32, limit: u32) -> String {
        let who = req
            .recipient
            .name
            .as_deref()
            .map(|n| format!("{} ({})", req.recipient.kind.label_vi(), n))
            .unwrap_or_else(|| format!("{} (mã {})", req.recipient.kind.label_vi(), req.recipient.id));
        let flying_note = if flying > 0 {
            format!(", {flying} tin đang gửi dở")
        } else {
            String::new()
        };
        format!(
            "Đã chạm trần gửi tin: hôm nay đã gửi {sent} tin tới {who} qua {} {}{flying_note}; trần là {limit} tin/ngày. Tin này chưa được gửi, thử lại vào ngày mai hoặc nhờ chủ nâng trần.",
            account_label(&req.action),
            req.account_id
        )
    }

    /// Xin phép gửi một tin. Được thì trả giấy phép đã giữ chỗ; vượt trần thì ghi sổ `refused`
    /// và trả 429 kèm câu tiếng Việt (đã gửi bao nhiêu, trần bao nhiêu).
    /// Lần gọi lặp do khóa chống trùng phải được tầng trên chặn TRƯỚC khi gọi hàm này.
    pub async fn reserve(self: &Arc<Self>, req: SendRequest) -> Result<SendPermit, SendGuardError> {
        let req = Self::normalized(&req);
        if req.recipient.id.is_empty() {
            return Err(SendGuardError::bad_input("Thiếu mã người nhận"));
        }
        let cfg = self.load_config().await?;
        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        match self.try_hold_locked(&req, &cfg, now).await {
            Ok(flight_key) => Ok(SendPermit {
                guard: Arc::clone(self),
                request: req,
                flight_key,
                draft_id: None,
                done: false,
            }),
            Err((sent, flying, limit)) => {
                let msg = Self::over_limit_message(&req, sent, flying, limit);
                self.append_log_locked(&req, SendStatus::Refused, Some(msg.clone()), now)
                    .await;
                Err(SendGuardError::rate_limited(msg))
            }
        }
    }

    /// Mức dùng hôm nay của một cặp (tài khoản, người nhận), để hiển thị hoặc báo trước.
    pub async fn usage_today(
        &self,
        account_id: &str,
        recipient_id: &str,
        kind: RecipientKind,
    ) -> Result<UsageToday, SendGuardError> {
        let cfg = self.load_config().await?;
        let account = normalize_account(account_id);
        let recipient = clean_text(recipient_id, MAX_ID_CHARS);
        let day = vn_day_key(Utc::now());
        let hash = pair_hash(&account, &recipient);
        let sent = self.load_counter(&day, &hash).await.map(|c| c.sent).unwrap_or(0);
        Ok(UsageToday {
            sent,
            in_flight: self.in_flight_of(&format!("{day}:{hash}")),
            limit: cfg.limit_for(kind),
        })
    }

    async fn commit_count_locked(&self, req: &SendRequest, now: DateTime<Utc>) {
        let day = vn_day_key(now);
        let hash = pair_hash(&req.account_id, &req.recipient.id);
        let mut counter = self.load_counter(&day, &hash).await.unwrap_or(StoredCounter {
            account_id: req.account_id.clone(),
            recipient_id: req.recipient.id.clone(),
            recipient_kind: req.recipient.kind,
            recipient_name: None,
            sent: 0,
            updated_at: now,
        });
        counter.sent = counter.sent.saturating_add(1);
        counter.updated_at = now;
        if req.recipient.kind != RecipientKind::Unknown {
            counter.recipient_kind = req.recipient.kind;
        }
        if req.recipient.name.is_some() {
            counter.recipient_name = req.recipient.name.clone();
        }
        let saved = match serde_json::to_value(&counter) {
            Ok(val) => self.storage.put(&Self::counter_key(&day, &hash), &val).await,
            Err(e) => Err(e.into()),
        };
        if let Err(e) = saved {
            tracing::warn!(error = %e, "send_guard: không lưu được bộ đếm tin gửi");
        }
    }

    async fn finish(
        &self,
        req: &SendRequest,
        draft_id: Option<&str>,
        status: SendStatus,
        reason: Option<String>,
    ) -> SendOutcome {
        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        if status == SendStatus::Sent {
            self.commit_count_locked(req, now).await;
        }
        let entry = self.append_log_locked(req, status, reason.clone(), now).await;
        let draft = match draft_id {
            Some(id) => {
                let target = if status == SendStatus::Sent {
                    DraftStatus::Sent
                } else {
                    DraftStatus::Failed
                };
                self.finalize_draft_locked(id, target, reason, now).await
            }
            None => None,
        };
        SendOutcome { entry, draft }
    }

    // ----- sổ gửi -----

    /// Ghi một dòng sổ cho các lần từ chối hay lỗi do tầng trên tự quyết (ví dụ khóa không có
    /// quyền gửi, đang tạm dừng). Không bao giờ truyền nội dung tin vào `reason`.
    pub async fn record(
        &self,
        req: &SendRequest,
        status: SendStatus,
        reason: Option<&str>,
    ) -> SendLogEntry {
        let req = Self::normalized(req);
        let _guard = self.op_lock.lock().await;
        self.append_log_locked(&req, status, clean_opt(reason, MAX_REASON_CHARS), Utc::now())
            .await
    }

    async fn append_log_locked(
        &self,
        req: &SendRequest,
        status: SendStatus,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> SendLogEntry {
        let id = time_ordered_id(now);
        let entry = SendLogEntry {
            id: id.clone(),
            at: now,
            source: req.source,
            source_name: req.source_name.clone(),
            account_id: req.account_id.clone(),
            action: req.action.clone(),
            recipient_id: req.recipient.id.clone(),
            recipient_kind: req.recipient.kind,
            recipient_name: req.recipient.name.clone(),
            status,
            reason: reason.map(|r| clean_text(&r, MAX_REASON_CHARS)),
            text_chars: req.text_chars,
        };
        self.prune_if_new_day(now).await;

        let day = vn_day_key(now);
        let meta_key = format!("{SG_LOG_META_PREFIX}{day}");
        let mut meta: LogMeta = self
            .storage
            .get(&meta_key)
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        if meta.count >= MAX_LEDGER_PER_DAY {
            meta.dropped = meta.dropped.saturating_add(1);
        } else {
            let key = format!("{SG_LOG_PREFIX}{day}:{id}");
            let written = match serde_json::to_value(&entry) {
                Ok(val) => self.storage.put(&key, &val).await,
                Err(e) => Err(e.into()),
            };
            match written {
                Ok(()) => meta.count = meta.count.saturating_add(1),
                Err(e) => {
                    tracing::warn!(error = %e, "send_guard: không ghi được dòng sổ gửi");
                    return entry;
                }
            }
        }
        if let Ok(val) = serde_json::to_value(&meta) {
            if let Err(e) = self.storage.put(&meta_key, &val).await {
                tracing::warn!(error = %e, "send_guard: không lưu được đếm dòng sổ gửi");
            }
        }
        entry
    }

    /// Mỗi ngày (giờ Việt Nam) dọn một lần: dòng sổ, đếm dòng và bộ đếm cũ hơn 30 ngày.
    async fn prune_if_new_day(&self, now: DateTime<Utc>) {
        let today = vn_day_key(now);
        {
            let mut last = self.last_prune_day.lock().unwrap_or_else(|e| e.into_inner());
            if last.as_deref() == Some(today.as_str()) {
                return;
            }
            *last = Some(today);
        }
        let cutoff = cutoff_day(now);
        for prefix in [SG_LOG_PREFIX, SG_LOG_META_PREFIX, SG_COUNT_PREFIX] {
            self.prune_prefix(prefix, &cutoff).await;
        }
    }

    /// Khóa sắp tăng dần nên ngày cũ đứng đầu; gặp khóa chưa cũ thì dừng.
    async fn prune_prefix(&self, prefix: &str, cutoff: &str) {
        for _ in 0..PRUNE_MAX_ROUNDS {
            let Ok(rows) = self.storage.list(prefix, STORAGE_PAGE).await else {
                return;
            };
            let page_len = rows.len();
            let mut reached_fresh = false;
            let mut deleted = 0usize;
            for (key, _) in rows {
                let day: String = key[prefix.len()..].chars().take(10).collect();
                if day.as_str() >= cutoff {
                    reached_fresh = true;
                    break;
                }
                if self.storage.delete(&key).await.is_ok() {
                    deleted += 1;
                }
            }
            if reached_fresh || deleted == 0 || page_len < STORAGE_PAGE {
                return;
            }
        }
    }

    /// Sổ của một ngày (mặc định hôm nay, giờ Việt Nam), mới nhất trước, tối đa `limit`
    /// (1..=1000) dòng, kèm tổng theo người nhận. 422 nếu `day` không phải `YYYY-MM-DD`.
    pub async fn read_ledger(
        &self,
        day: Option<&str>,
        limit: usize,
    ) -> Result<LedgerView, SendGuardError> {
        let day = match day.map(str::trim).filter(|d| !d.is_empty()) {
            Some(d) => {
                let parsed = NaiveDate::parse_from_str(d, "%Y-%m-%d")
                    .map_err(|_| SendGuardError::bad_input("Ngày phải có dạng YYYY-MM-DD"))?;
                parsed.format("%Y-%m-%d").to_string()
            }
            None => vn_day_key(Utc::now()),
        };
        let cfg = self.load_config().await?;
        let limit = limit.clamp(1, STORAGE_PAGE);

        let rows = self
            .storage
            .list(&format!("{SG_LOG_PREFIX}{day}:"), STORAGE_PAGE)
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi đọc sổ gửi: {e}")))?;
        let mut entries: Vec<SendLogEntry> = rows
            .into_iter()
            .filter_map(|(_, v)| serde_json::from_value(v).ok())
            .collect();
        entries.sort_by(|a, b| b.at.cmp(&a.at));
        entries.truncate(limit);

        let counters = self
            .storage
            .list(&format!("{SG_COUNT_PREFIX}{day}:"), STORAGE_PAGE)
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi đọc bộ đếm gửi: {e}")))?;
        let mut totals: Vec<RecipientTotal> = counters
            .into_iter()
            .filter_map(|(_, v)| serde_json::from_value::<StoredCounter>(v).ok())
            .map(|c| RecipientTotal {
                limit: cfg.limit_for(c.recipient_kind),
                account_id: c.account_id,
                recipient_id: c.recipient_id,
                recipient_name: c.recipient_name,
                recipient_kind: c.recipient_kind,
                sent: c.sent,
            })
            .collect();
        totals.sort_by(|a, b| b.sent.cmp(&a.sent));

        let dropped = self
            .storage
            .get(&format!("{SG_LOG_META_PREFIX}{day}"))
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value::<LogMeta>(v).ok())
            .map(|m| m.dropped)
            .unwrap_or(0);

        Ok(LedgerView {
            day,
            entries,
            totals,
            dropped,
        })
    }

    // ----- nháp chờ duyệt -----

    fn draft_key(id: &str) -> String {
        format!("{SG_DRAFT_PREFIX}{id}")
    }

    async fn save_draft(&self, d: &StoredDraft) -> Result<(), SendGuardError> {
        let val = serde_json::to_value(d)
            .map_err(|e| SendGuardError::internal(format!("Lỗi mã hóa nháp: {e}")))?;
        self.storage
            .put(&Self::draft_key(&d.id), &val)
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi lưu nháp: {e}")))
    }

    async fn load_draft(&self, id: &str) -> Result<Option<StoredDraft>, SendGuardError> {
        if !is_valid_draft_id(id) {
            return Ok(None);
        }
        let raw = self
            .storage
            .get(&Self::draft_key(id))
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi đọc nháp: {e}")))?;
        Ok(raw.and_then(|v| serde_json::from_value(v).ok()))
    }

    /// Cập nhật trạng thái theo giờ (pending quá hạn → expired; approving kẹt → failed),
    /// dọn nháp đã xử lý cũ hơn 30 ngày hoặc vượt `MAX_STORED_DRAFTS`. Trả về các nháp còn lại
    /// theo thứ tự tạo (cũ trước). Gọi khi đã giữ `op_lock`.
    async fn sweep_drafts_locked(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<StoredDraft>, SendGuardError> {
        let rows = self
            .storage
            .list(SG_DRAFT_PREFIX, STORAGE_PAGE)
            .await
            .map_err(|e| SendGuardError::internal(format!("Lỗi đọc danh sách nháp: {e}")))?;
        let mut drafts: Vec<StoredDraft> = Vec::with_capacity(rows.len());
        for (key, val) in rows {
            let Ok(mut d) = serde_json::from_value::<StoredDraft>(val) else {
                let _ = self.storage.delete(&key).await;
                continue;
            };
            let changed = match d.status {
                DraftStatus::Pending if d.expires_at <= now => {
                    d.leave_pending(DraftStatus::Expired, now, Some("Quá 24 giờ chưa duyệt".into()));
                    true
                }
                DraftStatus::Approving
                    if d.decided_at.is_none_or(|t| now - t >= Duration::minutes(APPROVING_STALE_MINUTES)) =>
                {
                    d.leave_pending(
                        DraftStatus::Failed,
                        now,
                        Some("Duyệt bị gián đoạn, không rõ đã gửi hay chưa; xem sổ gửi".into()),
                    );
                    true
                }
                _ => false,
            };
            if changed {
                if let Err(e) = self.save_draft(&d).await {
                    tracing::warn!(error = %e.message, "send_guard: không cập nhật được nháp hết hạn");
                }
            }
            drafts.push(d);
        }

        let retention = now - Duration::days(LEDGER_RETENTION_DAYS);
        let mut kept: Vec<StoredDraft> = Vec::with_capacity(drafts.len());
        for d in drafts {
            let old_final = d.status.is_final() && d.decided_at.unwrap_or(d.created_at) < retention;
            if old_final {
                let _ = self.storage.delete(&Self::draft_key(&d.id)).await;
            } else {
                kept.push(d);
            }
        }
        let mut excess = kept.len().saturating_sub(MAX_STORED_DRAFTS);
        if excess > 0 {
            let mut remaining = Vec::with_capacity(kept.len());
            for d in kept {
                if excess > 0 && d.status.is_final() {
                    let _ = self.storage.delete(&Self::draft_key(&d.id)).await;
                    excess -= 1;
                } else {
                    remaining.push(d);
                }
            }
            kept = remaining;
        }
        Ok(kept)
    }

    /// Tạo nháp chờ duyệt và ghi sổ `drafted`. 422 nếu thiếu người nhận / hàm hoặc `args` quá lớn;
    /// 429 nếu đã có `MAX_PENDING_DRAFTS` nháp đang chờ.
    pub async fn create_draft(&self, input: NewDraft) -> Result<DraftView, SendGuardError> {
        let action = clean_text(&input.action, MAX_ACTION_CHARS);
        let recipient_id = clean_text(&input.recipient.id, MAX_ID_CHARS);
        if action.is_empty() {
            return Err(SendGuardError::bad_input("Thiếu tên hàm gửi của nháp"));
        }
        if recipient_id.is_empty() {
            return Err(SendGuardError::bad_input("Thiếu mã người nhận của nháp"));
        }
        let args_bytes = serde_json::to_string(&input.args).map(|s| s.len()).unwrap_or(usize::MAX);
        if args_bytes > MAX_DRAFT_ARGS_BYTES {
            return Err(SendGuardError::bad_input(format!(
                "Tham số của nháp quá lớn (tối đa {} KB)",
                MAX_DRAFT_ARGS_BYTES / 1024
            )));
        }
        if input.args.is_null() {
            return Err(SendGuardError::bad_input("Nháp phải có tham số gửi"));
        }
        let text = input
            .text
            .as_deref()
            .map(|t| t.trim().chars().take(MAX_DRAFT_TEXT_CHARS).collect::<String>())
            .filter(|t| !t.is_empty());
        let text_chars = input
            .text_chars
            .unwrap_or_else(|| input.text.as_deref().map(count_chars).unwrap_or(0));

        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        let existing = self.sweep_drafts_locked(now).await?;
        let pending = existing
            .iter()
            .filter(|d| d.status == DraftStatus::Pending)
            .count();
        if pending >= MAX_PENDING_DRAFTS {
            return Err(SendGuardError::rate_limited(format!(
                "Đã có {pending} nháp đang chờ chủ duyệt (trần {MAX_PENDING_DRAFTS}); chờ chủ xử lý bớt rồi tạo tiếp."
            )));
        }

        let draft = StoredDraft {
            id: time_ordered_id(now),
            created_at: now,
            expires_at: now + Duration::hours(DRAFT_TTL_HOURS),
            decided_at: None,
            session_id: clean_opt(input.session_id.as_deref(), 200),
            source_name: clean_opt(input.source_name.as_deref(), MAX_NAME_CHARS),
            account_id: normalize_account(&input.account_id),
            action,
            args: Some(input.args),
            recipient_id,
            recipient_kind: input.recipient.kind,
            recipient_name: clean_opt(input.recipient.name.as_deref(), MAX_NAME_CHARS),
            text,
            text_chars,
            attachments: input.attachments,
            status: DraftStatus::Pending,
            reason: None,
        };
        self.save_draft(&draft).await?;
        let req = draft.request(text_chars);
        self.append_log_locked(
            &req,
            SendStatus::Drafted,
            Some(format!("Nháp {} chờ chủ duyệt", draft.id)),
            now,
        )
        .await;
        Ok(draft.view())
    }

    /// Danh sách nháp (mới nhất trước), lọc theo trạng thái nếu có; `limit` 1..=500.
    pub async fn list_drafts(
        &self,
        status: Option<DraftStatus>,
        limit: usize,
    ) -> Result<Vec<DraftView>, SendGuardError> {
        let _guard = self.op_lock.lock().await;
        let drafts = self.sweep_drafts_locked(Utc::now()).await?;
        Ok(drafts
            .iter()
            .rev()
            .filter(|d| status.is_none_or(|s| d.status == s))
            .take(limit.clamp(1, MAX_STORED_DRAFTS))
            .map(StoredDraft::view)
            .collect())
    }

    /// Một nháp theo mã (đã cập nhật hết hạn), `None` nếu không có.
    pub async fn get_draft(&self, id: &str) -> Result<Option<DraftView>, SendGuardError> {
        let _guard = self.op_lock.lock().await;
        let Some(mut d) = self.load_draft(id).await? else {
            return Ok(None);
        };
        let now = Utc::now();
        if d.status == DraftStatus::Pending && d.expires_at <= now {
            d.leave_pending(DraftStatus::Expired, now, Some("Quá 24 giờ chưa duyệt".into()));
            self.save_draft(&d).await?;
        }
        Ok(Some(d.view()))
    }

    /// Hàm và tham số của một nháp còn chờ duyệt, để tầng trên kiểm trước khi duyệt. `None` nếu
    /// không có, không còn chờ hoặc đã quá hạn; không đổi trạng thái nháp.
    pub(crate) async fn pending_call(
        &self,
        id: &str,
    ) -> Result<Option<(String, Value)>, SendGuardError> {
        let _guard = self.op_lock.lock().await;
        let draft = self.load_draft(id).await?;
        Ok(draft
            .filter(|d| d.status == DraftStatus::Pending && d.expires_at > Utc::now())
            .and_then(|d| Some((d.action, d.args?))))
    }

    /// Chủ bấm Gửi. Nguyên tử dưới một khóa: nháp phải còn `pending` và chưa hết hạn (không thì
    /// 409), phải còn chỗ trong trần (không thì 429, nháp vẫn `pending`, sổ ghi `refused`).
    /// Được thì nháp thành `approving`, `text`/`args` bị xóa khỏi kho và trả ra cho tầng trên gửi.
    /// 404 nếu không có nháp.
    pub async fn approve_draft(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<ApprovedDraft, SendGuardError> {
        let cfg = self.load_config().await?;
        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        let Some(mut d) = self.load_draft(id).await? else {
            return Err(SendGuardError::not_found("Không tìm thấy nháp"));
        };
        if d.status == DraftStatus::Pending && d.expires_at <= now {
            d.leave_pending(DraftStatus::Expired, now, Some("Quá 24 giờ chưa duyệt".into()));
            self.save_draft(&d).await?;
            return Err(SendGuardError::conflict("Nháp đã hết hạn (quá 24 giờ), không gửi được nữa"));
        }
        if d.status != DraftStatus::Pending {
            return Err(SendGuardError::conflict(format!(
                "Nháp không còn chờ duyệt (trạng thái: {})",
                d.status.as_str()
            )));
        }
        let Some(args) = d.args.clone() else {
            d.leave_pending(DraftStatus::Failed, now, Some("Nháp mất tham số gửi".into()));
            self.save_draft(&d).await?;
            return Err(SendGuardError::conflict("Nháp mất tham số gửi, không gửi được"));
        };

        let req = Self::normalized(&d.request(d.text_chars));
        let flight_key = match self.try_hold_locked(&req, &cfg, now).await {
            Ok(k) => k,
            Err((sent, flying, limit)) => {
                let msg = Self::over_limit_message(&req, sent, flying, limit);
                self.append_log_locked(&req, SendStatus::Refused, Some(msg.clone()), now)
                    .await;
                return Err(SendGuardError::rate_limited(msg));
            }
        };
        // Giấy phép tạo trước khi ghi để lỗi lưu (return sớm) vẫn nhả chỗ qua Drop.
        let permit = SendPermit {
            guard: Arc::clone(self),
            request: req,
            flight_key,
            draft_id: Some(d.id.clone()),
            done: false,
        };
        d.leave_pending(DraftStatus::Approving, now, None);
        self.save_draft(&d).await?;
        Ok(ApprovedDraft {
            draft: d.view(),
            args,
            permit,
        })
    }

    /// Chủ bấm Hủy: `pending` → `rejected`, xóa `text`/`args`. 404 nếu không có, 409 nếu không còn chờ.
    pub async fn reject_draft(&self, id: &str) -> Result<DraftView, SendGuardError> {
        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        let Some(mut d) = self.load_draft(id).await? else {
            return Err(SendGuardError::not_found("Không tìm thấy nháp"));
        };
        if d.status == DraftStatus::Pending && d.expires_at <= now {
            d.leave_pending(DraftStatus::Expired, now, Some("Quá 24 giờ chưa duyệt".into()));
            self.save_draft(&d).await?;
            return Err(SendGuardError::conflict("Nháp đã hết hạn"));
        }
        if d.status != DraftStatus::Pending {
            return Err(SendGuardError::conflict(format!(
                "Nháp không còn chờ duyệt (trạng thái: {})",
                d.status.as_str()
            )));
        }
        d.leave_pending(DraftStatus::Rejected, now, Some("Chủ hủy".into()));
        self.save_draft(&d).await?;
        Ok(d.view())
    }

    async fn finalize_draft_locked(
        &self,
        id: &str,
        status: DraftStatus,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Option<DraftView> {
        let mut d = match self.load_draft(id).await {
            Ok(Some(d)) => d,
            _ => return None,
        };
        if d.status == DraftStatus::Approving || d.status == DraftStatus::Pending {
            d.leave_pending(status, now, reason);
            if let Err(e) = self.save_draft(&d).await {
                tracing::warn!(error = %e.message, "send_guard: không chốt được trạng thái nháp");
            }
        }
        Some(d.view())
    }
}

// ---------------------------------------------------------------------------
// Câu lệnh duyệt/hủy nháp của chủ trên Zalo và tin báo nháp (việc 2, 22/12/2026)
// ---------------------------------------------------------------------------

/// Câu lệnh của chủ trong cuộc chat `ops-*`: mã nháp đã hạ về chữ thường, đã qua
/// `is_valid_draft_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftCommand {
    Approve(String),
    Reject(String),
}

/// Các cách viết (đã `to_lowercase`) của "duyệt": không dấu, dựng sẵn, và các dạng tổ hợp
/// (crate không có thư viện chuẩn hóa Unicode nên liệt kê sẵn).
const APPROVE_WORDS: &[&str] = &[
    "duyet",
    "duy\u{1EC7}t",        // ệ dựng sẵn
    "duy\u{00EA}\u{0323}t", // ê + dấu nặng
    "duy\u{1EB9}\u{0302}t", // ẹ + dấu mũ
    "duye\u{0323}\u{0302}t", // e + dấu nặng + dấu mũ (NFD)
    "duye\u{0302}\u{0323}t", // e + dấu mũ + dấu nặng
];

/// Các cách viết (đã `to_lowercase`) của "hủy", gồm cả kiểu bỏ dấu cũ "huỷ".
const REJECT_WORDS: &[&str] = &[
    "huy",
    "h\u{1EE7}y",   // ủ dựng sẵn
    "hu\u{0309}y",  // u + dấu hỏi
    "hu\u{1EF7}",   // ỷ dựng sẵn (huỷ)
    "huy\u{0309}",  // y + dấu hỏi (huỷ)
];

/// Đọc cả tin (đã cắt khoảng trắng hai đầu) thành câu lệnh `duyệt <mã>` / `hủy <mã>`.
/// Không phân biệt hoa thường; nhận có dấu (dựng sẵn hoặc tổ hợp) lẫn không dấu. Giữa từ lệnh
/// và mã có ít nhất một khoảng trắng; trước mã được có một dấu `#`. Mã hạ về chữ thường (mã
/// nháp do `time_ordered_id` sinh chỉ gồm số và hex thường) rồi phải qua `is_valid_draft_id`.
/// Có thêm bất cứ chữ nào khác thì `None`: tin đó là câu chat thường.
pub fn parse_draft_command(text: &str) -> Option<DraftCommand> {
    let t = text.trim();
    let split = t.find(char::is_whitespace)?;
    let (word, rest) = t.split_at(split);
    let code = rest.trim_start();
    if code.is_empty() || code.contains(char::is_whitespace) {
        return None;
    }
    let code = code.strip_prefix('#').unwrap_or(code).to_ascii_lowercase();
    if !is_valid_draft_id(&code) {
        return None;
    }
    let word = word.to_lowercase();
    if APPROVE_WORDS.contains(&word.as_str()) {
        Some(DraftCommand::Approve(code))
    } else if REJECT_WORDS.contains(&word.as_str()) {
        Some(DraftCommand::Reject(code))
    } else {
        None
    }
}

const NOTICE_TEXT_MAX_CHARS: usize = 500;

/// Tin do mã soạn báo chủ có nháp mới. Không dòng nào mở đầu bằng từ lệnh, để tin này không
/// bao giờ bị đọc ngược thành câu lệnh.
pub fn draft_notice_text(d: &DraftView) -> String {
    let kind = match d.recipient_kind {
        RecipientKind::Person => "người",
        RecipientKind::Group => "nhóm",
        RecipientKind::Unknown => "chưa rõ loại",
    };
    let recipient = match d.recipient_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => format!("{name} (mã {}, {kind})", d.recipient_id),
        None => format!("mã {} ({kind})", d.recipient_id),
    };
    let content = match d.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if t.chars().count() > NOTICE_TEXT_MAX_CHARS => {
            let cut: String = t.chars().take(NOTICE_TEXT_MAX_CHARS).collect();
            format!("{cut}…")
        }
        Some(t) => t.to_string(),
        None => format!("(không hiển thị chữ, {} ký tự)", d.text_chars),
    };
    let expires = d.expires_at.with_timezone(&Ho_Chi_Minh);
    let mut out = format!(
        "Có nháp chờ duyệt, mã {id}.\nThao tác: {action}\nNgười nhận: {recipient}\n{account_label}: {account}\nNội dung: {content}\n",
        id = d.id,
        action = d.action,
        account_label = if is_social_action(&d.action) { "Tài khoản" } else { "Tài khoản Zalo" },
        account = d.account_id,
    );
    if d.attachments > 0 {
        out.push_str(&format!("Tệp đính kèm: {}\n", d.attachments));
    }
    out.push_str(&format!(
        "Hết hạn: {} ngày {} (giờ Việt Nam)\nĐể gửi, nhắn: duyệt {id}\nĐể bỏ, nhắn: hủy {id}",
        expires.format("%H:%M"),
        expires.format("%d/%m/%Y"),
        id = d.id,
    ));
    out
}
