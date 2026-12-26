use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

pub const MAX_KEY_CHARS: usize = 300;
pub const MAX_VALUE_BYTES: usize = 256 * 1024;
pub const MAX_LIST: usize = 1000;

const PAST_ANY_KEY: &str = "\u{10ffff}";
const UPSERT_SQL: &str =
    "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value";

fn check_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.chars().count() > MAX_KEY_CHARS || key.contains('\0') {
        return Err(format!(
            "a key has 1 to {MAX_KEY_CHARS} characters and no NUL"
        ));
    }
    Ok(())
}

fn encode_value(key: &str, value: &Value) -> Result<String, String> {
    check_key(key)?;
    if value.is_null() {
        return Err("store a value, not None; delete the key instead".to_string());
    }
    let data = serde_json::to_string(value)
        .map_err(|err| format!("failed to serialize store value: {err}"))?;
    if data.contains('\0') || data.contains("\\u0000") {
        return Err("a stored value may not contain the NUL character".to_string());
    }
    if data.len() > MAX_VALUE_BYTES {
        return Err(format!(
            "a stored value may have at most {MAX_VALUE_BYTES} bytes as JSON"
        ));
    }
    Ok(data)
}

/// What [`Store::append_once`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appended {
    /// The marker was already there; nothing was written.
    Duplicate,
    /// The rows are committed; `dropped` older rows made room for them.
    Stored { dropped: usize },
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Option<Connection>>>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("failed to create store directory: {err}"))?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|err| format!("failed to open sqlite store: {err}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;",
        )
        .map_err(|err| format!("failed to initialize sqlite store: {err}"))?;

        Ok(Self {
            conn: Arc::new(Mutex::new(Some(conn))),
        })
    }

    pub fn close(&self) {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = guard.take() {
            let _ = conn.close();
        }
    }

    pub async fn get(&self, key: &str) -> Result<Option<Value>, String> {
        check_key(key)?;
        let key = key.to_string();
        let conn = Arc::clone(&self.conn);

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            let db = guard.as_ref().ok_or_else(|| "store is closed".to_string())?;
            let raw: Option<String> = db
                .query_row("SELECT value FROM kv WHERE key = ?1", [&key], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|err| format!("sqlite get failed: {err}"))?;

            match raw {
                Some(text) => serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|err| format!("invalid json in store for key '{key}': {err}")),
                None => Ok(None),
            }
        })
        .await
        .map_err(|err| format!("store worker task failed: {err}"))?
    }

    pub async fn put(&self, key: &str, value: &Value) -> Result<(), String> {
        let data = encode_value(key, value)?;
        let key = key.to_string();
        let conn = Arc::clone(&self.conn);

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            let db = guard.as_ref().ok_or_else(|| "store is closed".to_string())?;
            db.execute(UPSERT_SQL, params![key, data])
                .map_err(|err| format!("sqlite put failed: {err}"))?;
            Ok(())
        })
        .await
        .map_err(|err| format!("store worker task failed: {err}"))?
    }

    pub async fn put_many(&self, items: Vec<(String, Value)>) -> Result<(), String> {
        let mut encoded = Vec::with_capacity(items.len());
        for (key, value) in items {
            let data = encode_value(&key, &value)?;
            encoded.push((key, data));
        }

        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            let db = guard.as_mut().ok_or_else(|| "store is closed".to_string())?;
            let tx = db
                .transaction()
                .map_err(|err| format!("sqlite begin transaction failed: {err}"))?;
            {
                let mut stmt = tx
                    .prepare(UPSERT_SQL)
                    .map_err(|err| format!("sqlite prepare failed: {err}"))?;
                for (key, data) in encoded {
                    stmt.execute(params![key, data])
                        .map_err(|err| format!("sqlite put_many execute failed: {err}"))?;
                }
            }
            tx.commit()
                .map_err(|err| format!("sqlite commit failed: {err}"))?;
            Ok(())
        })
        .await
        .map_err(|err| format!("store worker task failed: {err}"))?
    }

    /// Commits `marker` and `rows` together, or nothing at all when the marker already exists.
    /// Rows under `prefix` beyond `max_rows` are deleted in the same transaction, oldest key first.
    pub async fn append_once(
        &self,
        marker: Option<(String, Value)>,
        rows: Vec<(String, Value)>,
        prefix: &str,
        max_rows: u64,
    ) -> Result<Appended, String> {
        let marker = match marker {
            Some((key, value)) => {
                let data = encode_value(&key, &value)?;
                Some((key, data))
            }
            None => None,
        };
        let mut encoded = Vec::with_capacity(rows.len());
        for (key, value) in rows {
            let data = encode_value(&key, &value)?;
            encoded.push((key, data));
        }
        let from = prefix.to_string();
        let to = format!("{prefix}{PAST_ANY_KEY}");
        let max_rows = i64::try_from(max_rows).unwrap_or(i64::MAX);

        self.with_db(move |db| {
            let tx = db
                .transaction()
                .map_err(|err| format!("sqlite begin transaction failed: {err}"))?;
            if let Some((key, data)) = marker {
                let added = tx
                    .execute(
                        "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
                        params![key, data],
                    )
                    .map_err(|err| format!("sqlite append marker failed: {err}"))?;
                if added == 0 {
                    return Ok(Appended::Duplicate);
                }
            }
            let mut dropped = 0;
            if !encoded.is_empty() {
                for (key, data) in encoded {
                    tx.execute(UPSERT_SQL, params![key, data])
                        .map_err(|err| format!("sqlite append failed: {err}"))?;
                }
                let count: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM kv WHERE key >= ?1 AND key < ?2",
                        params![from, to],
                        |row| row.get(0),
                    )
                    .map_err(|err| format!("sqlite count failed: {err}"))?;
                if count > max_rows {
                    dropped = tx
                        .execute(
                            "DELETE FROM kv WHERE key IN (SELECT key FROM kv WHERE key >= ?1 AND key < ?2 ORDER BY key LIMIT ?3)",
                            params![from, to, count - max_rows],
                        )
                        .map_err(|err| format!("sqlite trim failed: {err}"))?;
                }
            }
            tx.commit()
                .map_err(|err| format!("sqlite commit failed: {err}"))?;
            Ok(Appended::Stored { dropped })
        })
        .await
    }

    /// Updates a key only while it exists, so a row deleted meanwhile does not come back.
    pub async fn replace_existing(&self, key: &str, value: &Value) -> Result<bool, String> {
        let data = encode_value(key, value)?;
        let key = key.to_string();
        self.with_db(move |db| {
            db.execute("UPDATE kv SET value = ?2 WHERE key = ?1", params![key, data])
                .map(|changed| changed == 1)
                .map_err(|err| format!("sqlite replace failed: {err}"))
        })
        .await
    }

    /// Updates a key only while it still holds `expected`.
    pub async fn swap(&self, key: &str, expected: &Value, value: &Value) -> Result<bool, String> {
        let data = encode_value(key, value)?;
        let before = encode_value(key, expected)?;
        let key = key.to_string();
        self.with_db(move |db| {
            db.execute(
                "UPDATE kv SET value = ?3 WHERE key = ?1 AND value = ?2",
                params![key, before, data],
            )
            .map(|changed| changed == 1)
            .map_err(|err| format!("sqlite swap failed: {err}"))
        })
        .await
    }

    /// Deletes every key in `from..to` and returns how many there were.
    pub async fn delete_range(&self, from: &str, to: &str) -> Result<usize, String> {
        let from = from.to_string();
        let to = to.to_string();
        self.with_db(move |db| {
            db.execute("DELETE FROM kv WHERE key >= ?1 AND key < ?2", params![from, to])
                .map_err(|err| format!("sqlite delete range failed: {err}"))
        })
        .await
    }

    /// Deletes the keys of `prefix` whose value has an `at` (unix seconds) before `before`.
    pub async fn delete_older(&self, prefix: &str, before: f64) -> Result<usize, String> {
        let from = prefix.to_string();
        let to = format!("{prefix}{PAST_ANY_KEY}");
        self.with_db(move |db| {
            db.execute(
                "DELETE FROM kv WHERE key >= ?1 AND key < ?2 AND json_extract(value, '$.at') < ?3",
                params![from, to, before],
            )
            .map_err(|err| format!("sqlite delete older failed: {err}"))
        })
        .await
    }

    async fn with_db<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, String> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            let db = guard.as_mut().ok_or_else(|| "store is closed".to_string())?;
            work(db)
        })
        .await
        .map_err(|err| format!("store worker task failed: {err}"))?
    }

    pub async fn delete(&self, key: &str) -> Result<bool, String> {
        check_key(key)?;
        let key = key.to_string();
        let conn = Arc::clone(&self.conn);

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            let db = guard.as_ref().ok_or_else(|| "store is closed".to_string())?;
            let changed = db
                .execute("DELETE FROM kv WHERE key = ?1", [&key])
                .map_err(|err| format!("sqlite delete failed: {err}"))?;
            Ok(changed == 1)
        })
        .await
        .map_err(|err| format!("store worker task failed: {err}"))?
    }

    pub async fn list(&self, prefix: &str, limit: usize) -> Result<Vec<(String, Value)>, String> {
        let prefix_owned = prefix.to_string();
        let upper = format!("{prefix}{PAST_ANY_KEY}");
        let capped = limit.clamp(1, MAX_LIST) as i64;
        let conn = Arc::clone(&self.conn);

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            let db = guard.as_ref().ok_or_else(|| "store is closed".to_string())?;
            let mut stmt = db
                .prepare("SELECT key, value FROM kv WHERE key >= ?1 AND key < ?2 ORDER BY key LIMIT ?3")
                .map_err(|err| format!("sqlite list prepare failed: {err}"))?;
            let rows = stmt
                .query_map(params![prefix_owned, upper, capped], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|err| format!("sqlite list query failed: {err}"))?;

            let mut out = Vec::new();
            for row in rows {
                let (key, raw) = row.map_err(|err| format!("sqlite list row failed: {err}"))?;
                let value: Value = serde_json::from_str(&raw)
                    .map_err(|err| format!("invalid json in store for key '{key}': {err}"))?;
                out.push((key, value));
            }
            Ok(out)
        })
        .await
        .map_err(|err| format!("store worker task failed: {err}"))?
    }
}
