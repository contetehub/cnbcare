//! Delivery/seen receipt parameters and group reply quote extraction from raw `zca-js` data.

use serde_json::{json, Map, Value};

fn text_of(value: Option<&Value>, default: &str) -> String {
    match value {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn number_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|f| f.trunc() as i64)
            .unwrap_or(0),
        _ => 0,
    }
}

/// Build the 9-field `zca-js` item for `sendDeliveredEvent` / `sendSeenEvent`,
/// or `None` when required IDs (`msgId`, `uidFrom`, `idTo`) are missing.
pub fn receipt_params(raw: &Map<String, Value>) -> Option<Value> {
    let msg_id = text_of(raw.get("msgId"), "");
    let uid_from = text_of(raw.get("uidFrom"), "");
    let id_to = text_of(raw.get("idTo"), "");
    if msg_id.is_empty() || uid_from.is_empty() || id_to.is_empty() {
        return None;
    }
    let cli_msg_id = {
        let candidate = text_of(raw.get("cliMsgId"), "");
        if candidate.is_empty() {
            msg_id.clone()
        } else {
            candidate
        }
    };
    let ts = match raw.get("ts") {
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Value::Number(n.clone()),
        _ => Value::Number(0.into()),
    };
    Some(json!({
        "msgId": msg_id,
        "cliMsgId": cli_msg_id,
        "uidFrom": uid_from,
        "idTo": id_to,
        "msgType": text_of(raw.get("msgType"), "webchat"),
        "st": number_of(raw.get("st")),
        "at": number_of(raw.get("at")),
        "cmd": number_of(raw.get("cmd")),
        "ts": ts,
    }))
}

/// `zca-js` refuses to quote a poll or a `webchat` message whose content is not text.
pub fn quotable(msg_type: &str, content: Option<&Value>) -> bool {
    if msg_type == "group.poll" {
        return false;
    }
    !(msg_type == "webchat" && !matches!(content, Some(Value::String(_))))
}

fn ts_to_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 {
                    let normalized = if f == 0.0 { 0.0 } else { f };
                    format!("{normalized:.0}")
                } else {
                    n.to_string()
                }
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

fn ttl_of(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Number(n)) => {
            if n.is_i64() || n.is_u64() {
                Value::Number(n.clone())
            } else if let Some(f) = n.as_f64() {
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= (i64::MIN as f64)
                    && f <= (i64::MAX as f64)
                {
                    Value::Number((f as i64).into())
                } else {
                    Value::Number(n.clone())
                }
            } else {
                Value::Number(0.into())
            }
        }
        _ => Value::Number(0.into()),
    }
}

fn as_str(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

/// Build the `zca-js` `SendMessageQuote` object for a received group message,
/// or `None` when not in a group, unquotable, or missing required identifiers.
pub fn quote_from(raw: &Map<String, Value>, is_group: bool) -> Option<Value> {
    if !is_group {
        return None;
    }
    let msg_type = as_str(raw.get("msgType"));
    if msg_type.is_empty() || !quotable(msg_type, raw.get("content")) {
        return None;
    }
    let ts = ts_to_string(raw.get("ts"));
    let msg_id = as_str(raw.get("msgId"));
    let cli_msg_id = as_str(raw.get("cliMsgId"));
    let uid_from = as_str(raw.get("uidFrom"));
    if ts.is_empty() || msg_id.is_empty() || cli_msg_id.is_empty() || uid_from.is_empty() {
        return None;
    }

    let mut quote = Map::new();
    if let Some(content) = raw.get("content") {
        quote.insert("content".to_string(), content.clone());
    }
    quote.insert("msgType".to_string(), Value::String(msg_type.to_string()));
    if let Some(property_ext) = raw.get("propertyExt") {
        quote.insert("propertyExt".to_string(), property_ext.clone());
    }
    quote.insert("uidFrom".to_string(), Value::String(uid_from.to_string()));
    quote.insert("msgId".to_string(), Value::String(msg_id.to_string()));
    quote.insert(
        "cliMsgId".to_string(),
        Value::String(cli_msg_id.to_string()),
    );
    quote.insert("ts".to_string(), Value::String(ts));
    quote.insert("ttl".to_string(), ttl_of(raw.get("ttl")));
    Some(Value::Object(quote))
}
