//! Zero-Trust Quick Connect store: one-time pairing tickets (`CNB-...`) with offline QR SVG,
//! scoped channel credentials (`cnb_ch_<id>_<secret>`), per-channel rate/quota enforcement,
//! 24-hour idempotency deduplication, emergency global pause, and bounded security audit log.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration as StdDuration, Instant};

use agent_proto::{PluginContext, Principal, ServiceHub};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Asia::Ho_Chi_Minh;
use qrcode::render::svg;
use qrcode::QrCode;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use tokio::sync::Mutex;

use crate::connectors::ConnectorsState;
use crate::send_guard::SendGuard;
use crate::web::users::{ct_eq, sha256_hex};

pub const QUICK_CONNECT_SERVICE: &str = "cnb.quick_connect";
pub const CONNECTORS_STATE_SERVICE: &str = "cnb.connectors_state";
pub const CHANNEL_TOKEN_PREFIX: &str = "cnb_ch_";
pub const QC_CHANNEL_PREFIX: &str = "qc-";
pub const QC_SUBJECT_PREFIX: &str = "qconnect:";

const QC_CONFIG_KEY: &str = "qc:config";
const QC_TICKET_PREFIX: &str = "qc:ticket:";
const QC_CHANNEL_PREFIX_STORAGE: &str = "qc:channel:";
const QC_EVENTS_KEY: &str = "qc:events";
const QC_IDEM_PREFIX: &str = "qc:idem:";

const MAX_EVENTS: usize = 100;
const MAX_STORAGE_LIST: usize = 1000;
const IDEM_TTL_HOURS: i64 = 24;
const CLAIM_IP_LIMIT: usize = 5;
const CLAIM_GLOBAL_LIMIT: usize = 25;
const CLAIM_WINDOW_S: f64 = 300.0;
const MINUTE_WINDOW_S: u64 = 60;
const LAST_USED_TOUCH_S: i64 = 15;

pub const DEFAULT_TICKET_TTL_SECONDS: i64 = 300;
pub const MIN_TICKET_TTL_SECONDS: i64 = 60;
pub const MAX_TICKET_TTL_SECONDS: i64 = 900;

pub const DEFAULT_CHANNEL_TTL_HOURS: u32 = 720;
pub const MIN_CHANNEL_TTL_HOURS: u32 = 1;
pub const MAX_CHANNEL_TTL_HOURS: u32 = 8760;

pub const DEFAULT_RATE_PER_MINUTE: u32 = 15;
pub const MIN_RATE_PER_MINUTE: u32 = 1;
pub const MAX_RATE_PER_MINUTE: u32 = 60;

pub const DEFAULT_DAILY_QUOTA: u32 = 100;
pub const MIN_DAILY_QUOTA: u32 = 1;
pub const MAX_DAILY_QUOTA: u32 = 2000;

/// 32-character unambiguous alphabet (omits O/0/I/1) giving 5 bits per char (80 bits for 16 chars).
const TICKET_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Looks up a typed `Arc<T>` service from [`ServiceHub`], supporting both direct `Arc<T>`
/// registration and wrapped `Arc<Arc<T>>` registration (matching `ServiceHub::embeddings`).
pub(crate) fn lookup_service<T: Send + Sync + 'static>(
    services: &ServiceHub,
    name: &str,
) -> Option<Arc<T>> {
    let raw = services.get_raw(name)?;
    if let Some(wrapped) = raw.downcast_ref::<Arc<T>>() {
        return Some(Arc::clone(wrapped));
    }
    raw.downcast::<T>().ok()
}

/// Returns `true` if `text` (ignoring leading whitespace / BOM / zero-width space) starts
/// case-insensitively with `"@all"`, preventing `@All` tag-all bypasses via message body.
pub(crate) fn text_triggers_tag_all(text: &str) -> bool {
    let trimmed = text.trim_start_matches(|c: char| {
        c.is_whitespace() || c == '\u{FEFF}' || c == '\u{200B}'
    });
    trimmed
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"@all"))
}

pub(crate) fn vn_day_key(now: DateTime<Utc>) -> String {
    now.with_timezone(&Ho_Chi_Minh)
        .format("%Y-%m-%d")
        .to_string()
}

fn random_hex_id() -> String {
    let mut bytes = [0u8; 6];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn generate_ticket_code() -> String {
    let mut raw = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut raw);
    let chars: Vec<char> = raw
        .iter()
        .map(|b| TICKET_ALPHABET[(b & 0x1F) as usize] as char)
        .collect();
    format!(
        "CNB-{}-{}-{}-{}",
        chars[0..4].iter().collect::<String>(),
        chars[4..8].iter().collect::<String>(),
        chars[8..12].iter().collect::<String>(),
        chars[12..16].iter().collect::<String>(),
    )
}

fn percent_encode_query_value(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for &b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0F;
            out.push(char::from(if hi < 10 { b'0' + hi } else { b'A' + hi - 10 }));
            out.push(char::from(if lo < 10 { b'0' + lo } else { b'A' + lo - 10 }));
        }
    }
    out
}

fn build_pair_uri(base_url: Option<&str>, code: &str) -> String {
    let Some(raw) = base_url.map(str::trim).filter(|s| !s.is_empty() && s.len() <= 500) else {
        return code.to_string();
    };
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return code.to_string();
    };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return code.to_string();
    }
    let normalized = parsed.as_str().trim_end_matches('/');
    let encoded_url = percent_encode_query_value(normalized);
    format!("cnbpair://pair?url={encoded_url}&code={code}")
}

fn render_qr_svg(data: &str) -> anyhow::Result<String> {
    let qr = QrCode::new(data.as_bytes())?;
    let image = qr
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .build();
    Ok(image)
}

/// Normalizes a pairing code or `cnbpair://pair?url=...&code=CNB-...` (query or `#` fragment)
/// into uppercase canonical `"CNB" + 16 alphabet chars`, or `None` if syntactically invalid.
pub fn normalize_ticket_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }

    let extracted = extract_code_candidate(trimmed);
    let stripped: String = extracted
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();

    let payload = if let Some(rest) = stripped.strip_prefix("CNB") {
        rest
    } else {
        stripped.as_str()
    };

    if payload.len() != 16 {
        return None;
    }
    if !payload
        .as_bytes()
        .iter()
        .all(|b| TICKET_ALPHABET.contains(b))
    {
        return None;
    }
    Some(format!("CNB{payload}"))
}

