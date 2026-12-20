//! Settings validation, sealed embedding API key persistence (`KEY_RECORD`),
//! and `SETTINGS_KEY` storage updates for the knowledge admin API.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use plugin_knowledge::{
    default_settings, KnowledgeRuntime, KEY_RECORD, MAX_CHAR_BUDGET, SETTINGS_KEY,
};

pub const DERIVED_EMBEDDING_FIELDS: &[&str] =
    &["api_key", "has_key", "chunks_without_vector", "origin"];
pub const JUDGE_LEVELS: &[&str] = &["strict", "medium", "loose"];
pub const NO_SEALING_KEY: &str = "Agent chưa có khóa bí mật để mã hóa (chạy bằng agent serve).";
pub const NORMALISED_WITHIN: f64 = 0.01;
pub const TEST_EMBEDDING_TIMEOUT_S: f64 = 15.0;

fn url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^https?://\S+$").expect("valid url regex"))
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("{0}")]
    Validation(String),
    #[error("{NO_SEALING_KEY}")]
    NoSealingKey,
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Validates a `PATCH /settings` JSON object against the server-side limits.
pub fn validate_settings(body: &Value) -> Result<(), SettingsError> {
    let Some(root) = body.as_object() else {
        return Err(SettingsError::Validation(
            "Dữ liệu cài đặt phải là đối tượng JSON.".to_string(),
        ));
    };

    if let Some(emb) = root.get("embedding").and_then(Value::as_object) {
        check_embedding(emb)?;
    }
    if let Some(judging) = root.get("judging").and_then(Value::as_object) {
        check_judging(judging)?;
    }
    if let Some(answer) = root.get("answer").and_then(Value::as_object) {
        check_answer(answer)?;
    }
    if let Some(search) = root.get("search").and_then(Value::as_object) {
        check_search(search)?;
    }

    Ok(())
}

fn check_embedding(values: &Map<String, Value>) -> Result<(), SettingsError> {
    if let Some(base_url) = values.get("base_url").filter(|v| !v.is_null()) {
        let ok = base_url.as_str().is_some_and(|s| {
            s.is_empty() || (s.chars().count() <= 500 && url_regex().is_match(s))
        });
        if !ok {
            return Err(SettingsError::Validation(
                "Địa chỉ phải bắt đầu bằng http:// hoặc https://.".to_string(),
            ));
        }
    }

    if let Some(model) = values.get("model").filter(|v| !v.is_null()) {
        let ok = model
            .as_str()
            .is_some_and(|s| (1..=200).contains(&s.trim().chars().count()));
        if !ok {
            return Err(SettingsError::Validation(
                "Tên model dài từ 1 đến 200 ký tự.".to_string(),
            ));
        }
    }

    if let Some(dimensions) = values.get("dimensions").filter(|v| !v.is_null()) {
        let ok = dimensions
            .as_i64()
            .is_some_and(|d| (32..=4096).contains(&d));
        if !ok {
            return Err(SettingsError::Validation(
                "Số chiều phải từ 32 đến 4096.".to_string(),
            ));
        }
    }

    for prefix in ["query_prefix", "document_prefix"] {
        if let Some(given) = values.get(prefix).filter(|v| !v.is_null()) {
            let ok = given.as_str().is_some_and(|s| s.chars().count() <= 500);
            if !ok {
                return Err(SettingsError::Validation(
                    "Câu dẫn dài tối đa 500 ký tự.".to_string(),
                ));
            }
        }
    }

    if let Some(key) = values.get("api_key").filter(|v| !v.is_null()) {
        let ok = key.as_str().is_some_and(|s| {
            s.is_empty() || (8..=500).contains(&s.trim().chars().count())
        });
        if !ok {
            return Err(SettingsError::Validation(
                "Khóa API dài từ 8 đến 500 ký tự.".to_string(),
            ));
        }
    }

    Ok(())
}

fn check_judging(values: &Map<String, Value>) -> Result<(), SettingsError> {
    if let Some(enabled) = values.get("enabled") {
        if !enabled.is_boolean() {
            return Err(SettingsError::Validation(
                "Bật/tắt bộ chấm phải là true hoặc false.".to_string(),
            ));
        }
    }
    if let Some(level) = values.get("level") {
        let ok = level
            .as_str()
            .is_some_and(|s| JUDGE_LEVELS.contains(&s));
        if !ok {
            return Err(SettingsError::Validation(
                "Mức chặt phải là strict, medium hoặc loose.".to_string(),
            ));
        }
    }
    Ok(())
}

fn check_answer(values: &Map<String, Value>) -> Result<(), SettingsError> {
    if let Some(graph) = values.get("graph") {
        let ok = graph.as_str().is_some_and(|s| s == "off" || s == "on");
        if !ok {
            return Err(SettingsError::Validation(
                "Trả lời có kiểm phải là off hoặc on.".to_string(),
            ));
        }
    }
    if let Some(reply) = values.get("unsure_reply").filter(|v| !v.is_null()) {
        let ok = reply
            .as_str()
            .is_some_and(|s| (1..=500).contains(&s.trim().chars().count()));
        if !ok {
            return Err(SettingsError::Validation(
                "Câu khi không chắc dài từ 1 đến 500 ký tự.".to_string(),
            ));
        }
    }
    Ok(())
}

