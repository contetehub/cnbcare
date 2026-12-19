//! The jev plugin as the service and the admin page use it: its settings (model, the day's token
//! allowance), the TypeSafe key sealed in its own record, and what each day used. A call goes
//! through [`JevRuntime::judge`]: it refuses when there is no key or the day's allowance is used up,
//! otherwise it asks TypeSafe and writes down what was used.
//!
//! Shortcut: the allowance is checked before a call, not during it, so calls that run together can
//! pass it by one batch; the next call is refused.

use std::collections::BTreeMap;
use std::sync::Arc;

use agent_proto::{JudgeUnavailableError, PluginContext};
use chrono::Utc;
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use super::client::{JevClient, Meter};

/// Storage key of the settings record.
pub const SETTINGS_KEY: &str = "settings";
/// Storage key of the sealed TypeSafe key.
pub const KEY_RECORD: &str = "api_key";
/// Storage key of the usage book.
pub const USAGE_KEY: &str = "usage";
/// Model asked when none is set.
pub const DEFAULT_MODEL: &str = "jev-latest";
/// Token allowance of a day when none is set.
pub const DEFAULT_DAILY_TOKENS: i64 = 2_000_000;
/// Largest allowance the admin page accepts.
pub const MAX_DAILY_TOKENS: i64 = 10_000_000_000;
/// TypeSafe's price at the time of writing: $42 per billion input tokens (nothing for output).
pub const USD_PER_INPUT_TOKEN: f64 = 42.0 / 1_000_000_000.0;
/// Days of usage kept.
pub const KEEP_DAYS: usize = 14;
/// Refusal when no key is stored.
pub const NO_KEY: &str = "Chưa có khóa TypeSafe. Nhập khóa ở trang Jev.";

const BROKEN_KEY: &str =
    "Khóa TypeSafe đã lưu không giải mã được (khóa bí mật của agent đã đổi). Nhập lại khóa.";

/// The settings of the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeSettings {
    /// TypeSafe model asked.
    pub model: String,
    /// Tokens a day may use; 0 means no limit.
    pub daily_token_cap: i64,
}

impl Default for JudgeSettings {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.to_string(),
            daily_token_cap: DEFAULT_DAILY_TOKENS,
        }
    }
}

/// What one day used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageDay {
    /// Requests answered.
    pub calls: i64,
    /// Input tokens billed.
    pub tokens: i64,
    /// Calls that failed.
    pub errors: i64,
}

impl UsageDay {
    /// The day as the admin page shows it.
    pub fn shown(&self, day: &str) -> Value {
        let usd = (self.tokens as f64 * USD_PER_INPUT_TOKEN * 1e8).round() / 1e8;
        json!({
            "date": day,
            "calls": self.calls,
            "tokens": self.tokens,
            "errors": self.errors,
            "usd": usd,
        })
    }
}

/// Why saving the settings failed.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The agent has no secret key to seal the TypeSafe key with.
    #[error("the agent has no secret key to seal the TypeSafe key with: {0}")]
    Sealing(anyhow::Error),
    /// The plugin storage failed.
    #[error("the plugin storage failed: {0}")]
    Storage(anyhow::Error),
}

/// The plugin's state: its context, the TypeSafe client and the lock of the usage book.
pub struct JevRuntime {
    ctx: PluginContext,
    client: JevClient,
    concurrency: usize,
    zone: Tz,
    writing: Mutex<()>,
}

impl JevRuntime {
    /// The runtime of `ctx`, reading `concurrency` (1–64, default 8) and `timezone` (default
    /// Asia/Ho_Chi_Minh, UTC when unknown) from its config.
    pub fn new(ctx: PluginContext, client: JevClient) -> Self {
        let concurrency = ctx
            .config
            .get("concurrency")
            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
            .unwrap_or(8)
            .clamp(1, 64) as usize;
        let zone_name = ctx
            .config
            .get("timezone")
            .and_then(Value::as_str)
            .unwrap_or("Asia/Ho_Chi_Minh")
            .to_string();
        let zone = zone_name.parse::<Tz>().unwrap_or(Tz::UTC);
        Self {
            ctx,
            client,
            concurrency,
            zone,
            writing: Mutex::new(()),
        }
    }

