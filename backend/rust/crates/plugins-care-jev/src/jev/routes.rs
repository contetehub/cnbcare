//! The admin routes of the jev plugin, under `/v1/plugins/jev`: the settings (the key is only ever
//! written), a connection test and the usage of the last days.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::plugin::{JevRuntime, SaveError, MAX_DAILY_TOKENS, USD_PER_INPUT_TOKEN};

const NO_SEALING_KEY: &str = "Agent chưa có khóa bí mật để mã hóa (chạy bằng agent serve).";
const TEST_TIMEOUT_S: f64 = 15.0;
const TEST_TEXT: &str = "Kế hoạch tuần: tổng hợp báo cáo tiến độ dự án trước 17h thứ Sáu.";

type ApiError = (StatusCode, Json<Value>);
type ApiResult = Result<Json<Value>, ApiError>;

fn error(status: StatusCode, detail: impl Into<String>) -> ApiError {
    (status, Json(json!({ "detail": detail.into() })))
}

fn internal(err: anyhow::Error) -> ApiError {
    tracing::warn!(error = %err, "jev admin route failed");
    error(StatusCode::INTERNAL_SERVER_ERROR, "Không đọc được dữ liệu Jev.")
}

/// Body of `PATCH /settings`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    daily_token_cap: Option<i64>,
    /// Replaces the stored key; an empty string removes it.
    #[serde(default)]
    api_key: Option<String>,
}

fn model_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,63}$").expect("valid model pattern"))
}

impl SettingsBody {
    fn check(&self) -> Result<(), ApiError> {
        let invalid = |msg: &str| error(StatusCode::UNPROCESSABLE_ENTITY, msg);
        if let Some(model) = &self.model {
            if !model_pattern().is_match(model) {
                return Err(invalid("Tên model không hợp lệ."));
            }
        }
        if let Some(cap) = self.daily_token_cap {
            if !(0..=MAX_DAILY_TOKENS).contains(&cap) {
                return Err(invalid("Hạn mức token phải từ 0 đến 10.000.000.000."));
            }
        }
        if let Some(key) = &self.api_key {
            let trimmed = key.trim();
            if key.chars().count() > 500 || (!trimmed.is_empty() && trimmed.chars().count() < 8) {
                return Err(invalid("Khóa TypeSafe dài từ 8 đến 500 ký tự."));
            }
        }
        Ok(())
    }
}

async fn shown(runtime: &JevRuntime) -> ApiResult {
    let settings = runtime.settings().await.map_err(internal)?;
    let has_key = runtime.has_key().await.map_err(internal)?;
    let per_million = (USD_PER_INPUT_TOKEN * 1_000_000.0 * 1e6).round() / 1e6;
    Ok(Json(json!({
        "model": settings.model,
        "daily_token_cap": settings.daily_token_cap,
        "has_key": has_key,
        "usd_per_million_tokens": per_million,
    })))
}

async fn get_settings(State(runtime): State<Arc<JevRuntime>>) -> ApiResult {
    shown(&runtime).await
}

async fn patch_settings(
    State(runtime): State<Arc<JevRuntime>>,
    Json(body): Json<SettingsBody>,
) -> ApiResult {
    body.check()?;
    match runtime
        .save_settings(body.model, body.daily_token_cap, body.api_key)
        .await
    {
        Ok(()) => shown(&runtime).await,
        Err(SaveError::Sealing(err)) => {
            tracing::warn!(error = %err, "jev could not seal the TypeSafe key");
            Err(error(StatusCode::CONFLICT, NO_SEALING_KEY))
        }
        Err(SaveError::Storage(err)) => Err(internal(err)),
    }
}

async fn test_connection(State(runtime): State<Arc<JevRuntime>>) -> Json<Value> {
    let started = Instant::now();
    let state = json!({ "text": TEST_TEXT });
    let mut questions = Map::new();
    questions.insert(
        "states_a_price".to_string(),
        json!({ "type": "noul", "instructions": "Does the text state a price?" }),
    );
    match runtime
        .judge(std::slice::from_ref(&state), &questions, TEST_TIMEOUT_S)
        .await
    {
        Err(err) => Json(json!({ "ok": false, "ms": null, "message": err.0 })),
        Ok(answers) => {
            let chance = answers
                .first()
                .and_then(|a| a.pointer("/states_a_price/noul"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            Json(json!({
                "ok": true,
                "ms": started.elapsed().as_millis() as u64,
                "message": format!("Kết nối tốt (câu thử: khả năng có giá {chance:.2})."),
            }))
        }
    }
}

async fn get_usage(State(runtime): State<Arc<JevRuntime>>) -> ApiResult {
    let settings = runtime.settings().await.map_err(internal)?;
    let today = runtime.today().await.map_err(internal)?;
    let days = runtime.usage(7).await.map_err(internal)?;
    Ok(Json(json!({
        "daily_token_cap": settings.daily_token_cap,
        "used_today": today.tokens,
        "days": days,
    })))
}

/// The admin router of the plugin.
pub fn jev_routes(runtime: Arc<JevRuntime>) -> Router {
    Router::new()
        .route("/settings", get(get_settings).patch(patch_settings))
        .route("/test", post(test_connection))
        .route("/usage", get(get_usage))
        .with_state(runtime)
}