fn check_search(values: &Map<String, Value>) -> Result<(), SettingsError> {
    if let Some(results) = values.get("results") {
        let ok = results.as_i64().is_some_and(|r| (1..=20).contains(&r));
        if !ok {
            return Err(SettingsError::Validation(
                "Số kết quả phải từ 1 đến 20.".to_string(),
            ));
        }
    }
    if let Some(budget) = values.get("char_budget").filter(|v| !v.is_null()) {
        let ok = budget
            .as_i64()
            .is_some_and(|b| (500..=(MAX_CHAR_BUDGET as i64)).contains(&b));
        if !ok {
            return Err(SettingsError::Validation(format!(
                "Ngân sách ký tự phải từ 500 đến {MAX_CHAR_BUDGET}."
            )));
        }
    }
    Ok(())
}

/// Applies a validated settings patch: seals `api_key` into `KEY_RECORD` via `ctx.encrypt`
/// (or removes it when empty), writes `SETTINGS_KEY` to `ctx.storage`, and calls `runtime.changed()`.
pub async fn save_settings(
    runtime: &KnowledgeRuntime,
    patch: &Value,
) -> Result<Value, SettingsError> {
    validate_settings(patch)?;

    let mut changed = runtime.settings().await?;
    let base = default_settings(&runtime.ctx.config);
    let patch_map = patch.as_object().expect("validated object above");

    let reset_embedding = patch_map
        .get("reset")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("embedding")));

    for (group, given) in patch_map {
        if group == "reset" || group == "benchmark_mode" {
            continue;
        }
        let Some(given_map) = given.as_object() else {
            continue;
        };
        if given_map.is_empty() {
            continue;
        }
        let Some(target_group) = changed.get_mut(group).and_then(Value::as_object_mut) else {
            continue;
        };

        for (k, v) in given_map {
            if !DERIVED_EMBEDDING_FIELDS.contains(&k.as_str()) {
                target_group.insert(k.clone(), v.clone());
            }
        }

        // `origin` from the client is dropped above (DERIVED_EMBEDDING_FIELDS); the server decides it.
        if group == "answer" {
            target_group.insert("origin".to_string(), Value::String("saved".to_string()));
        }

        if group == "embedding" {
            target_group.insert("origin".to_string(), Value::String("saved".to_string()));
            if let Some(raw_key) = given_map.get("api_key").and_then(Value::as_str) {
                store_embedding_key(runtime, raw_key.trim()).await?;
            }
        }
    }

    if let Some(bm) = patch_map.get("benchmark_mode") {
        let enabled = match bm {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            Value::String(s) => !s.is_empty(),
            _ => false,
        };
        if let Some(obj) = changed.as_object_mut() {
            obj.insert("benchmark_mode".to_string(), Value::Bool(enabled));
        }
    }

    if reset_embedding {
        if let (Some(obj), Some(base_emb)) = (changed.as_object_mut(), base.get("embedding")) {
            obj.insert("embedding".to_string(), base_emb.clone());
        }
    }

    let mut stored = changed.clone();
    if let Some(emb) = stored.get_mut("embedding").and_then(Value::as_object_mut) {
        emb.remove("has_key");
    }

    runtime.ctx.storage.put(SETTINGS_KEY, &stored).await?;
    runtime.changed();

    settings_with_counts(runtime)
        .await
        .map_err(SettingsError::Internal)
}

async fn store_embedding_key(
    runtime: &KnowledgeRuntime,
    key: &str,
) -> Result<(), SettingsError> {
    if key.is_empty() {
        runtime.ctx.storage.delete(KEY_RECORD).await?;
        return Ok(());
    }
    if runtime.ctx.secret_key_hex.trim().is_empty() {
        return Err(SettingsError::NoSealingKey);
    }
    let sealed = runtime
        .ctx
        .encrypt(key)
        .map_err(|_| SettingsError::NoSealingKey)?;
    runtime
        .ctx
        .storage
        .put(KEY_RECORD, &Value::String(sealed))
        .await?;
    Ok(())
}

/// Returns current settings with `embedding.chunks_without_vector` populated from `embedder.status()`.
pub async fn settings_with_counts(runtime: &KnowledgeRuntime) -> anyhow::Result<Value> {
    let mut settings = runtime.settings().await?;
    let status = runtime.embedder.status().await?;
    if let Some(emb) = settings.get_mut("embedding").and_then(Value::as_object_mut) {
        emb.insert(
            "chunks_without_vector".to_string(),
            Value::from(status.missing),
        );
    }
    Ok(settings)
}
