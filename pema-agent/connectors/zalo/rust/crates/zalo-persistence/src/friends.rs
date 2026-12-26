//! Pending friend requests (`friend-request:<account>:<uid>`), bridge event handler,
//! and periodic auto-accept sweep for personal Zalo accounts.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::{debug, info, warn};
use zalo_bridge_api::BridgeAccountApi;
use zalo_crypto_store::{Store, MAX_LIST};
use zalo_domain::{AccountConfig, FriendRequestOut};

pub const REQUEST: &str = "friend-request:";
pub const SWEEP_EVERY_S: u64 = 30;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredRequest {
    #[serde(default)]
    message: String,
    #[serde(default)]
    sender_name: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
    received_at: DateTime<Utc>,
}

fn request_key(account_id: &str, from_uid: &str) -> String {
    format!("{REQUEST}{account_id}:{from_uid}")
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn extract_profile(info: &Map<String, Value>) -> (Option<String>, Option<String>) {
    let Some(profiles) = info.get("changed_profiles").and_then(Value::as_object) else {
        return (None, None);
    };
    let Some(first) = profiles.values().next().and_then(Value::as_object) else {
        return (None, None);
    };
    let name = non_empty_str(first.get("displayName"))
        .or_else(|| non_empty_str(first.get("zaloName")))
        .map(str::to_string);
    let avatar = non_empty_str(first.get("avatar")).map(str::to_string);
    (name, avatar)
}

#[derive(Clone)]
pub struct FriendRequests {
    storage: Store,
}

impl FriendRequests {
    pub fn new(storage: Store) -> Self {
        Self { storage }
    }

    pub async fn put(
        &self,
        account_id: &str,
        from_uid: &str,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let row = StoredRequest {
            message: message.to_string(),
            sender_name: None,
            avatar_url: None,
            received_at: now,
        };
        let encoded = serde_json::to_value(&row)
            .map_err(|err| format!("failed to serialize friend request: {err}"))?;
        self.storage
            .put(&request_key(account_id, from_uid), &encoded)
            .await
    }

    pub async fn set_profile(
        &self,
        account_id: &str,
        from_uid: &str,
        sender_name: Option<String>,
        avatar_url: Option<String>,
    ) -> Result<(), String> {
        let key = request_key(account_id, from_uid);
        let found = self.storage.get(&key).await?;
        let Some(val @ Value::Object(_)) = found else {
            return Ok(());
        };
        let mut row: StoredRequest = serde_json::from_value(val)
            .map_err(|err| format!("invalid friend request record for '{key}': {err}"))?;
        row.sender_name = sender_name;
        row.avatar_url = avatar_url;
        let encoded = serde_json::to_value(&row)
            .map_err(|err| format!("failed to serialize friend request: {err}"))?;
        self.storage.put(&key, &encoded).await
    }

    pub async fn delete(&self, account_id: &str, from_uid: &str) -> Result<bool, String> {
        self.storage
            .delete(&request_key(account_id, from_uid))
            .await
    }

    pub async fn list(&self, account_id: &str) -> Result<Vec<FriendRequestOut>, String> {
        let prefix = request_key(account_id, "");
        let rows = self.storage.list(&prefix, MAX_LIST).await?;
        let mut out = Vec::with_capacity(rows.len());
        for (key, value) in rows {
            let from_uid = key.strip_prefix(&prefix).unwrap_or(&key).to_string();
            let row: StoredRequest = serde_json::from_value(value)
                .map_err(|err| format!("invalid friend request record for '{key}': {err}"))?;
            out.push(FriendRequestOut {
                from_uid,
                message: row.message,
                sender_name: row.sender_name,
                avatar_url: row.avatar_url,
                received_at: row.received_at,
            });
        }
        out.sort_by(|a, b| b.received_at.cmp(&a.received_at));
        Ok(out)
    }

    pub async fn waiting_since(
        &self,
        account_id: &str,
        cutoff: DateTime<Utc>,
    ) -> Result<Vec<FriendRequestOut>, String> {
        let mut due: Vec<FriendRequestOut> = self
            .list(account_id)
            .await?
            .into_iter()
            .filter(|r| r.received_at <= cutoff)
            .collect();
        due.sort_by(|a, b| a.received_at.cmp(&b.received_at));
        Ok(due)
    }
}

pub async fn handle_friend_event(
    requests: &FriendRequests,
    account_id: &str,
    event: &Map<String, Value>,
    api: Option<&BridgeAccountApi>,
    now: DateTime<Utc>,
) {
    let kind = event.get("kind").and_then(Value::as_str);
    let data = event.get("data").and_then(Value::as_object);

    if kind == Some("request") {
        let is_self = event
            .get("is_self")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let from_uid = data.and_then(|d| non_empty_str(d.get("fromUid")));
        let Some(from_uid) = from_uid else {
            return;
        };
        if is_self {
            return;
        }
        let message = data
            .and_then(|d| non_empty_str(d.get("message")))
            .unwrap_or("");
        if let Err(err) = requests.put(account_id, from_uid, message, now).await {
            warn!(
                account_id = %account_id,
                "failed to persist friend request: {}",
                err
            );
            return;
        }
        info!("personal account {} has a new friend request", account_id);

        let Some(api) = api else {
            return;
        };
        match api.get_user_info(from_uid).await {
            Ok(info_map) => {
                let (name, avatar) = extract_profile(&info_map);
                if name.is_some() || avatar.is_some() {
                    if let Err(err) = requests
                        .set_profile(account_id, from_uid, name, avatar)
                        .await
                    {
                        warn!(
                            account_id = %account_id,
                            "failed to update friend request profile: {}",
                            err
                        );
                    }
                }
            }
            Err(err) => {
                info!(
                    "personal account {}: no profile for a friend request ({})",
                    account_id, err.kind
                );
            }
        }
        return;
    }

    let resolved = match kind {
        Some("add") => non_empty_str(event.get("thread_id")),
        Some("reject_request" | "undo_request") => {
            data.and_then(|d| non_empty_str(d.get("fromUid")))
        }
        _ => None,
    };

    if let Some(uid) = resolved {
        if let Err(err) = requests.delete(account_id, uid).await {
            warn!(
                account_id = %account_id,
                "failed to delete resolved friend request: {}",
                err
            );
        }
    } else {
        debug!(
            "personal account {}: friend event {:?} needs nothing",
            account_id, kind
        );
    }
}

pub async fn auto_accept_round(
    requests: &FriendRequests,
    running: &[(AccountConfig, BridgeAccountApi)],
    now: DateTime<Utc>,
) {
    for (account, api) in running {
        if !account.auto_accept_friends {
            continue;
        }
        let cutoff = now - Duration::minutes(i64::from(account.auto_accept_friend_delay_minutes));
        let due = match requests.waiting_since(&account.id, cutoff).await {
            Ok(list) => list,
            Err(err) => {
                warn!(
                    "personal account {}: failed to read pending friend requests ({})",
                    account.id, err
                );
                continue;
            }
        };
        for request in due {
            if let Err(err) = api.accept_friend_request(&request.from_uid).await {
                warn!(
                    "personal account {}: auto-accept failed ({}); tried again next round",
                    account.id, err.kind
                );
                continue;
            }
            if let Err(err) = requests.delete(&account.id, &request.from_uid).await {
                warn!(
                    "personal account {}: failed to clear accepted friend request ({})",
                    account.id, err
                );
            }
            info!(
                "personal account {} accepted a friend request by itself",
                account.id
            );
        }
    }
}
