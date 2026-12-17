//! The ten CRM automation rules and the configuration the engine reads.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/rules.py`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crm_contracts::common::JsonObject;
use crm_contracts::crm::{RuleKey, TaskPriority};

/// Protocol of the sessions that start the D+1 / D+3 / D+7 care chain and D+30 recommendation.
pub const LASER_PROTOCOL_ID: &str = "laser-co2";

/// The ten automation rules in canonical order (`manual` is a staff task, not a rule).
pub const AUTOMATION_RULE_KEYS: [RuleKey; 10] = [
    RuleKey::D1,
    RuleKey::D3,
    RuleKey::D7,
    RuleKey::Due,
    RuleKey::Overdue,
    RuleKey::NoShow,
    RuleKey::Abandoned,
    RuleKey::Dormant90,
    RuleKey::Dormant180,
    RuleKey::Birthday,
];

/// Rules driven by a post-procedure protocol chain.
pub const PROTOCOL_RULE_KEYS: [RuleKey; 3] = [RuleKey::D1, RuleKey::D3, RuleKey::D7];

/// Rules suppressed when `patient.marketing_opt_out == true`.
pub const MARKETING_RULE_KEYS: [RuleKey; 3] = [
    RuleKey::Dormant90,
    RuleKey::Dormant180,
    RuleKey::Birthday,
];

/// One automation rule as the engine needs it (row of `clinic.crm_rule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleConfig {
    pub key: RuleKey,
    pub name: String,
    pub trigger: String,
    pub delay_days: i32,
    pub suggested_action: String,
    pub priority: TaskPriority,
    pub active: bool,
    pub protocol: Option<String>,
    pub marketing: bool,
}

fn make_default_row(
    key: RuleKey,
    name: &str,
    trigger: &str,
    delay_days: i32,
    suggested_action: &str,
    priority: TaskPriority,
) -> RuleConfig {
    RuleConfig {
        key,
        name: name.to_string(),
        trigger: trigger.to_string(),
        delay_days,
        suggested_action: suggested_action.to_string(),
        priority,
        active: true,
        protocol: if PROTOCOL_RULE_KEYS.contains(&key) {
            Some(LASER_PROTOCOL_ID.to_string())
        } else {
            None
        },
        marketing: MARKETING_RULE_KEYS.contains(&key),
    }
}

/// The ten default automation rules seeded into `clinic.crm_rule` for every clinic.
pub fn default_rules() -> Vec<RuleConfig> {
    vec![
        make_default_row(
            RuleKey::D1,
            "Sau thủ thuật D+1",
            "session_completed",
            1,
            "Hỏi tình trạng sau thủ thuật",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::D3,
            "D+3 cần ảnh",
            "session_completed",
            3,
            "Mời gửi cập nhật/ảnh có đồng ý qua Patient Mobile",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::D7,
            "D+7 bác sĩ review",
            "session_completed",
            7,
            "Chuyển bác sĩ xem ảnh và phản hồi",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::Due,
            "Đến hạn tái khám",
            "expected_visit",
            0,
            "Xác nhận kế hoạch tái khám",
            TaskPriority::Normal,
        ),
        make_default_row(
            RuleKey::Overdue,
            "Quá hạn tái khám",
            "expected_visit",
            1,
            "Hỏi trở ngại và hỗ trợ đặt lại lịch",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::NoShow,
            "Vắng/hủy chưa đặt lại",
            "appointment_missed",
            1,
            "Liên hệ hỗ trợ chọn lịch mới",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::Abandoned,
            "Nguy cơ bỏ liệu trình",
            "remaining_sessions",
            45,
            "Trao đổi về các buổi còn lại",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::Dormant90,
            "90 ngày chưa quay lại",
            "last_visit",
            90,
            "Hỏi thăm nhu cầu chăm sóc",
            TaskPriority::Normal,
        ),
        make_default_row(
            RuleKey::Dormant180,
            "180 ngày chưa quay lại",
            "last_visit",
            180,
            "Chăm sóc lại khách cũ",
            TaskPriority::High,
        ),
        make_default_row(
            RuleKey::Birthday,
            "Sinh nhật trong tuần",
            "birthday",
            7,
            "Chúc mừng sinh nhật, không gửi tự động",
            TaskPriority::Low,
        ),
    ]
}

/// Look up the default configuration for a single automation rule.
pub fn default_rule(key: RuleKey) -> Option<RuleConfig> {
    default_rules().into_iter().find(|r| r.key == key)
}

/// `conditions` JSONB payload of a rule (`protocol` / `marketing`).
pub fn conditions_of(rule: &RuleConfig) -> JsonObject {
    let mut conditions = JsonObject::new();
    if let Some(ref protocol) = rule.protocol {
        conditions.insert("protocol".to_string(), Value::String(protocol.clone()));
    }
    if rule.marketing {
        conditions.insert("marketing".to_string(), Value::Bool(true));
    }
    conditions
}

/// Build a [`RuleConfig`] from a stored `clinic.crm_rule` row.
#[allow(clippy::too_many_arguments)]
pub fn rule_from_row(
    key: RuleKey,
    name: String,
    trigger: String,
    delay_days: i32,
    suggested_action: String,
    priority: TaskPriority,
    active: bool,
    conditions: &JsonObject,
) -> RuleConfig {
    let protocol = conditions
        .get("protocol")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let marketing = conditions
        .get("marketing")
        .map(|v| match v {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
            Value::Null => false,
        })
        .unwrap_or(false);
    RuleConfig {
        key,
        name,
        trigger,
        delay_days,
        suggested_action,
        priority,
        active,
        protocol,
        marketing,
    }
}

/// Convert any JSON value into a plain [`JsonObject`] (non-object becomes empty).
pub fn json_object(value: &Value) -> JsonObject {
    match value {
        Value::Object(map) => map.clone(),
        _ => JsonObject::new(),
    }
}
