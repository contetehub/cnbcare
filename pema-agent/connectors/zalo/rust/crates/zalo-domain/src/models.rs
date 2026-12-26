//! Accounts, admin route DTOs, and validation rules for the Zalo connector.

use std::fmt;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

/// The channel of an account is `zalo-<id>`, and a channel name has at most 64 characters.
pub const MAX_ACCOUNT_ID_CHARS: usize = 58;

/// Maximum number of groups in `listen_group_ids` and `group_allowlist.group_ids`.
pub const MAX_LISTEN_GROUPS: usize = 1000;

/// Maximum number of users in `allowlist.user_ids`.
pub const MAX_ALLOWLIST_USERS: usize = 1000;

/// Maximum number of tool names in `AccountUpdate.disabled_tools`.
pub const MAX_DISABLED_TOOLS: usize = 200;

/// Maximum value for `auto_accept_friend_delay_minutes` (24 hours).
pub const MAX_AUTO_ACCEPT_DELAY_MINUTES: u32 = 1440;

/// A kebab-case account identifier pattern.
pub const ACCOUNT_ID_PATTERN: &str = r"^[a-z0-9][a-z0-9-]*$";

/// A Zalo user, group, or tool identifier pattern.
pub const ZALO_ID_PATTERN: &str = r"^[A-Za-z0-9_.-]{1,100}$";

/// Retired stored settings that are silently dropped when loading historical records.
pub const RETIRED_SETTINGS: &[&str] = &["group_passive_listen"];

fn account_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(ACCOUNT_ID_PATTERN).expect("valid account id regex"))
}

fn zalo_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(ZALO_ID_PATTERN).expect("valid zalo id regex"))
}

fn bot_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d+:[A-Za-z0-9_-]+$").expect("valid bot token regex"))
}

fn oa_app_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{1,30}$").expect("valid oa app id regex"))
}

/// Checks whether `s` is a valid account id (`^[a-z0-9][a-z0-9-]*$`, 1..=58 chars).
pub fn is_valid_account_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ACCOUNT_ID_CHARS && account_id_regex().is_match(s)
}

/// Checks whether `s` is a valid Zalo user/group id (`^[A-Za-z0-9_.-]{1,100}$`).
pub fn is_valid_zalo_id(s: &str) -> bool {
    zalo_id_regex().is_match(s)
}

/// Checks whether `s` is a valid tool name (`^[A-Za-z0-9_.-]{1,100}$`).
pub fn is_valid_tool_name(s: &str) -> bool {
    is_valid_zalo_id(s)
}

fn normalize_sorted_dedup_ids(ids: Vec<String>) -> Vec<String> {
    let mut cleaned: Vec<String> = ids.into_iter().map(|s| s.trim().to_string()).collect();
    cleaned.sort();
    cleaned.dedup();
    cleaned
}

fn deserialize_sorted_dedup_ids<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<String>::deserialize(deserializer)?;
    Ok(normalize_sorted_dedup_ids(raw))
}

fn validate_zalo_id_list(
    ids: &[String],
    field_name: &str,
    max_len: usize,
) -> Result<Vec<String>, String> {
    if ids.len() > max_len {
        return Err(format!("{field_name} exceeds maximum length of {max_len}"));
    }
    let mut cleaned = Vec::with_capacity(ids.len());
    for raw in ids {
        let trimmed = raw.trim();
        if !is_valid_zalo_id(trimmed) {
            return Err(format!("invalid id in {field_name}: {raw:?}"));
        }
        cleaned.push(trimmed.to_string());
    }
    cleaned.sort();
    cleaned.dedup();
    Ok(cleaned)
}

fn default_true() -> bool {
    true
}

fn default_personal() -> ChannelKind {
    ChannelKind::ZaloPersonal
}

fn default_auto_react_icon() -> String {
    "heart".to_string()
}

fn default_auto_accept_friend_delay_minutes() -> u32 {
    1
}

fn default_mime_type() -> String {
    "application/octet-stream".to_string()
}

fn default_media_kind() -> String {
    "file".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    ZaloBot,
    ZaloPersonal,
    ZaloOa,
}

impl ChannelKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ZaloBot => "zalo_bot",
            Self::ZaloPersonal => "zalo_personal",
            Self::ZaloOa => "zalo_oa",
        }
    }
}

impl fmt::Display for ChannelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowlistMode {
    #[default]
    All,
    List,
}

impl AllowlistMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::List => "list",
        }
    }
}

impl fmt::Display for AllowlistMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowlist {
    #[serde(default)]
    pub mode: AllowlistMode,
    #[serde(default)]
    pub user_ids: Vec<String>,
}

