//! Address book (`contact:<account>:<user>`) and group metadata (`group:<account>:<thread>`).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use zalo_crypto_store::{Store, MAX_LIST};
use zalo_domain::{ContactOut, GroupOut};

pub const CONTACT: &str = "contact:";
pub const GROUP: &str = "group:";

const MAX_DESCRIPTION_CHARS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredContact {
    #[serde(default)]
    display_name: String,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    #[serde(default)]
    message_count: u64,
}

fn prefix(kind: &str, account_id: Option<&str>) -> String {
    match account_id {
        Some(id) if !id.is_empty() => format!("{kind}{id}:"),
        _ => kind.to_string(),
    }
}

fn split_key(key: &str, kind: &str) -> (String, String) {
    let rest = key.strip_prefix(kind).unwrap_or(key);
    match rest.split_once(':') {
        Some((account_id, item)) => (account_id.to_string(), item.to_string()),
        None => (rest.to_string(), String::new()),
    }
}

fn value_as_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn parse_group_record(value: Option<&Value>) -> (String, String, bool) {
    match value {
        Some(Value::String(name)) => (name.clone(), String::new(), false),
        Some(Value::Object(map)) => (
            value_as_string(map.get("name")),
            value_as_string(map.get("description")),
            map.get("report_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
        _ => (String::new(), String::new(), false),
    }
}

#[derive(Clone)]
pub struct ContactBook {
    storage: Store,
}

impl ContactBook {
    pub fn new(storage: Store) -> Self {
        Self { storage }
    }

    pub async fn record(
        &self,
        account_id: &str,
        user_id: &str,
        display_name: &str,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        if user_id.is_empty() {
            return Ok(());
        }
        let key = format!("{CONTACT}{account_id}:{user_id}");
        let found = self.storage.get(&key).await?;
        let contact = match found {
            Some(val @ Value::Object(_)) => {
                let mut existing: StoredContact = serde_json::from_value(val)
                    .map_err(|err| format!("invalid contact record for '{key}': {err}"))?;
                existing.last_seen = now;
                existing.message_count = existing.message_count.saturating_add(1);
                if !display_name.is_empty() {
                    existing.display_name = display_name.to_string();
                }
                existing
            }
            _ => StoredContact {
                display_name: display_name.to_string(),
                first_seen: now,
                last_seen: now,
                message_count: 1,
            },
        };
        let encoded = serde_json::to_value(&contact)
            .map_err(|err| format!("failed to serialize contact record: {err}"))?;
        self.storage.put(&key, &encoded).await
    }

    pub async fn delete(&self, account_id: &str, user_id: &str) -> Result<bool, String> {
        self.storage
            .delete(&format!("{CONTACT}{account_id}:{user_id}"))
            .await
    }

    pub async fn names<I, S>(
        &self,
        account_id: &str,
        user_ids: I,
    ) -> Result<HashMap<String, String>, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let wanted: HashSet<String> = user_ids
            .into_iter()
            .map(|id| id.as_ref().to_string())
            .collect();
        let mut found = HashMap::new();
        let rows = self
            .storage
            .list(&prefix(CONTACT, Some(account_id)), MAX_LIST)
            .await?;
        for (key, value) in rows {
            let (_, user_id) = split_key(&key, CONTACT);
            if !wanted.contains(&user_id) {
                continue;
            }
            let contact: StoredContact = serde_json::from_value(value)
                .map_err(|err| format!("invalid contact record for '{key}': {err}"))?;
            if !contact.display_name.is_empty() {
                found.insert(user_id, contact.display_name);
            }
        }
        Ok(found)
    }

    pub async fn list(
        &self,
        account_id: Option<&str>,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ContactOut>, String> {
        let needle = query.trim().to_lowercase();
        let rows = self
            .storage
            .list(&prefix(CONTACT, account_id), MAX_LIST)
            .await?;
        let mut found = Vec::with_capacity(rows.len());
        for (key, value) in rows {
            let (owner, user_id) = split_key(&key, CONTACT);
            let contact: StoredContact = serde_json::from_value(value)
                .map_err(|err| format!("invalid contact record for '{key}': {err}"))?;
            if !needle.is_empty()
                && !contact.display_name.to_lowercase().contains(&needle)
                && !user_id.to_lowercase().contains(&needle)
            {
                continue;
            }
            found.push(ContactOut {
                account_id: owner,
                user_id,
                display_name: contact.display_name,
                first_seen: contact.first_seen,
                last_seen: contact.last_seen,
                message_count: contact.message_count,
            });
        }
        found.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        Ok(found.into_iter().skip(offset).take(limit).collect())
    }
}

#[derive(Clone)]
pub struct GroupNames {
    storage: Store,
}

impl GroupNames {
    pub fn new(storage: Store) -> Self {
        Self { storage }
    }

    pub async fn get(&self, account_id: &str, thread_id: &str) -> Result<Option<String>, String> {
        let value = self
            .storage
            .get(&format!("{GROUP}{account_id}:{thread_id}"))
            .await?;
        let (name, _, _) = parse_group_record(value.as_ref());
        Ok(if name.is_empty() { None } else { Some(name) })
    }

    pub async fn set(
        &self,
        account_id: &str,
        thread_id: &str,
        name: &str,
        description_hint: &str,
    ) -> Result<(), String> {
        let key = format!("{GROUP}{account_id}:{thread_id}");
        let existing = self.storage.get(&key).await?;
        let (existing_name, existing_desc, existing_enabled) =
            parse_group_record(existing.as_ref());
        let trimmed_name = name.trim();
        let final_name = if trimmed_name.is_empty() {
            existing_name
        } else {
            trimmed_name.to_string()
        };
        let hint = description_hint.trim();
        let final_desc = if !existing_desc.is_empty() {
            existing_desc
        } else if !hint.is_empty() {
            truncate_chars(hint, MAX_DESCRIPTION_CHARS)
        } else {
            String::new()
        };
        let record = json!({
            "name": final_name,
            "description": final_desc,
            "report_enabled": existing_enabled,
        });
        self.storage.put(&key, &record).await
    }

    pub async fn update_meta(
        &self,
        account_id: &str,
        thread_id: &str,
        description: Option<&str>,
        report_enabled: Option<bool>,
    ) -> Result<Option<GroupOut>, String> {
        let key = format!("{GROUP}{account_id}:{thread_id}");
        let existing = self.storage.get(&key).await?;
        if existing.is_none() {
            return Ok(None);
        }
        let (name, existing_desc, existing_enabled) = parse_group_record(existing.as_ref());
        let final_desc = match description {
            Some(desc) => truncate_chars(desc.trim(), MAX_DESCRIPTION_CHARS),
            None => existing_desc,
        };
        let final_enabled = report_enabled.unwrap_or(existing_enabled);
        let record = json!({
            "name": name,
            "description": final_desc,
            "report_enabled": final_enabled,
        });
        self.storage.put(&key, &record).await?;
        Ok(Some(GroupOut {
            account_id: account_id.to_string(),
            thread_id: thread_id.to_string(),
            name,
            description: final_desc,
            report_enabled: final_enabled,
        }))
    }

    pub async fn list(
        &self,
        account_id: Option<&str>,
        report_only: bool,
    ) -> Result<Vec<GroupOut>, String> {
        let rows = self
            .storage
            .list(&prefix(GROUP, account_id), MAX_LIST)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (key, value) in rows {
            let (owner, thread_id) = split_key(&key, GROUP);
            let (name, description, report_enabled) = parse_group_record(Some(&value));
            if report_only && !report_enabled {
                continue;
            }
            out.push(GroupOut {
                account_id: owner,
                thread_id,
                name,
                description,
                report_enabled,
            });
        }
        out.sort_by(|a, b| {
            let a_empty = u8::from(a.name.is_empty());
            let b_empty = u8::from(b.name.is_empty());
            a_empty
                .cmp(&b_empty)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.thread_id.cmp(&b.thread_id))
        });
        Ok(out)
    }
}

/// Extracts the group name from a zca-js `getGroupInfo` response (`gridInfoMap[<id>].name`).
pub fn group_name(info: &Map<String, Value>, thread_id: &str) -> Option<String> {
    let from_grid = info
        .get("gridInfoMap")
        .and_then(Value::as_object)
        .and_then(|grid| grid.get(thread_id))
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    let raw = from_grid.or_else(|| info.get("name").and_then(Value::as_str))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