fn extract_code_candidate(trimmed: &str) -> String {
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        for (k, v) in parsed.query_pairs() {
            if k.eq_ignore_ascii_case("code") && !v.trim().is_empty() {
                return v.into_owned();
            }
        }
        if let Some(frag) = parsed.fragment() {
            if let Some(from_frag) = extract_from_fragment(frag) {
                return from_frag;
            }
        }
    }

    if let Some((_, frag)) = trimmed.split_once('#') {
        if let Some(from_frag) = extract_from_fragment(frag) {
            return from_frag;
        }
    }

    if let Some((_, query)) = trimmed.split_once('?') {
        if let Ok(fake) = reqwest::Url::parse(&format!("http://pair.local/?{query}")) {
            for (k, v) in fake.query_pairs() {
                if k.eq_ignore_ascii_case("code") && !v.trim().is_empty() {
                    return v.into_owned();
                }
            }
        }
    }

    trimmed.to_string()
}

fn extract_from_fragment(frag: &str) -> Option<String> {
    let f = frag.trim().trim_start_matches('?');
    if f.is_empty() {
        return None;
    }
    if f.contains('=') {
        if let Ok(fake) = reqwest::Url::parse(&format!("http://pair.local/?{f}")) {
            for (k, v) in fake.query_pairs() {
                if k.eq_ignore_ascii_case("code") && !v.trim().is_empty() {
                    return Some(v.into_owned());
                }
            }
        }
    }
    Some(f.to_string())
}

fn parse_channel_token(token: &str) -> Option<(&str, &str)> {
    let rest = token.strip_prefix(CHANNEL_TOKEN_PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    if id.len() != 12
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || secret.is_empty()
        || secret.len() > 128
    {
        return None;
    }
    Some((id, secret))
}

fn sanitize_allowed_groups(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() || trimmed.len() > 128 {
            continue;
        }
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
            if out.len() >= 200 {
                break;
            }
        }
    }
    out
}