    /// The stored settings, defaults for what is missing or malformed.
    pub async fn settings(&self) -> anyhow::Result<JudgeSettings> {
        let values = mapping(self.ctx.storage.get(SETTINGS_KEY).await?);
        let model = values
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_MODEL)
            .to_string();
        Ok(JudgeSettings {
            model,
            daily_token_cap: count(values.get("daily_token_cap"), DEFAULT_DAILY_TOKENS),
        })
    }

    /// Saves what is given; the key first (an empty one removes it).
    pub async fn save_settings(
        &self,
        model: Option<String>,
        daily_token_cap: Option<i64>,
        api_key: Option<String>,
    ) -> Result<(), SaveError> {
        if let Some(key) = api_key {
            self.store_key(key.trim()).await?;
        }
        let current = self.settings().await.map_err(SaveError::Storage)?;
        let record = json!({
            "model": model.unwrap_or(current.model),
            "daily_token_cap": daily_token_cap.unwrap_or(current.daily_token_cap),
        });
        self.ctx
            .storage
            .put(SETTINGS_KEY, &record)
            .await
            .map_err(SaveError::Storage)
    }

    /// Whether a key is stored (readable or not).
    pub async fn has_key(&self) -> anyhow::Result<bool> {
        Ok(self.ctx.storage.get(KEY_RECORD).await?.is_some())
    }

    /// Whether a call would be tried now: a readable key and allowance left.
    pub async fn ready(&self) -> bool {
        let Ok((key, _)) = self.key().await else {
            return false;
        };
        if key.is_empty() {
            return false;
        }
        let (Ok(settings), Ok(today)) = (self.settings().await, self.today().await) else {
            return false;
        };
        settings.daily_token_cap == 0 || today.tokens < settings.daily_token_cap
    }

    /// The answers of each state; see [`agent_proto::JudgeService::ask`].
    pub async fn judge(
        &self,
        states: &[Value],
        questions: &Map<String, Value>,
        timeout_s: f64,
    ) -> Result<Vec<Value>, JudgeUnavailableError> {
        let storage_failed =
            |err: anyhow::Error| JudgeUnavailableError(format!("Không đọc được dữ liệu Jev: {err}"));
        let (key, broken) = self.key().await.map_err(storage_failed)?;
        if broken {
            return Err(JudgeUnavailableError(BROKEN_KEY.to_string()));
        }
        if key.is_empty() {
            return Err(JudgeUnavailableError(NO_KEY.to_string()));
        }
        let settings = self.settings().await.map_err(storage_failed)?;
        let used = self.today().await.map_err(storage_failed)?.tokens;
        if settings.daily_token_cap > 0 && used >= settings.daily_token_cap {
            return Err(JudgeUnavailableError(format!(
                "Đã dùng hết hạn mức {} token hôm nay ({}). Đổi hạn mức ở trang Jev hoặc chờ sang ngày mai.",
                dots(settings.daily_token_cap),
                dots(used)
            )));
        }
        let meter = Meter::new();
        let result = self
            .client
            .ask_many(
                &key,
                &settings.model,
                states,
                questions,
                timeout_s,
                self.concurrency,
                &meter,
            )
            .await;
        if let Err(err) = self.record(&meter, result.is_err()).await {
            tracing::warn!(error = %err, "jev could not record its usage");
        }
        result
    }

    /// What today used so far.
    pub async fn today(&self) -> anyhow::Result<UsageDay> {
        Ok(self.book().await?.remove(&self.day()).unwrap_or_default())
    }

    /// The last `days` days, newest first, today included even when nothing was used.
    pub async fn usage(&self, days: usize) -> anyhow::Result<Vec<Value>> {
        let book = self.book().await?;
        let mut names: Vec<String> = book.keys().cloned().collect();
        let today = self.day();
        if !book.contains_key(&today) {
            names.push(today);
        }
        names.sort_unstable_by(|a, b| b.cmp(a));
        names.truncate(days);
        Ok(names
            .iter()
            .map(|name| book.get(name).copied().unwrap_or_default().shown(name))
            .collect())
    }

    fn day(&self) -> String {
        Utc::now()
            .with_timezone(&self.zone)
            .date_naive()
            .format("%Y-%m-%d")
            .to_string()
    }

    async fn book(&self) -> anyhow::Result<BTreeMap<String, UsageDay>> {
        let raw = mapping(self.ctx.storage.get(USAGE_KEY).await?);
        Ok(raw
            .iter()
            .map(|(name, value)| {
                let found = value.as_object();
                let field = |k: &str| count(found.and_then(|m| m.get(k)), 0);
                (
                    name.clone(),
                    UsageDay {
                        calls: field("calls"),
                        tokens: field("tokens"),
                        errors: field("errors"),
                    },
                )
            })
            .collect())
    }

    async fn record(&self, meter: &Meter, failed: bool) -> anyhow::Result<()> {
        let _guard = self.writing.lock().await;
        let mut book = self.book().await?;
        let day = book.entry(self.day()).or_default();
        day.calls += meter.calls();
        day.tokens += meter.tokens();
        day.errors += i64::from(failed);
        let kept: Map<String, Value> = book
            .iter()
            .rev()
            .take(KEEP_DAYS)
            .map(|(name, d)| {
                (
                    name.clone(),
                    json!({ "calls": d.calls, "tokens": d.tokens, "errors": d.errors }),
                )
            })
            .collect();
        self.ctx.storage.put(USAGE_KEY, &Value::Object(kept)).await
    }

    /// The key, and whether a stored one no longer decrypts (the agent's secret key changed).
    async fn key(&self) -> anyhow::Result<(String, bool)> {
        let Some(Value::String(sealed)) = self.ctx.storage.get(KEY_RECORD).await? else {
            return Ok((String::new(), false));
        };
        Ok(match self.ctx.decrypt(&sealed) {
            Ok(key) => (key, false),
            Err(_) => (String::new(), true),
        })
    }

    async fn store_key(&self, key: &str) -> Result<(), SaveError> {
        if key.is_empty() {
            self.ctx
                .storage
                .delete(KEY_RECORD)
                .await
                .map_err(SaveError::Storage)?;
            return Ok(());
        }
        let sealed = self.ctx.encrypt(key).map_err(SaveError::Sealing)?;
        self.ctx
            .storage
            .put(KEY_RECORD, &Value::String(sealed))
            .await
            .map_err(SaveError::Storage)
    }
}

fn mapping(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// A non-negative integer, `default` for anything else.
fn count(value: Option<&Value>, default: i64) -> i64 {
    value
        .and_then(Value::as_i64)
        .filter(|n| *n >= 0)
        .unwrap_or(default)
}

/// `1234567` as `1.234.567`.
pub fn dots(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    if number < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// Shared handle used by the service and the routes.
pub type SharedRuntime = Arc<JevRuntime>;