impl Allowlist {
    pub fn normalized(&self) -> Result<Self, String> {
        if self.user_ids.len() > MAX_ALLOWLIST_USERS {
            return Err(format!(
                "allowlist.user_ids exceeds maximum length of {MAX_ALLOWLIST_USERS}"
            ));
        }
        let user_ids = self
            .user_ids
            .iter()
            .map(|id| id.trim().to_string())
            .collect();
        Ok(Self {
            mode: self.mode,
            user_ids,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupAllowlist {
    #[serde(default)]
    pub mode: AllowlistMode,
    #[serde(default, deserialize_with = "deserialize_sorted_dedup_ids")]
    pub group_ids: Vec<String>,
}

impl GroupAllowlist {
    pub fn new(mode: AllowlistMode, group_ids: Vec<String>) -> Self {
        Self {
            mode,
            group_ids: normalize_sorted_dedup_ids(group_ids),
        }
    }

    pub fn normalized(&self) -> Result<Self, String> {
        let group_ids = validate_zalo_id_list(
            &self.group_ids,
            "group_allowlist.group_ids",
            MAX_LISTEN_GROUPS,
        )?;
        Ok(Self {
            mode: self.mode,
            group_ids,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub id: String,
    pub label: String,
    pub channel: ChannelKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub allowlist: Allowlist,
    #[serde(default)]
    pub group_allowlist: GroupAllowlist,
    #[serde(default = "default_true")]
    pub group_require_mention: bool,
    #[serde(default = "default_true")]
    pub respond_to_groups: bool,
    #[serde(default, deserialize_with = "deserialize_sorted_dedup_ids")]
    pub listen_group_ids: Vec<String>,
    #[serde(default)]
    pub auto_react_enabled: bool,
    #[serde(default = "default_auto_react_icon")]
    pub auto_react_icon: String,
    #[serde(default = "default_true")]
    pub typing_indicator_enabled: bool,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub auto_accept_friends: bool,
    #[serde(default = "default_auto_accept_friend_delay_minutes")]
    pub auto_accept_friend_delay_minutes: u32,
}

impl AccountConfig {
    pub fn new(id: impl Into<String>, label: impl Into<String>, channel: ChannelKind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            channel,
            enabled: true,
            allowlist: Allowlist::default(),
            group_allowlist: GroupAllowlist::default(),
            group_require_mention: true,
            respond_to_groups: true,
            listen_group_ids: Vec::new(),
            auto_react_enabled: false,
            auto_react_icon: default_auto_react_icon(),
            typing_indicator_enabled: true,
            disabled_tools: Vec::new(),
            auto_accept_friends: false,
            auto_accept_friend_delay_minutes: default_auto_accept_friend_delay_minutes(),
        }
    }

    /// Loads an `AccountConfig` from a stored JSON value, applying the two historical migrations:
    /// 1. Drop retired settings (e.g. `group_passive_listen`).
    /// 2. If `group_allowlist` is absent while `allowlist.mode == "list"`, default
    ///    `group_allowlist` to `{ mode: "list", group_ids: [] }` so closed accounts stay closed.
    /// Also normalizes (sort + dedup) and validates `group_allowlist.group_ids`, `listen_group_ids`,
    /// `disabled_tools`, `allowlist.user_ids`, and `auto_accept_friend_delay_minutes`.
    pub fn from_stored_value(val: Value) -> Result<Self, String> {
        let mut obj = match val {
            Value::Object(map) => map,
            _ => return Err("AccountConfig must be a JSON object".to_string()),
        };

        for retired in RETIRED_SETTINGS {
            obj.remove(*retired);
        }

        if !obj.contains_key("group_allowlist") {
            let closed = obj
                .get("allowlist")
                .and_then(Value::as_object)
                .and_then(|al| al.get("mode"))
                .and_then(Value::as_str)
                == Some("list");
            if closed {
                obj.insert(
                    "group_allowlist".to_string(),
                    json!({ "mode": "list", "group_ids": [] }),
                );
            }
        }

        // Check raw lengths before serde_json deserialization deduplicates ids.
        if let Some(arr) = obj
            .get("group_allowlist")
            .and_then(Value::as_object)
            .and_then(|ga| ga.get("group_ids"))
            .and_then(Value::as_array)
        {
            if arr.len() > MAX_LISTEN_GROUPS {
                return Err(format!(
                    "group_allowlist.group_ids exceeds maximum length of {MAX_LISTEN_GROUPS}"
                ));
            }
        }
        if let Some(arr) = obj.get("listen_group_ids").and_then(Value::as_array) {
            if arr.len() > MAX_LISTEN_GROUPS {
                return Err(format!(
                    "listen_group_ids exceeds maximum length of {MAX_LISTEN_GROUPS}"
                ));
            }
        }

        let mut cfg: Self = serde_json::from_value(Value::Object(obj))
            .map_err(|err| format!("invalid AccountConfig JSON: {err}"))?;

        cfg.id = cfg.id.trim().to_string();
        cfg.label = cfg.label.trim().to_string();
        cfg.auto_react_icon = cfg.auto_react_icon.trim().to_string();
        cfg.allowlist = cfg.allowlist.normalized()?;
        cfg.group_allowlist = cfg.group_allowlist.normalized()?;
        cfg.listen_group_ids =
            validate_zalo_id_list(&cfg.listen_group_ids, "listen_group_ids", MAX_LISTEN_GROUPS)?;

        let mut cleaned_tools = Vec::with_capacity(cfg.disabled_tools.len());
        for raw in &cfg.disabled_tools {
            let trimmed = raw.trim();
            if !is_valid_tool_name(trimmed) {
                return Err(format!("invalid tool name in disabled_tools: {raw:?}"));
            }
            cleaned_tools.push(trimmed.to_string());
        }
        cfg.disabled_tools = cleaned_tools;

        if cfg.auto_accept_friend_delay_minutes > MAX_AUTO_ACCEPT_DELAY_MINUTES {
            return Err(format!(
                "auto_accept_friend_delay_minutes must be <= {MAX_AUTO_ACCEPT_DELAY_MINUTES}"
            ));
        }

        Ok(cfg)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountCreate {
    pub id: String,
    pub label: String,
    #[serde(default = "default_personal")]
    pub channel: ChannelKind,
}

impl AccountCreate {
    pub fn validate(&self) -> Result<(), String> {
        let id = self.id.trim();
        if !is_valid_account_id(id) {
            return Err(format!(
                "invalid account id {id:?}: must match {ACCOUNT_ID_PATTERN} and be at most {MAX_ACCOUNT_ID_CHARS} characters"
            ));
        }
        let label_len = self.label.trim().chars().count();
        if !(1..=100).contains(&label_len) {
            return Err("label must be between 1 and 100 characters".to_string());
        }
        Ok(())
    }

    pub fn normalized(&self) -> Result<Self, String> {
        self.validate()?;
        Ok(Self {
            id: self.id.trim().to_string(),
            label: self.label.trim().to_string(),
            channel: self.channel,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountUpdate {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub allowlist: Option<Allowlist>,
    #[serde(default)]
    pub group_allowlist: Option<GroupAllowlist>,
    #[serde(default)]
    pub group_require_mention: Option<bool>,
    #[serde(default)]
    pub respond_to_groups: Option<bool>,
    #[serde(default)]
    pub listen_group_ids: Option<Vec<String>>,
    #[serde(default)]
    pub auto_react_enabled: Option<bool>,
    #[serde(default)]
    pub auto_react_icon: Option<String>,
    #[serde(default)]
    pub typing_indicator_enabled: Option<bool>,
    #[serde(default)]
    pub disabled_tools: Option<Vec<String>>,
    #[serde(default)]
    pub auto_accept_friends: Option<bool>,
    #[serde(default)]
    pub auto_accept_friend_delay_minutes: Option<u32>,
}

impl AccountUpdate {
    pub fn apply_to(&self, current: &AccountConfig) -> Result<AccountConfig, String> {
        let mut next = current.clone();

        if let Some(ref label) = self.label {
            let trimmed = label.trim();
            let len = trimmed.chars().count();
            if !(1..=100).contains(&len) {
                return Err("label must be between 1 and 100 characters".to_string());
            }
            next.label = trimmed.to_string();
        }

        if let Some(enabled) = self.enabled {
            next.enabled = enabled;
        }

        if let Some(ref allowlist) = self.allowlist {
            next.allowlist = allowlist.normalized()?;
        }

        if let Some(ref group_allowlist) = self.group_allowlist {
            next.group_allowlist = group_allowlist.normalized()?;
        }

        if let Some(group_require_mention) = self.group_require_mention {
            next.group_require_mention = group_require_mention;
        }

        if let Some(respond_to_groups) = self.respond_to_groups {
            next.respond_to_groups = respond_to_groups;
        }

        if let Some(ref listen_group_ids) = self.listen_group_ids {
            next.listen_group_ids =
                validate_zalo_id_list(listen_group_ids, "listen_group_ids", MAX_LISTEN_GROUPS)?;
        }

        if let Some(auto_react_enabled) = self.auto_react_enabled {
            next.auto_react_enabled = auto_react_enabled;
        }

        if let Some(ref auto_react_icon) = self.auto_react_icon {
            next.auto_react_icon = auto_react_icon.trim().to_string();
        }

        if let Some(typing_indicator_enabled) = self.typing_indicator_enabled {
            next.typing_indicator_enabled = typing_indicator_enabled;
        }

        if let Some(ref disabled_tools) = self.disabled_tools {
            if disabled_tools.len() > MAX_DISABLED_TOOLS {
                return Err(format!(
                    "disabled_tools exceeds maximum length of {MAX_DISABLED_TOOLS}"
                ));
            }
            let mut cleaned = Vec::with_capacity(disabled_tools.len());
            for raw in disabled_tools {
                let trimmed = raw.trim();
                if !is_valid_tool_name(trimmed) {
                    return Err(format!("invalid tool name in disabled_tools: {raw:?}"));
                }
                cleaned.push(trimmed.to_string());
            }
            next.disabled_tools = cleaned;
        }

        if let Some(auto_accept_friends) = self.auto_accept_friends {
            next.auto_accept_friends = auto_accept_friends;
        }

        if let Some(delay) = self.auto_accept_friend_delay_minutes {
            if delay > MAX_AUTO_ACCEPT_DELAY_MINUTES {
                return Err(format!(
                    "auto_accept_friend_delay_minutes must be <= {MAX_AUTO_ACCEPT_DELAY_MINUTES}"
                ));
            }
            next.auto_accept_friend_delay_minutes = delay;
        }

        Ok(next)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountOut {
    #[serde(flatten)]
    pub account: AccountConfig,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub has_credentials: bool,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionIconOut {
    pub key: String,
    pub emoji: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QrLoginState {
    Idle,
    WaitingScan,
    Scanned,
    Success,
    Expired,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrLoginStatus {
    pub state: QrLoginState,
    #[serde(default)]
    pub qr_png_base64: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotTokenSet {
    pub token: String,
}

impl BotTokenSet {
    pub fn validate(&self) -> Result<String, String> {
        let trimmed = self.token.trim();
        if !(10..=500).contains(&trimmed.len()) {
            return Err("bot token length must be between 10 and 500 characters".to_string());
        }
        if !bot_token_regex().is_match(trimmed) {
            return Err("bot token must match ^\\d+:[A-Za-z0-9_-]+$".to_string());
        }
        Ok(trimmed.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OaKeysSet {
    pub app_id: String,
    pub app_secret: String,
    pub oa_secret_key: String,
    pub refresh_token: String,
}

impl OaKeysSet {
    pub fn validate(&self) -> Result<(), String> {
        let app_id = self.app_id.trim();
        if !oa_app_id_regex().is_match(app_id) {
            return Err("app_id must be 1..=30 digits".to_string());
        }
        let app_secret_len = self.app_secret.trim().chars().count();
        if !(8..=200).contains(&app_secret_len) {
            return Err("app_secret must be between 8 and 200 characters".to_string());
        }
        let oa_secret_len = self.oa_secret_key.trim().chars().count();
        if !(8..=200).contains(&oa_secret_len) {
            return Err("oa_secret_key must be between 8 and 200 characters".to_string());
        }
        let refresh_len = self.refresh_token.trim().chars().count();
        if !(8..=2000).contains(&refresh_len) {
            return Err("refresh_token must be between 8 and 2000 characters".to_string());
        }
        Ok(())
    }

    pub fn normalized(&self) -> Result<Self, String> {
        self.validate()?;
        Ok(Self {
            app_id: self.app_id.trim().to_string(),
            app_secret: self.app_secret.trim().to_string(),
            oa_secret_key: self.oa_secret_key.trim().to_string(),
            refresh_token: self.refresh_token.trim().to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactOut {
    pub account_id: String,
    pub user_id: String,
    pub display_name: String,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub message_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupOut {
    pub account_id: String,
    pub thread_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub report_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupMetaUpdate {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub report_enabled: Option<bool>,
}

impl GroupMetaUpdate {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(ref description) = self.description {
            if description.trim().chars().count() > 500 {
                return Err("description must be at most 500 characters".to_string());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendRequestOut {
    pub from_uid: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub sender_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendOut {
    pub user_id: String,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FriendDecision {
    pub uid: String,
}

impl FriendDecision {
    pub fn validate(&self) -> Result<(), String> {
        let uid = self.uid.trim();
        if !is_valid_zalo_id(uid) {
            return Err(format!("invalid uid {uid:?}: must match {ZALO_ID_PATTERN}"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItemOut {
    pub id: String,
    pub account_id: String,
    pub thread_id: String,
    #[serde(default)]
    pub is_group: bool,
    #[serde(default)]
    pub sender_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub message_id: String,
    pub filename: String,
    #[serde(default = "default_mime_type")]
    pub mime_type: String,
    #[serde(default)]
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default = "default_media_kind")]
    pub kind: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaContentOut {
    #[serde(flatten)]
    pub item: MediaItemOut,
    pub data_base64: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStatsOut {
    #[serde(default)]
    pub total_items: u64,
    #[serde(default)]
    pub unique_files: u64,
    #[serde(default)]
    pub total_bytes: u64,
}