fn sanitize_short_text(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect();
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

struct WindowLimiter {
    limit: usize,
    window: StdDuration,
    events: StdMutex<HashMap<String, VecDeque<Instant>>>,
}

impl WindowLimiter {
    fn new(limit: usize, window_s: f64) -> Self {
        Self {
            limit,
            window: StdDuration::from_secs_f64(window_s),
            events: StdMutex::new(HashMap::new()),
        }
    }

    fn blocked(&self, key: &str, now: Instant) -> bool {
        let mut map = self.events.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = map.get_mut(key) else {
            return false;
        };
        while let Some(&front) = queue.front() {
            if now.saturating_duration_since(front) >= self.window {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.is_empty() {
            map.remove(key);
            return false;
        }
        queue.len() >= self.limit
    }

    fn count(&self, key: &str, now: Instant) {
        let mut map = self.events.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_string()).or_default().push_back(now);
    }
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct QuickConnectError {
    pub status: u16,
    pub message: String,
}

impl QuickConnectError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn bad_input(message: impl Into<String>) -> Self {
        Self::new(422, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(403, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(409, message)
    }

    pub fn gone(message: impl Into<String>) -> Self {
        Self::new(410, message)
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(429, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    ZaloOnly,
    ChatOnly,
    ChatAndZalo,
}

impl ChannelMode {
    pub fn allows_zalo(self) -> bool {
        matches!(self, Self::ZaloOnly | Self::ChatAndZalo)
    }

    pub fn allows_chat(self) -> bool {
        matches!(self, Self::ChatOnly | Self::ChatAndZalo)
    }
}

/// Loại của một hàm Zalo theo danh mục connector: đọc / sửa / gửi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZaloActionKind {
    Read,
    Write,
    Send,
}

impl ZaloActionKind {
    /// "read"→Read, "write"→Write, "send"→Send (trim, không phân biệt hoa thường);
    /// None/rỗng/giá trị lạ → Send (chặt nhất).
    pub fn from_catalog(raw: Option<&str>) -> Self {
        let v = raw.map(str::trim).unwrap_or_default();
        if v.eq_ignore_ascii_case("read") {
            Self::Read
        } else if v.eq_ignore_ascii_case("write") {
            Self::Write
        } else {
            Self::Send
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Send => "send",
        }
    }

    pub fn label_vi(self) -> &'static str {
        match self {
            Self::Read => "đọc",
            Self::Write => "sửa",
            Self::Send => "gửi",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct QcConfig {
    #[serde(default)]
    global_paused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredTicket {
    id: String,
    name: String,
    code_sha256: String,
    mode: ChannelMode,
    all_report_groups: bool,
    allowed_group_ids: Vec<String>,
    allow_tag_all: bool,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    channel_ttl_hours: u32,
    rate_per_minute: u32,
    daily_quota: u32,
    claimed_at: Option<DateTime<Utc>>,
    cancelled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredChannel {
    id: String,
    name: String,
    key_preview: String,
    secret_sha256: String,
    mode: ChannelMode,
    all_report_groups: bool,
    allowed_group_ids: Vec<String>,
    allow_tag_all: bool,
    /// Dữ liệu cũ thiếu trường = false = chỉ đọc.
    #[serde(default)]
    allow_write: bool,
    #[serde(default)]
    allow_send: bool,
    rate_per_minute: u32,
    daily_quota: u32,
    day_key: String,
    daily_sends: u32,
    total_sends: u64,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    last_ip: Option<String>,
}

impl StoredChannel {
    fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }

    fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }

    fn is_active(&self, now: DateTime<Utc>) -> bool {
        !self.is_revoked() && !self.is_expired(now)
    }

    fn effective_daily_sends(&self, now: DateTime<Utc>) -> u32 {
        if self.day_key == vn_day_key(now) {
            self.daily_sends
        } else {
            0
        }
    }

    fn daily_remaining(&self, now: DateTime<Utc>) -> u32 {
        self.daily_quota
            .saturating_sub(self.effective_daily_sends(now))
    }

    fn status_label(&self, now: DateTime<Utc>) -> &'static str {
        if self.is_revoked() {
            "revoked"
        } else if self.is_expired(now) {
            "expired"
        } else {
            "active"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityEvent {
    #[serde(default)]
    pub id: String,
    pub at: DateTime<Utc>,
    pub kind: String,
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub ip: Option<String>,
    #[serde(default)]
    pub detail: String,
}

impl SecurityEvent {
    fn build(
        at: DateTime<Utc>,
        kind: &str,
        channel_id: Option<String>,
        ticket_id: Option<String>,
        name: Option<String>,
        ip: Option<String>,
        detail: Option<String>,
    ) -> Self {
        let label = name.clone().unwrap_or_default();
        Self {
            id: random_hex_id(),
            at,
            kind: kind.to_string(),
            channel_id,
            ticket_id,
            name,
            label,
            ip,
            detail: detail.unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredEvents {
    #[serde(default)]
    items: Vec<SecurityEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredIdempotency {
    at: DateTime<Utc>,
    response: Value,
}

#[derive(Debug, Clone)]
pub struct CreateTicketInput {
    pub name: String,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub ticket_ttl_seconds: Option<i64>,
    pub channel_ttl_hours: Option<u32>,
    pub rate_per_minute: Option<u32>,
    pub daily_quota: Option<u32>,
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatedTicketView {
    pub id: String,
    pub name: String,
    pub code: String,
    pub pair_uri: String,
    pub qr_svg: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub channel_ttl_hours: u32,
    pub rate_per_minute: u32,
    pub daily_quota: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TicketSummaryView {
    pub id: String,
    pub name: String,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub channel_ttl_hours: u32,
    pub rate_per_minute: u32,
    pub daily_quota: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelSummaryView {
    pub id: String,
    pub name: String,
    pub key_preview: String,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub allow_write: bool,
    pub allow_send: bool,
    pub rate_per_minute: u32,
    pub daily_quota: u32,
    pub daily_sends: u32,
    pub daily_remaining: u32,
    pub total_sends: u64,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub last_ip: Option<String>,
    pub status: &'static str,
}

#[derive(Debug, Clone)]
pub struct QuickConnectStateSnapshot {
    pub global_paused: bool,
    pub tickets: Vec<TicketSummaryView>,
    pub channels: Vec<ChannelSummaryView>,
    pub events: Vec<SecurityEvent>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectEndpoints {
    pub info: &'static str,
    pub groups: &'static str,
    pub messages: &'static str,
    pub send: &'static str,
    pub chat: &'static str,
    pub capabilities: &'static str,
    pub call: &'static str,
}

impl ConnectEndpoints {
    pub fn standard() -> Self {
        Self {
            info: "/connect/v1/info",
            groups: "/connect/v1/zalo/groups",
            messages: "/connect/v1/zalo/messages",
            send: "/connect/v1/zalo/send",
            chat: "/connect/v1/chat",
            capabilities: "/connect/v1/zalo/capabilities",
            call: "/connect/v1/zalo/call",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimedChannelResponse {
    pub channel_id: String,
    pub name: String,
    pub api_key: String,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub rate_per_minute: u32,
    pub daily_quota: u32,
    pub expires_at: Option<DateTime<Utc>>,
    pub endpoints: ConnectEndpoints,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelInfoResponse {
    pub channel_id: String,
    pub name: String,
    pub assistant_name: &'static str,
    pub paused: bool,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub allow_write: bool,
    pub allow_send: bool,
    pub allowed_kinds: Vec<ZaloActionKind>,
    pub rate_per_minute: u32,
    pub daily_quota: u32,
    pub daily_remaining: u32,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Live security policy snapshot for an authenticated Quick Connect channel.
#[derive(Debug, Clone)]
pub struct QuickConnectPolicy {
    pub channel_id: String,
    pub name: String,
    pub global_paused: bool,
    pub active: bool,
    pub mode: ChannelMode,
    pub all_report_groups: bool,
    pub allowed_group_ids: Vec<String>,
    pub allow_tag_all: bool,
    pub allow_write: bool,
    pub allow_send: bool,
    pub rate_per_minute: u32,
    pub daily_quota: u32,
    pub expires_at: Option<DateTime<Utc>>,
}

impl QuickConnectPolicy {
    /// Đọc luôn được; sửa/gửi chỉ khi khóa được bật riêng.
    pub fn allows_kind(&self, kind: ZaloActionKind) -> bool {
        match kind {
            ZaloActionKind::Read => true,
            ZaloActionKind::Write => self.allow_write,
            ZaloActionKind::Send => self.allow_send,
        }
    }

    /// Luôn có Read đứng đầu.
    pub fn allowed_kinds(&self) -> Vec<ZaloActionKind> {
        [ZaloActionKind::Read, ZaloActionKind::Write, ZaloActionKind::Send]
            .into_iter()
            .filter(|k| self.allows_kind(*k))
            .collect()
    }

    pub fn can_use_zalo(&self) -> bool {
        !self.global_paused && self.active && self.mode.allows_zalo()
    }

    pub fn is_group_allowed(&self, thread_id: &str) -> bool {
        self.all_report_groups || self.allowed_group_ids.iter().any(|g| g == thread_id)
    }
}

/// RAII quota permit reserving one in-flight send slot for a Quick Connect channel.
pub struct SendQuotaPermit {
    store: Arc<QuickConnectStore>,
    channel_id: String,
    committed: bool,
}

impl SendQuotaPermit {
    pub async fn commit(mut self, ip: Option<&str>) -> Result<(), QuickConnectError> {
        self.committed = true;
        self.store.release_in_flight(&self.channel_id);
        self.store.commit_send_usage(&self.channel_id, ip).await
    }
}

impl Drop for SendQuotaPermit {
    fn drop(&mut self) {
        if !self.committed {
            self.store.release_in_flight(&self.channel_id);
        }
    }
}

/// Persistent Zero-Trust store backing Quick Connect admin APIs, external hooks,
/// `WebAuthenticator`, and Zalo tool/hook security enforcement.
pub struct QuickConnectStore {
    ctx: PluginContext,
    op_lock: Mutex<()>,
    claim_ip_limiter: WindowLimiter,
    claim_global_limiter: WindowLimiter,
    channel_rate_windows: StdMutex<HashMap<String, VecDeque<Instant>>>,
    channel_in_flight: StdMutex<HashMap<String, u32>>,
    send_guard: Arc<SendGuard>,
}

impl QuickConnectStore {
    pub fn new(ctx: PluginContext) -> Self {
        let send_guard = Arc::new(SendGuard::new(ctx.storage.clone()));
        Self {
            ctx,
            send_guard,
            op_lock: Mutex::new(()),
            claim_ip_limiter: WindowLimiter::new(CLAIM_IP_LIMIT, CLAIM_WINDOW_S),
            claim_global_limiter: WindowLimiter::new(CLAIM_GLOBAL_LIMIT, CLAIM_WINDOW_S),
            channel_rate_windows: StdMutex::new(HashMap::new()),
            channel_in_flight: StdMutex::new(HashMap::new()),
        }
    }

    /// Phanh cho tin gửi đi (trần theo người nhận, sổ gửi, nháp chờ duyệt), dùng chung kho ghi `web`.
    pub fn send_guard(&self) -> Arc<SendGuard> {
        Arc::clone(&self.send_guard)
    }

    pub fn connectors_state(&self) -> Option<Arc<ConnectorsState>> {
        lookup_service::<ConnectorsState>(&self.ctx.services, CONNECTORS_STATE_SERVICE)
    }

    async fn load_config(&self) -> Result<QcConfig, QuickConnectError> {
        let Some(val) = self
            .ctx
            .storage
            .get(QC_CONFIG_KEY)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi đọc cấu hình Quick Connect: {e}")))?
        else {
            return Ok(QcConfig::default());
        };
        Ok(serde_json::from_value(val).unwrap_or_default())
    }

    async fn load_channel(&self, channel_id: &str) -> Result<Option<StoredChannel>, QuickConnectError> {
        let key = format!("{QC_CHANNEL_PREFIX_STORAGE}{channel_id}");
        let Some(val) = self
            .ctx
            .storage
            .get(&key)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi đọc kênh Quick Connect: {e}")))?
        else {
            return Ok(None);
        };
        match serde_json::from_value::<StoredChannel>(val) {
            Ok(ch) => Ok(Some(ch)),
            Err(_) => Ok(None),
        }
    }

    async fn save_channel(&self, ch: &StoredChannel) -> Result<(), QuickConnectError> {
        let key = format!("{QC_CHANNEL_PREFIX_STORAGE}{}", ch.id);
        let val = serde_json::to_value(ch)
            .map_err(|e| QuickConnectError::internal(format!("Lỗi mã hóa kênh: {e}")))?;
        self.ctx
            .storage
            .put(&key, &val)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi lưu kênh: {e}")))
    }

    async fn load_events_unlocked(&self) -> Vec<SecurityEvent> {
        let Ok(Some(val)) = self.ctx.storage.get(QC_EVENTS_KEY).await else {
            return Vec::new();
        };
        serde_json::from_value::<StoredEvents>(val)
            .map(|e| e.items)
            .unwrap_or_default()
    }

    async fn append_event_locked(&self, event: SecurityEvent) {
        let mut items = self.load_events_unlocked().await;
        items.insert(0, event);
        if items.len() > MAX_EVENTS {
            items.truncate(MAX_EVENTS);
        }
        if let Ok(val) = serde_json::to_value(StoredEvents { items }) {
            let _ = self.ctx.storage.put(QC_EVENTS_KEY, &val).await;
        }
    }

    /// Appends a bounded audit log entry (never pass raw secrets or sensitive message text).
    pub async fn record_event(
        &self,
        kind: &str,
        channel_id: Option<&str>,
        ticket_id: Option<&str>,
        name: Option<&str>,
        ip: Option<&str>,
        detail: Option<&str>,
    ) {
        let _guard = self.op_lock.lock().await;
        self.append_event_locked(SecurityEvent::build(
            Utc::now(),
            kind,
            channel_id.map(str::to_string),
            ticket_id.map(str::to_string),
            name.map(str::to_string),
            ip.map(str::to_string),
            sanitize_short_text(detail, 200),
        ))
        .await;
    }

    pub async fn set_global_paused(&self, paused: bool) -> Result<bool, QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let cfg = QcConfig {
            global_paused: paused,
        };
        let val = serde_json::to_value(&cfg)
            .map_err(|e| QuickConnectError::internal(format!("Lỗi lưu cấu hình: {e}")))?;
        self.ctx
            .storage
            .put(QC_CONFIG_KEY, &val)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi lưu cấu hình: {e}")))?;

        self.append_event_locked(SecurityEvent::build(
            Utc::now(),
            "pause_changed",
            None,
            None,
            None,
            None,
            Some(if paused { "paused" } else { "resumed" }.to_string()),
        ))
        .await;
        Ok(paused)
    }

    pub async fn state_snapshot(&self) -> Result<QuickConnectStateSnapshot, QuickConnectError> {
        let now = Utc::now();
        let cfg = self.load_config().await?;

        let ticket_rows = self
            .ctx
            .storage
            .list(QC_TICKET_PREFIX, MAX_STORAGE_LIST)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi đọc danh sách vé: {e}")))?;

        let mut tickets = Vec::new();
        for (_, val) in ticket_rows {
            if let Ok(t) = serde_json::from_value::<StoredTicket>(val) {
                if t.claimed_at.is_none() && t.cancelled_at.is_none() && t.expires_at > now {
                    tickets.push(TicketSummaryView {
                        id: t.id,
                        name: t.name,
                        mode: t.mode,
                        all_report_groups: t.all_report_groups,
                        allowed_group_ids: t.allowed_group_ids,
                        allow_tag_all: t.allow_tag_all,
                        created_at: t.created_at,
                        expires_at: t.expires_at,
                        channel_ttl_hours: t.channel_ttl_hours,
                        rate_per_minute: t.rate_per_minute,
                        daily_quota: t.daily_quota,
                    });
                }
            }
        }
        tickets.sort_by(|a, b| b.created_at.cmp(&a.created_at));

        let channel_rows = self
            .ctx
            .storage
            .list(QC_CHANNEL_PREFIX_STORAGE, MAX_STORAGE_LIST)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi đọc danh sách kênh: {e}")))?;

        let mut channels = Vec::new();
        for (_, val) in channel_rows {
            if let Ok(ch) = serde_json::from_value::<StoredChannel>(val) {
                let daily_sends = ch.effective_daily_sends(now);
                let daily_remaining = ch.daily_remaining(now);
                let status = ch.status_label(now);
                channels.push(ChannelSummaryView {
                    id: ch.id,
                    name: ch.name,
                    key_preview: ch.key_preview,
                    mode: ch.mode,
                    all_report_groups: ch.all_report_groups,
                    allowed_group_ids: ch.allowed_group_ids,
                    allow_tag_all: ch.allow_tag_all,
                    allow_write: ch.allow_write,
                    allow_send: ch.allow_send,
                    rate_per_minute: ch.rate_per_minute,
                    daily_quota: ch.daily_quota,
                    daily_sends,
                    daily_remaining,
                    total_sends: ch.total_sends,
                    created_at: ch.created_at,
                    expires_at: ch.expires_at,
                    revoked_at: ch.revoked_at,
                    last_used_at: ch.last_used_at,
                    last_ip: ch.last_ip,
                    status,
                });
            }
        }
        channels.sort_by(|a, b| b.created_at.cmp(&a.created_at));

        let events = self.load_events_unlocked().await;

        Ok(QuickConnectStateSnapshot {
            global_paused: cfg.global_paused,
            tickets,
            channels,
            events,
        })
    }

    pub async fn create_ticket(
        &self,
        input: CreateTicketInput,
    ) -> Result<CreatedTicketView, QuickConnectError> {
        let name = input.name.trim().to_string();
        let name_len = name.chars().count();
        if !(1..=80).contains(&name_len) {
            return Err(QuickConnectError::bad_input(
                "Tên kết nối phải từ 1 đến 80 ký tự",
            ));
        }

        let ticket_ttl_seconds = input
            .ticket_ttl_seconds
            .unwrap_or(DEFAULT_TICKET_TTL_SECONDS)
            .clamp(MIN_TICKET_TTL_SECONDS, MAX_TICKET_TTL_SECONDS);
        let channel_ttl_hours = match input.channel_ttl_hours {
            Some(0) => 0,
            Some(h) => h.clamp(MIN_CHANNEL_TTL_HOURS, MAX_CHANNEL_TTL_HOURS),
            None => DEFAULT_CHANNEL_TTL_HOURS,
        };
        let rate_per_minute = input
            .rate_per_minute
            .unwrap_or(DEFAULT_RATE_PER_MINUTE)
            .clamp(MIN_RATE_PER_MINUTE, MAX_RATE_PER_MINUTE);
        let daily_quota = input
            .daily_quota
            .unwrap_or(DEFAULT_DAILY_QUOTA)
            .clamp(MIN_DAILY_QUOTA, MAX_DAILY_QUOTA);
        let allowed_group_ids = sanitize_allowed_groups(&input.allowed_group_ids);

        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        let expires_at = now + Duration::seconds(ticket_ttl_seconds);
        let id = random_hex_id();
        let code = generate_ticket_code();
        let canonical = normalize_ticket_code(&code)
            .ok_or_else(|| QuickConnectError::internal("Không thể chuẩn hóa mã ghép nối"))?;
        let code_sha256 = sha256_hex(&canonical);
        let pair_uri = build_pair_uri(input.base_url.as_deref(), &code);
        let qr_svg = render_qr_svg(&pair_uri)
            .map_err(|e| QuickConnectError::internal(format!("Không thể tạo mã QR: {e}")))?;

        let stored = StoredTicket {
            id: id.clone(),
            name: name.clone(),
            code_sha256,
            mode: input.mode,
            all_report_groups: input.all_report_groups,
            allowed_group_ids: allowed_group_ids.clone(),
            allow_tag_all: input.allow_tag_all,
            created_at: now,
            expires_at,
            channel_ttl_hours,
            rate_per_minute,
            daily_quota,
            claimed_at: None,
            cancelled_at: None,
        };
        let key = format!("{QC_TICKET_PREFIX}{id}");
        let val = serde_json::to_value(&stored)
            .map_err(|e| QuickConnectError::internal(format!("Lỗi mã hóa vé: {e}")))?;
        self.ctx
            .storage
            .put(&key, &val)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi lưu vé ghép nối: {e}")))?;

        self.append_event_locked(SecurityEvent::build(
            now,
            "ticket_created",
            None,
            Some(id.clone()),
            Some(name.clone()),
            None,
            None,
        ))
        .await;

        Ok(CreatedTicketView {
            id,
            name,
            code,
            pair_uri,
            qr_svg,
            created_at: now,
            expires_at,
            mode: input.mode,
            all_report_groups: input.all_report_groups,
            allowed_group_ids,
            allow_tag_all: input.allow_tag_all,
            channel_ttl_hours,
            rate_per_minute,
            daily_quota,
        })
    }

    pub async fn cancel_ticket(&self, ticket_id: &str) -> Result<bool, QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let key = format!("{QC_TICKET_PREFIX}{ticket_id}");
        let Some(val) = self
            .ctx
            .storage
            .get(&key)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi đọc vé: {e}")))?
        else {
            return Ok(false);
        };
        let mut ticket: StoredTicket = serde_json::from_value(val)
            .map_err(|e| QuickConnectError::internal(format!("Dữ liệu vé hỏng: {e}")))?;
        if ticket.cancelled_at.is_none() {
            let now = Utc::now();
            ticket.cancelled_at = Some(now);
            let updated = serde_json::to_value(&ticket)
                .map_err(|e| QuickConnectError::internal(format!("Lỗi mã hóa vé: {e}")))?;
            self.ctx
                .storage
                .put(&key, &updated)
                .await
                .map_err(|e| QuickConnectError::internal(format!("Lỗi cập nhật vé: {e}")))?;
            self.append_event_locked(SecurityEvent::build(
                now,
                "ticket_cancelled",
                None,
                Some(ticket.id),
                Some(ticket.name),
                None,
                None,
            ))
            .await;
        }
        Ok(true)
    }

    pub async fn revoke_channel(&self, channel_id: &str) -> Result<bool, QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let Some(mut ch) = self.load_channel(channel_id).await? else {
            return Ok(false);
        };
        if ch.revoked_at.is_none() {
            let now = Utc::now();
            ch.revoked_at = Some(now);
            self.save_channel(&ch).await?;
            self.append_event_locked(SecurityEvent::build(
                now,
                "channel_revoked",
                Some(ch.id),
                None,
                Some(ch.name),
                None,
                None,
            ))
            .await;
        }
        Ok(true)
    }

    pub async fn delete_channel(&self, channel_id: &str) -> Result<bool, QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let Some(ch) = self.load_channel(channel_id).await? else {
            return Ok(false);
        };
        let now = Utc::now();
        if ch.is_active(now) {
            return Err(QuickConnectError::conflict(
                "Kênh đang hoạt động — hãy thu hồi trước khi xóa lịch sử",
            ));
        }

        let key = format!("{QC_CHANNEL_PREFIX_STORAGE}{channel_id}");
        self.ctx
            .storage
            .delete(&key)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi xóa kênh: {e}")))?;

        let idem_prefix = format!("{QC_IDEM_PREFIX}{channel_id}:");
        if let Ok(idem_rows) = self.ctx.storage.list(&idem_prefix, MAX_STORAGE_LIST).await {
            for (idem_key, _) in idem_rows {
                let _ = self.ctx.storage.delete(&idem_key).await;
            }
        }

        self.channel_rate_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(channel_id);
        self.channel_in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(channel_id);

        self.append_event_locked(SecurityEvent::build(
            now,
            "channel_deleted",
            Some(ch.id),
            None,
            Some(ch.name),
            None,
            None,
        ))
        .await;
        Ok(true)
    }

    /// Bật/tắt sửa và gửi cho một khóa; ghi sự kiện "channel_kinds_changed".
    /// 404 nếu không có kênh, 410 nếu đã thu hồi.
    pub async fn set_channel_kinds(
        &self,
        channel_id: &str,
        allow_write: bool,
        allow_send: bool,
    ) -> Result<ChannelSummaryView, QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let Some(mut ch) = self.load_channel(channel_id).await? else {
            return Err(QuickConnectError::not_found("Không tìm thấy kênh Quick Connect"));
        };
        if ch.is_revoked() {
            return Err(QuickConnectError::gone("Kênh Quick Connect đã bị thu hồi"));
        }
        ch.allow_write = allow_write;
        ch.allow_send = allow_send;
        self.save_channel(&ch).await?;

        let now = Utc::now();
        let on_off = |b: bool| if b { "on" } else { "off" };
        self.append_event_locked(SecurityEvent::build(
            now,
            "channel_kinds_changed",
            Some(ch.id.clone()),
            None,
            Some(ch.name.clone()),
            None,
            Some(format!("write={} send={}", on_off(allow_write), on_off(allow_send))),
        ))
        .await;

        Ok(ChannelSummaryView {
            daily_sends: ch.effective_daily_sends(now),
            daily_remaining: ch.daily_remaining(now),
            status: ch.status_label(now),
            id: ch.id,
            name: ch.name,
            key_preview: ch.key_preview,
            mode: ch.mode,
            all_report_groups: ch.all_report_groups,
            allowed_group_ids: ch.allowed_group_ids,
            allow_tag_all: ch.allow_tag_all,
            allow_write: ch.allow_write,
            allow_send: ch.allow_send,
            rate_per_minute: ch.rate_per_minute,
            daily_quota: ch.daily_quota,
            total_sends: ch.total_sends,
            created_at: ch.created_at,
            expires_at: ch.expires_at,
            revoked_at: ch.revoked_at,
            last_used_at: ch.last_used_at,
            last_ip: ch.last_ip,
        })
    }

    pub async fn claim_ticket(
        &self,
        raw_code: &str,
        client_info: Option<&str>,
        ip: &str,
    ) -> Result<ClaimedChannelResponse, QuickConnectError> {
        let mono_now = Instant::now();
        if self.claim_ip_limiter.blocked(ip, mono_now)
            || self.claim_global_limiter.blocked("global", mono_now)
        {
            return Err(QuickConnectError::rate_limited(
                "Quá nhiều lần thử mã ghép nối — vui lòng thử lại sau ít phút",
            ));
        }

        let _guard = self.op_lock.lock().await;
        let cfg = self.load_config().await?;
        if cfg.global_paused {
            self.append_event_locked(SecurityEvent::build(
                Utc::now(),
                "ticket_claim_blocked",
                None,
                None,
                None,
                Some(ip.to_string()),
                Some("global_paused".to_string()),
            ))
            .await;
            return Err(QuickConnectError::forbidden(
                "Quick Connect đang tạm dừng toàn cục — không thể ghép nối lúc này",
            ));
        }

        let Some(canonical) = normalize_ticket_code(raw_code) else {
            self.claim_ip_limiter.count(ip, mono_now);
            self.claim_global_limiter.count("global", mono_now);
            return Err(QuickConnectError::not_found(
                "Mã ghép nối không hợp lệ hoặc không tồn tại",
            ));
        };
        let target_hash = sha256_hex(&canonical);

        let rows = self
            .ctx
            .storage
            .list(QC_TICKET_PREFIX, MAX_STORAGE_LIST)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi đọc vé ghép nối: {e}")))?;

        let mut matched: Option<(String, StoredTicket)> = None;
        for (storage_key, val) in rows {
            if let Ok(ticket) = serde_json::from_value::<StoredTicket>(val) {
                if ct_eq(target_hash.as_bytes(), ticket.code_sha256.as_bytes()) && matched.is_none()
                {
                    matched = Some((storage_key, ticket));
                }
            }
        }

        let Some((ticket_storage_key, mut ticket)) = matched else {
            self.claim_ip_limiter.count(ip, mono_now);
            self.claim_global_limiter.count("global", mono_now);
            self.append_event_locked(SecurityEvent::build(
                Utc::now(),
                "ticket_claim_failed",
                None,
                None,
                None,
                Some(ip.to_string()),
                None,
            ))
            .await;
            return Err(QuickConnectError::not_found(
                "Mã ghép nối không hợp lệ hoặc không tồn tại",
            ));
        };

        let now = Utc::now();
        if ticket.claimed_at.is_some() {
            self.claim_ip_limiter.count(ip, mono_now);
            self.claim_global_limiter.count("global", mono_now);
            self.append_event_locked(SecurityEvent::build(
                now,
                "ticket_reuse_blocked",
                None,
                Some(ticket.id),
                Some(ticket.name),
                Some(ip.to_string()),
                None,
            ))
            .await;
            return Err(QuickConnectError::gone(
                "Vé ghép nối này đã được sử dụng trước đó",
            ));
        }

        if ticket.cancelled_at.is_some() {
            self.claim_ip_limiter.count(ip, mono_now);
            self.claim_global_limiter.count("global", mono_now);
            return Err(QuickConnectError::gone("Vé ghép nối đã bị hủy"));
        }

        if ticket.expires_at <= now {
            self.claim_ip_limiter.count(ip, mono_now);
            self.claim_global_limiter.count("global", mono_now);
            return Err(QuickConnectError::gone("Vé ghép nối đã hết hạn"));
        }

        // Mark ticket claimed atomically before issuing the channel key.
        ticket.claimed_at = Some(now);
        let updated_ticket_val = serde_json::to_value(&ticket)
            .map_err(|e| QuickConnectError::internal(format!("Lỗi mã hóa vé: {e}")))?;
        self.ctx
            .storage
            .put(&ticket_storage_key, &updated_ticket_val)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi xác nhận vé: {e}")))?;

        let channel_id = random_hex_id();
        let mut secret_bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut secret_bytes);
        let secret = URL_SAFE_NO_PAD.encode(secret_bytes);
        let api_key = format!("{CHANNEL_TOKEN_PREFIX}{channel_id}_{secret}");
        let key_preview = format!("{CHANNEL_TOKEN_PREFIX}{channel_id}_••••");
        let secret_sha256 = sha256_hex(&secret);
        let expires_at = if ticket.channel_ttl_hours == 0 {
            None
        } else {
            Some(now + Duration::hours(i64::from(ticket.channel_ttl_hours)))
        };

        let channel = StoredChannel {
            id: channel_id.clone(),
            name: ticket.name.clone(),
            key_preview,
            secret_sha256,
            mode: ticket.mode,
            all_report_groups: ticket.all_report_groups,
            allowed_group_ids: ticket.allowed_group_ids.clone(),
            allow_tag_all: ticket.allow_tag_all,
            // Khóa mới ghép luôn chỉ đọc; sửa/gửi bật sau ở bảng điều khiển.
            allow_write: false,
            allow_send: false,
            rate_per_minute: ticket.rate_per_minute,
            daily_quota: ticket.daily_quota,
            day_key: vn_day_key(now),
            daily_sends: 0,
            total_sends: 0,
            created_at: now,
            expires_at,
            revoked_at: None,
            last_used_at: Some(now),
            last_ip: Some(ip.to_string()),
        };
        self.save_channel(&channel).await?;

        self.append_event_locked(SecurityEvent::build(
            now,
            "channel_paired",
            Some(channel_id.clone()),
            Some(ticket.id),
            Some(ticket.name.clone()),
            Some(ip.to_string()),
            sanitize_short_text(client_info, 120),
        ))
        .await;

        Ok(ClaimedChannelResponse {
            channel_id,
            name: ticket.name,
            api_key,
            mode: ticket.mode,
            all_report_groups: ticket.all_report_groups,
            allowed_group_ids: ticket.allowed_group_ids,
            allow_tag_all: ticket.allow_tag_all,
            rate_per_minute: ticket.rate_per_minute,
            daily_quota: ticket.daily_quota,
            expires_at,
            endpoints: ConnectEndpoints::standard(),
        })
    }

    async fn verify_channel_token(
        &self,
        bearer_token: &str,
        ip: Option<&str>,
    ) -> Result<Option<(StoredChannel, bool)>, QuickConnectError> {
        let Some((channel_id, secret)) = parse_channel_token(bearer_token) else {
            return Ok(None);
        };
        let Some(mut ch) = self.load_channel(channel_id).await? else {
            return Ok(None);
        };
        let computed = sha256_hex(secret);
        if !ct_eq(computed.as_bytes(), ch.secret_sha256.as_bytes()) {
            return Ok(None);
        }
        let now = Utc::now();
        if !ch.is_active(now) {
            return Ok(None);
        }
        let cfg = self.load_config().await?;

        let should_touch = ch
            .last_used_at
            .is_none_or(|last| now.signed_duration_since(last).num_seconds() >= LAST_USED_TOUCH_S)
            || ip.is_some_and(|addr| ch.last_ip.as_deref() != Some(addr));
        if should_touch {
            let _guard = self.op_lock.lock().await;
            if let Ok(Some(mut fresh)) = self.load_channel(channel_id).await {
                if fresh.is_active(now) {
                    fresh.last_used_at = Some(now);
                    if let Some(addr) = ip {
                        fresh.last_ip = Some(addr.to_string());
                    }
                    let _ = self.save_channel(&fresh).await;
                    ch = fresh;
                }
            }
        }

        Ok(Some((ch, cfg.global_paused)))
    }

    /// Authenticates a `cnb_ch_...` token for external Quick Connect endpoints (`/connect/*`).
    /// Returns `Ok(None)` when missing/invalid/revoked/expired (HTTP 401).
    pub async fn authenticate_channel(
        &self,
        bearer_token: &str,
        ip: Option<&str>,
    ) -> Result<Option<(QuickConnectPolicy, u32)>, QuickConnectError> {
        let Some((ch, global_paused)) = self.verify_channel_token(bearer_token, ip).await? else {
            return Ok(None);
        };
        let now = Utc::now();
        let remaining = ch.daily_remaining(now);
        let policy = QuickConnectPolicy {
            channel_id: ch.id,
            name: ch.name,
            global_paused,
            active: true,
            mode: ch.mode,
            all_report_groups: ch.all_report_groups,
            allowed_group_ids: ch.allowed_group_ids,
            allow_tag_all: ch.allow_tag_all,
            allow_write: ch.allow_write,
            allow_send: ch.allow_send,
            rate_per_minute: ch.rate_per_minute,
            daily_quota: ch.daily_quota,
            expires_at: ch.expires_at,
        };
        Ok(Some((policy, remaining)))
    }

    /// Authenticates a `cnb_ch_...` token for `WebAuthenticator` (`/v1/chat`, `/connect/v1/chat`):
    /// - Revoked / expired / invalid -> `Ok(None)` (401 Unauthorized)
    /// - `global_paused` or `ChannelMode::ZaloOnly` -> `Ok(Some(Principal { scopes: [] }))` (403 Forbidden)
    /// - `ChatOnly | ChatAndZalo` and active -> `Ok(Some(Principal { scopes: ["chat"] }))`
    pub async fn authenticate_chat(
        &self,
        bearer_token: &str,
        ip: Option<&str>,
    ) -> anyhow::Result<Option<Principal>> {
        let verified = self
            .verify_channel_token(bearer_token, ip)
            .await
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let Some((ch, global_paused)) = verified else {
            return Ok(None);
        };
        let scopes = if global_paused || !ch.mode.allows_chat() {
            Vec::new()
        } else {
            vec!["chat".to_string()]
        };
        Ok(Some(Principal {
            subject: format!("{QC_SUBJECT_PREFIX}{}", ch.id),
            scopes,
        }))
    }

    /// Looks up the current runtime security policy for a `qc-<channel_id>` session.
    pub async fn policy_for_channel(
        &self,
        channel_id: &str,
    ) -> Result<Option<QuickConnectPolicy>, QuickConnectError> {
        let Some(ch) = self.load_channel(channel_id).await? else {
            return Ok(None);
        };
        let cfg = self.load_config().await?;
        let now = Utc::now();
        Ok(Some(QuickConnectPolicy {
            channel_id: ch.id.clone(),
            name: ch.name.clone(),
            global_paused: cfg.global_paused,
            active: ch.is_active(now),
            mode: ch.mode,
            all_report_groups: ch.all_report_groups,
            allowed_group_ids: ch.allowed_group_ids.clone(),
            allow_tag_all: ch.allow_tag_all,
            allow_write: ch.allow_write,
            allow_send: ch.allow_send,
            rate_per_minute: ch.rate_per_minute,
            daily_quota: ch.daily_quota,
            expires_at: ch.expires_at,
        }))
    }

    pub async fn check_idempotency(
        &self,
        channel_id: &str,
        idem_key: &str,
    ) -> Result<Option<Value>, QuickConnectError> {
        let storage_key = format!("{QC_IDEM_PREFIX}{channel_id}:{}", sha256_hex(idem_key));
        let Some(val) = self
            .ctx
            .storage
            .get(&storage_key)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi kiểm tra idempotency: {e}")))?
        else {
            return Ok(None);
        };
        let Ok(mut stored) = serde_json::from_value::<StoredIdempotency>(val) else {
            return Ok(None);
        };
        if Utc::now().signed_duration_since(stored.at) >= Duration::hours(IDEM_TTL_HOURS) {
            let _ = self.ctx.storage.delete(&storage_key).await;
            return Ok(None);
        }
        if let Value::Object(ref mut map) = stored.response {
            map.insert("deduplicated".to_string(), Value::Bool(true));
        }
        Ok(Some(stored.response))
    }

    pub async fn save_idempotency(
        &self,
        channel_id: &str,
        idem_key: &str,
        response: &Value,
    ) -> Result<(), QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let now = Utc::now();
        let storage_key = format!("{QC_IDEM_PREFIX}{channel_id}:{}", sha256_hex(idem_key));
        let record = StoredIdempotency {
            at: now,
            response: response.clone(),
        };
        let val = serde_json::to_value(&record)
            .map_err(|e| QuickConnectError::internal(format!("Lỗi mã hóa idempotency: {e}")))?;
        self.ctx
            .storage
            .put(&storage_key, &val)
            .await
            .map_err(|e| QuickConnectError::internal(format!("Lỗi lưu idempotency: {e}")))?;

        // Prune expired idempotency records (> 24h).
        if let Ok(rows) = self.ctx.storage.list(QC_IDEM_PREFIX, MAX_STORAGE_LIST).await {
            let cutoff = now - Duration::hours(IDEM_TTL_HOURS);
            for (k, v) in rows {
                if k == storage_key {
                    continue;
                }
                if let Ok(entry) = serde_json::from_value::<StoredIdempotency>(v) {
                    if entry.at <= cutoff {
                        let _ = self.ctx.storage.delete(&k).await;
                    }
                }
            }
        }
        Ok(())
    }

    /// Atomically verifies `global_paused`, channel status, `rate_per_minute`, and `daily_quota`,
    /// reserving an in-flight slot that is released on drop or committed on send success.
    pub async fn reserve_send_quota(
        self: &Arc<Self>,
        channel_id: &str,
    ) -> Result<SendQuotaPermit, QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let cfg = self.load_config().await?;
        if cfg.global_paused {
            return Err(QuickConnectError::forbidden(
                "Quick Connect đang tạm dừng toàn cục",
            ));
        }
        let Some(ch) = self.load_channel(channel_id).await? else {
            return Err(QuickConnectError::forbidden(
                "Kênh Quick Connect không tồn tại",
            ));
        };
        let now = Utc::now();
        if !ch.is_active(now) {
            return Err(QuickConnectError::forbidden(
                "Kênh Quick Connect đã thu hồi hoặc hết hạn",
            ));
        }
        if !ch.mode.allows_zalo() {
            return Err(QuickConnectError::forbidden(
                "Kênh này không có quyền gửi tin Zalo",
            ));
        }

        let used_today = ch.effective_daily_sends(now);
        let in_flight_now = {
            let map = self
                .channel_in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.get(channel_id).copied().unwrap_or(0)
        };
        if used_today.saturating_add(in_flight_now) >= ch.daily_quota {
            return Err(QuickConnectError::rate_limited(format!(
                "Đã đạt giới hạn {} tin/ngày của kênh Quick Connect này",
                ch.daily_quota
            )));
        }

        let mono_now = Instant::now();
        let minute_window = StdDuration::from_secs(MINUTE_WINDOW_S);
        {
            let mut windows = self
                .channel_rate_windows
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let queue = windows.entry(channel_id.to_string()).or_default();
            while let Some(&front) = queue.front() {
                if mono_now.saturating_duration_since(front) >= minute_window {
                    queue.pop_front();
                } else {
                    break;
                }
            }
            if queue.len() >= ch.rate_per_minute as usize {
                return Err(QuickConnectError::rate_limited(format!(
                    "Gửi quá nhanh — vượt giới hạn {} tin/phút của kênh này",
                    ch.rate_per_minute
                )));
            }
            queue.push_back(mono_now);
        }

        {
            let mut map = self
                .channel_in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *map.entry(channel_id.to_string()).or_insert(0) += 1;
        }

        Ok(SendQuotaPermit {
            store: Arc::clone(self),
            channel_id: channel_id.to_string(),
            committed: false,
        })
    }

    fn release_in_flight(&self, channel_id: &str) {
        let mut map = self
            .channel_in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = map.get_mut(channel_id) {
            if *count <= 1 {
                map.remove(channel_id);
            } else {
                *count -= 1;
            }
        }
    }

    async fn commit_send_usage(
        &self,
        channel_id: &str,
        ip: Option<&str>,
    ) -> Result<(), QuickConnectError> {
        let _guard = self.op_lock.lock().await;
        let Some(mut ch) = self.load_channel(channel_id).await? else {
            return Ok(());
        };
        let now = Utc::now();
        let today = vn_day_key(now);
        if ch.day_key != today {
            ch.day_key = today;
            ch.daily_sends = 0;
        }
        ch.daily_sends = ch.daily_sends.saturating_add(1);
        ch.total_sends = ch.total_sends.saturating_add(1);
        ch.last_used_at = Some(now);
        if let Some(addr) = ip {
            ch.last_ip = Some(addr.to_string());
        }
        self.save_channel(&ch).await
    }

    pub fn build_info_response(
        policy: &QuickConnectPolicy,
        daily_remaining: u32,
    ) -> ChannelInfoResponse {
        ChannelInfoResponse {
            channel_id: policy.channel_id.clone(),
            name: policy.name.clone(),
            assistant_name: "CNB Agent",
            paused: policy.global_paused,
            mode: policy.mode,
            all_report_groups: policy.all_report_groups,
            allowed_group_ids: policy.allowed_group_ids.clone(),
            allow_tag_all: policy.allow_tag_all,
            allow_write: policy.allow_write,
            allow_send: policy.allow_send,
            allowed_kinds: policy.allowed_kinds(),
            rate_per_minute: policy.rate_per_minute,
            daily_quota: policy.daily_quota,
            daily_remaining,
            expires_at: policy.expires_at,
        }
    }
}

/// Validates a hex ticket/channel ID (`1..=32` lowercase hex chars).
pub fn is_valid_qc_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Helper building an audit detail string for successful Zalo dispatches without logging message text.
pub fn zalo_sent_audit_detail(thread_id: &str, delivery_id: &str) -> String {
    json!({ "thread_id": thread_id, "delivery_id": delivery_id }).to_string()
}

/// Ok(()) nếu khóa được bật loại `kind`; ngược lại 403.
pub fn check_action_kind(
    policy: &QuickConnectPolicy,
    action: &str,
    kind: ZaloActionKind,
) -> Result<(), QuickConnectError> {
    if policy.allows_kind(kind) {
        return Ok(());
    }
    Err(QuickConnectError::forbidden(format!(
        "Khóa kết nối này chưa được bật quyền {} (loại '{}') nên không gọi được hàm '{}'.",
        kind.label_vi(),
        kind.as_str(),
        action
    )))
}

/// Hàm Zalo tổng quát nhận tham số theo vị trí nên không xác định chắc nhóm đích:
/// chỉ khóa "mọi nhóm báo cáo" được dùng.
pub fn check_call_group_scope(policy: &QuickConnectPolicy) -> Result<(), QuickConnectError> {
    if policy.all_report_groups {
        return Ok(());
    }
    Err(QuickConnectError::forbidden(
        "Khóa kết nối này chỉ được phép một số nhóm Zalo nên không dùng được hàm Zalo tổng quát (cần khóa 'mọi nhóm báo cáo').",
    ))
}

/// Chuỗi JSON ngắn cho nhật ký lần gọi hàm Zalo; không chứa args, khóa hay nội dung tin.
pub fn zalo_call_audit_detail(
    action: &str,
    kind: Option<ZaloActionKind>,
    account_id: Option<&str>,
    reason: Option<&str>,
) -> String {
    let mut detail = serde_json::Map::new();
    detail.insert("action".into(), json!(action));
    if let Some(k) = kind {
        detail.insert("kind".into(), json!(k.as_str()));
    }
    if let Some(a) = account_id {
        detail.insert("account_id".into(), json!(a));
    }
    if let Some(r) = reason {
        detail.insert("reason".into(), json!(r));
    }
    Value::Object(detail).to_string()
}
