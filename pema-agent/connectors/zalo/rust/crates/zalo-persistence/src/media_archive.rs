//! Local deduplicated media archive for personal Zalo accounts.
//!
//! Downloads allowed Zalo CDN URLs (with strict HTTPS host whitelist and redirect re-checks),
//! deduplicates content under `<media_dir>/<sha256[0..2]>/<sha256><ext>` via atomic temp-file
//! rename, and indexes records in `Store` under `media:<item_id>` with `mediaseen:<account>:<msg>`.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use futures::StreamExt;
use regex::Regex;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tracing::debug;
use url::Url;
use zalo_crypto_store::{Store, MAX_KEY_CHARS, MAX_LIST};
use zalo_domain::{MediaItemOut, MediaStatsOut, ZaloInbound};

pub const MEDIA: &str = "media:";
pub const MEDIA_SEEN: &str = "mediaseen:";
pub const ALLOWED_HOST_SUFFIXES: &[&str] = &[".zdn.vn", ".zadn.vn", ".zalo.me", ".zaloapp.com"];
pub const MAX_REDIRECTS: usize = 3;
pub const MAX_MEDIA_BYTES: usize = 25 * 1024 * 1024;
pub const TIMEOUT_S: u64 = 20;

const CONTENT_URL_FIELDS: &[&str] = &["href", "hd", "normal", "fileUrl"];
const MAX_FILENAME_CHARS: usize = 120;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn media_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9]{13}-[0-9a-f]{12}$").expect("valid media id regex"))
}

fn safe_ext_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\.[a-z0-9]{1,10}$").expect("valid ext regex"))
}

fn unsafe_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]+"#).expect("valid unsafe name regex"))
}

#[derive(Debug, Clone)]
struct Candidate {
    url: String,
    kind: String,
    filename_hint: String,
}

#[derive(Debug)]
struct Downloaded {
    data: Vec<u8>,
    sha256: String,
    mime_type: String,
}

fn default_mime_type() -> String {
    "application/octet-stream".to_string()
}

fn default_kind() -> String {
    "file".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MediaRecord {
    id: String,
    account_id: String,
    thread_id: String,
    #[serde(default)]
    is_group: bool,
    #[serde(default)]
    sender_id: String,
    #[serde(default)]
    sender_name: String,
    #[serde(default)]
    message_id: String,
    filename: String,
    #[serde(default = "default_mime_type")]
    mime_type: String,
    #[serde(default)]
    size_bytes: u64,
    sha256: String,
    #[serde(default = "default_kind")]
    kind: String,
    created_at: DateTime<Utc>,
    #[serde(default)]
    rel_path: String,
}

impl MediaRecord {
    fn to_out(&self) -> MediaItemOut {
        MediaItemOut {
            id: self.id.clone(),
            account_id: self.account_id.clone(),
            thread_id: self.thread_id.clone(),
            is_group: self.is_group,
            sender_id: self.sender_id.clone(),
            sender_name: self.sender_name.clone(),
            message_id: self.message_id.clone(),
            filename: self.filename.clone(),
            mime_type: self.mime_type.clone(),
            size_bytes: self.size_bytes,
            sha256: self.sha256.clone(),
            kind: self.kind.clone(),
            created_at: self.created_at,
        }
    }
}

fn is_allowed_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if !parsed.scheme().eq_ignore_ascii_case("https") {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    // Also reject bare `https://@host` where `url` normalizes empty userinfo away.
    if let Some(after_scheme) = raw_url.split_once("://").map(|(_, rest)| rest) {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if authority.contains('@') {
            return false;
        }
    }
    let host = parsed
        .host_str()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    ALLOWED_HOST_SUFFIXES
        .iter()
        .any(|suffix| host.ends_with(suffix) && host.len() > suffix.len())
}

fn is_redirect_status(code: u16) -> bool {
    matches!(code, 301 | 302 | 303 | 307 | 308)
}

fn infer_kind(msg_type: &str) -> &'static str {
    let lowered = msg_type.to_ascii_lowercase();
    if lowered.contains("photo") {
        "image"
    } else if lowered.contains("video") {
        "video"
    } else if lowered.contains("voice") || lowered.contains("sound") {
        "audio"
    } else {
        "file"
    }
}

fn safe_ext(name: &str) -> String {
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return String::new();
    };
    let dotted = format!(".{}", ext.to_ascii_lowercase());
    if safe_ext_regex().is_match(&dotted) {
        dotted
    } else {
        String::new()
    }
}

fn safe_filename(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let normalized = raw.replace('\\', "/");
    let leaf = normalized.rsplit('/').next().unwrap_or("");
    let replaced = unsafe_name_regex().replace_all(leaf, "_");
    let collapsed = replaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned = collapsed.trim_matches(|c| c == ' ' || c == '.');
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return String::new();
    }
    if cleaned.chars().count() > MAX_FILENAME_CHARS {
        let ext = safe_ext(cleaned);
        let stem_budget = MAX_FILENAME_CHARS.saturating_sub(ext.chars().count());
        let stem_raw: String = cleaned.chars().take(stem_budget).collect();
        let stem = stem_raw.trim_end_matches(|c| c == ' ' || c == '.');
        if !stem.is_empty() {
            return format!("{stem}{ext}");
        }
        return cleaned.chars().take(MAX_FILENAME_CHARS).collect();
    }
    cleaned.to_string()
}

fn guess_ext(mime_type: &str) -> &'static str {
    match mime_type.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/bmp" => ".bmp",
        "image/heic" => ".heic",
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/webm" => ".webm",
        "audio/mpeg" => ".mp3",
        "audio/mp4" => ".m4a",
        "audio/aac" => ".aac",
        "audio/ogg" => ".ogg",
        "audio/wav" => ".wav",
        "application/pdf" => ".pdf",
        "application/zip" => ".zip",
        "application/msword" => ".doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => ".docx",
        "application/vnd.ms-excel" => ".xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => ".xlsx",
        "application/vnd.ms-powerpoint" => ".ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => ".pptx",
        "text/plain" => ".txt",
        "text/csv" => ".csv",
        _ => "",
    }
}

fn guess_mime_from_ext(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".png" => Some("image/png"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".bmp" => Some("image/bmp"),
        ".heic" => Some("image/heic"),
        ".mp4" => Some("video/mp4"),
        ".mov" => Some("video/quicktime"),
        ".webm" => Some("video/webm"),
        ".mp3" => Some("audio/mpeg"),
        ".m4a" => Some("audio/mp4"),
        ".aac" => Some("audio/aac"),
        ".ogg" => Some("audio/ogg"),
        ".wav" => Some("audio/wav"),
        ".pdf" => Some("application/pdf"),
        ".zip" => Some("application/zip"),
        ".doc" => Some("application/msword"),
        ".docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        ".xls" => Some("application/vnd.ms-excel"),
        ".xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        ".ppt" => Some("application/vnd.ms-powerpoint"),
        ".pptx" => {
            Some("application/vnd.openxmlformats-officedocument.presentationml.presentation")
        }
        ".txt" => Some("text/plain"),
        ".csv" => Some("text/csv"),
        _ => None,
    }
}

fn kind_default_ext(kind: &str) -> &'static str {
    match kind {
        "image" => ".jpg",
        "video" => ".mp4",
        "audio" => ".m4a",
        _ => ".bin",
    }
}

fn extract_filename_hint(content: &Map<String, Value>) -> String {
    for key in ["fileName", "title"] {
        if let Some(value) = content.get(key).and_then(Value::as_str) {
            if !value.trim().is_empty() {
                let safe = safe_filename(value);
                if !safe.is_empty() {
                    return safe;
                }
            }
        }
    }
    String::new()
}

fn extract_candidates(msg: &ZaloInbound) -> Vec<Candidate> {
    let mut seen_urls = HashSet::new();
    let mut candidates = Vec::new();
    let content_map = msg.raw.get("content").and_then(Value::as_object);
    let filename_hint = content_map
        .map(extract_filename_hint)
        .unwrap_or_default();

    for raw_url in &msg.image_urls {
        let url = raw_url.trim();
        if !url.is_empty() && seen_urls.insert(url.to_string()) {
            candidates.push(Candidate {
                url: url.to_string(),
                kind: "image".to_string(),
                filename_hint: filename_hint.clone(),
            });
        }
    }

    if let Some(content) = content_map {
        let msg_type = msg
            .raw
            .get("msgType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let kind = infer_kind(msg_type);
        for field in CONTENT_URL_FIELDS {
            let Some(raw_val) = content.get(*field).and_then(Value::as_str) else {
                continue;
            };
            let url = raw_val.trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                continue;
            }
            if seen_urls.insert(url.to_string()) {
                candidates.push(Candidate {
                    url: url.to_string(),
                    kind: kind.to_string(),
                    filename_hint: filename_hint.clone(),
                });
            }
            break;
        }
    }

    candidates
}

fn resolve_name_and_ext(candidate: &Candidate, sha256: &str, raw_mime: &str) -> (String, String, String) {
    let url_path = Url::parse(&candidate.url)
        .map(|u| u.path().to_string())
        .unwrap_or_default();
    let decoded_path = urlencoding::decode(&url_path)
        .map(|cow| cow.into_owned())
        .unwrap_or(url_path);
    let url_leaf = safe_filename(&decoded_path);

    let hint = safe_filename(&candidate.filename_hint);
    let mut safe_name = if !hint.is_empty() { hint } else { url_leaf.clone() };

    let mut ext = safe_ext(&safe_name);
    if ext.is_empty() {
        ext = safe_ext(&url_leaf);
    }
    if ext.is_empty() {
        ext = guess_ext(raw_mime).to_string();
    }
    if ext.is_empty() {
        ext = kind_default_ext(&candidate.kind).to_string();
    }

    if safe_name.is_empty() {
        let short_hash: String = sha256.chars().take(12).collect();
        safe_name = format!("{}-{short_hash}{ext}", candidate.kind);
    } else if safe_ext(&safe_name).is_empty() {
        safe_name = format!("{safe_name}{ext}");
    }

    let mime_type = if !raw_mime.is_empty() {
        raw_mime.to_string()
    } else {
        guess_mime_from_ext(&safe_ext(&safe_name))
            .unwrap_or("application/octet-stream")
            .to_string()
    };

    (safe_name, ext, mime_type)
}

fn seen_key(account_id: &str, message_id: &str) -> String {
    let key = format!("{MEDIA_SEEN}{account_id}:{message_id}");
    if key.chars().count() <= MAX_KEY_CHARS {
        return key;
    }
    let digest = hex::encode(Sha1::digest(format!("{account_id}:{message_id}").as_bytes()));
    format!("{MEDIA_SEEN}{account_id}:{digest}")
}

fn write_deduped_file(
    media_dir: &Path,
    sha256: &str,
    ext: &str,
    data: &[u8],
) -> Result<String, String> {
    let root = std::fs::canonicalize(media_dir)
        .map_err(|err| format!("failed to canonicalize media_dir: {err}"))?;
    let shard = &sha256[..2];
    let shard_dir = root.join(shard);
    std::fs::create_dir_all(&shard_dir)
        .map_err(|err| format!("failed to create media shard dir: {err}"))?;

    let prefix = format!("{sha256}.");
    if let Ok(entries) = std::fs::read_dir(&shard_dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if !name_str.starts_with(&prefix) {
                continue;
            }
            let path = entry.path();
            if path.is_file() {
                if let Ok(canon) = std::fs::canonicalize(&path) {
                    if canon.starts_with(&root) {
                        return Ok(format!("{shard}/{name_str}"));
                    }
                }
            }
        }
    }

    let target_name = format!("{sha256}{ext}");
    let target = shard_dir.join(&target_name);
    if !target.exists() {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = shard_dir.join(format!(".tmp-{}-{nanos}-{seq}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(data)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("failed to write temp media file: {err}"));
        }
        if let Err(err) = std::fs::rename(&tmp_path, &target) {
            let _ = std::fs::remove_file(&tmp_path);
            if !target.exists() {
                return Err(format!("failed to move temp media file into place: {err}"));
            }
        }
    }
    Ok(format!("{shard}/{target_name}"))
}

fn is_safe_rel_path(rel: &str) -> bool {
    let path = Path::new(rel);
    if path.is_absolute() {
        return false;
    }
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

struct InFlightGuard {
    in_flight: Arc<Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&self.key);
    }
}

#[derive(Clone)]
pub struct MediaArchive {
    store: Store,
    media_dir: PathBuf,
    http: reqwest::Client,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl MediaArchive {
    pub fn new(store: Store, media_dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&media_dir)
            .map_err(|err| format!("failed to create media directory: {err}"))?;
        // Default proxy behavior is preserved intentionally so Zalo CDN downloads traverse the egress proxy.
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(TIMEOUT_S))
            .build()
            .map_err(|err| format!("failed to build media HTTP client: {err}"))?;
        Ok(Self {
            store,
            media_dir,
            http,
            in_flight: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    pub async fn ingest_from_message(&self, msg: &ZaloInbound) -> usize {
        let candidates = extract_candidates(msg);
        if candidates.is_empty() {
            return 0;
        }
        let seen = seen_key(&msg.account_id, &msg.message_id);
        {
            let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.insert(seen.clone()) {
                return 0;
            }
        }
        let _guard = InFlightGuard {
            in_flight: Arc::clone(&self.in_flight),
            key: seen.clone(),
        };

        if matches!(self.store.get(&seen).await, Ok(Some(_))) {
            return 0;
        }

        let mut saved = 0usize;
        for candidate in candidates {
            let Some(downloaded) = self.download(&candidate.url).await else {
                continue;
            };
            let (filename, ext, mime_type) =
                resolve_name_and_ext(&candidate, &downloaded.sha256, &downloaded.mime_type);
            let media_dir = self.media_dir.clone();
            let sha256_for_fs = downloaded.sha256.clone();
            let ext_for_fs = ext.clone();
            let size_bytes = downloaded.data.len() as u64;
            let data = downloaded.data;
            let rel_path = match tokio::task::spawn_blocking(move || {
                write_deduped_file(&media_dir, &sha256_for_fs, &ext_for_fs, &data)
            })
            .await
            {
                Ok(Ok(rel)) => rel,
                Ok(Err(err)) => {
                    debug!("failed to persist media file: {}", err);
                    continue;
                }
                Err(err) => {
                    debug!("media write worker failed: {}", err);
                    continue;
                }
            };

            let now = Utc::now();
            let now_ms = now.timestamp_millis().max(0);
            let url_hash_full = hex::encode(Sha1::digest(
                format!("{}:{}:{}", msg.account_id, msg.message_id, candidate.url).as_bytes(),
            ));
            let url_hash = &url_hash_full[..12];
            let item_id = format!("{now_ms:013}-{url_hash}");

            let record = MediaRecord {
                id: item_id.clone(),
                account_id: msg.account_id.clone(),
                thread_id: msg.thread_id.clone(),
                is_group: msg.is_group,
                sender_id: msg.sender_id.clone(),
                sender_name: msg.sender_name.clone(),
                message_id: msg.message_id.clone(),
                filename,
                mime_type,
                size_bytes,
                sha256: downloaded.sha256,
                kind: candidate.kind,
                created_at: now,
                rel_path,
            };

            if let Ok(encoded) = serde_json::to_value(&record) {
                if self.store.put(&format!("{MEDIA}{item_id}"), &encoded).await.is_ok() {
                    saved += 1;
                }
            }
        }

        if saved > 0 {
            let now_secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let _ = self
                .store
                .put(&seen, &json!({ "at": now_secs, "count": saved }))
                .await;
        }
        saved
    }

    pub async fn list(
        &self,
        account_id: Option<&str>,
        thread_id: Option<&str>,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Vec<MediaItemOut> {
        let needle = query.trim().to_lowercase();
        let rows = match self.store.list(MEDIA, MAX_LIST).await {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        let mut found = Vec::with_capacity(rows.len());
        for (_, raw) in rows {
            if !raw.is_object() {
                continue;
            }
            let Ok(record) = serde_json::from_value::<MediaRecord>(raw) else {
                continue;
            };
            if let Some(acc) = account_id.filter(|s| !s.is_empty()) {
                if record.account_id != acc {
                    continue;
                }
            }
            if let Some(tid) = thread_id.filter(|s| !s.is_empty()) {
                if record.thread_id != tid {
                    continue;
                }
            }
            if !needle.is_empty()
                && !record.filename.to_lowercase().contains(&needle)
                && !record.sender_name.to_lowercase().contains(&needle)
                && !record.thread_id.to_lowercase().contains(&needle)
                && !record.kind.to_lowercase().contains(&needle)
            {
                continue;
            }
            found.push(record.to_out());
        }
        found.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        found.into_iter().skip(offset).take(limit).collect()
    }

    pub async fn get_file(&self, media_id: &str) -> Option<(MediaItemOut, PathBuf)> {
        if !media_id_regex().is_match(media_id) {
            return None;
        }
        let raw = self.store.get(&format!("{MEDIA}{media_id}")).await.ok()??;
        if !raw.is_object() {
            return None;
        }
        let record: MediaRecord = serde_json::from_value(raw).ok()?;
        let path = self.resolve_record_path(&record)?;
        if !path.is_file() {
            return None;
        }
        Some((record.to_out(), path))
    }

    pub async fn delete(&self, media_id: &str) -> bool {
        if !media_id_regex().is_match(media_id) {
            return false;
        }
        let key = format!("{MEDIA}{media_id}");
        let raw = match self.store.get(&key).await {
            Ok(Some(v)) if v.is_object() => v,
            _ => return false,
        };
        let Ok(record) = serde_json::from_value::<MediaRecord>(raw) else {
            return false;
        };
        let deleted = match self.store.delete(&key).await {
            Ok(d) => d,
            Err(_) => return false,
        };
        if !deleted {
            return false;
        }

        let mut still_used = false;
        if let Ok(others) = self.store.list(MEDIA, MAX_LIST).await {
            for (_, other_raw) in others {
                if other_raw
                    .as_object()
                    .and_then(|obj| obj.get("sha256"))
                    .and_then(Value::as_str)
                    == Some(record.sha256.as_str())
                {
                    still_used = true;
                    break;
                }
            }
        }
        if !still_used {
            if let Some(path) = self.resolve_record_path(&record) {
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = std::fs::remove_file(path);
                })
                .await;
            }
        }
        true
    }

    pub async fn stats(&self) -> MediaStatsOut {
        let rows = match self.store.list(MEDIA, MAX_LIST).await {
            Ok(rows) => rows,
            Err(_) => return MediaStatsOut::default(),
        };
        let mut total_items: u64 = 0;
        let mut by_sha: HashMap<String, u64> = HashMap::new();
        for (_, raw) in rows {
            if !raw.is_object() {
                continue;
            }
            let Ok(record) = serde_json::from_value::<MediaRecord>(raw) else {
                continue;
            };
            total_items += 1;
            by_sha.entry(record.sha256).or_insert(record.size_bytes);
        }
        let total_bytes: u64 = by_sha.values().copied().sum();
        MediaStatsOut {
            total_items,
            unique_files: by_sha.len() as u64,
            total_bytes,
        }
    }

    fn resolve_record_path(&self, record: &MediaRecord) -> Option<PathBuf> {
        let root = std::fs::canonicalize(&self.media_dir).ok()?;
        let rel = if !record.rel_path.is_empty() {
            record.rel_path.clone()
        } else {
            if record.sha256.len() < 2 {
                return None;
            }
            format!(
                "{}/{}{}",
                &record.sha256[..2],
                record.sha256,
                safe_ext(&record.filename)
            )
        };
        if !is_safe_rel_path(&rel) {
            return None;
        }
        let candidate = std::fs::canonicalize(root.join(&rel)).ok()?;
        if candidate == root || !candidate.starts_with(&root) {
            return None;
        }
        Some(candidate)
    }

    async fn download(&self, url: &str) -> Option<Downloaded> {
        let mut current_url = url.to_string();
        for step in 0..=MAX_REDIRECTS {
            if !is_allowed_url(&current_url) {
                debug!("media url refused by SSRF whitelist");
                return None;
            }
            let response = match self.http.get(&current_url).send().await {
                Ok(resp) => resp,
                Err(err) => {
                    debug!("media download failed ({})", err);
                    return None;
                }
            };
            let status = response.status().as_u16();
            if is_redirect_status(status) {
                if step >= MAX_REDIRECTS {
                    return None;
                }
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let base = Url::parse(&current_url).ok()?;
                let next = base.join(location).ok()?;
                current_url = next.to_string();
                continue;
            }
            if status != 200 {
                return None;
            }
            if let Some(raw_len) = response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
            {
                if let Ok(len) = raw_len.trim().parse::<usize>() {
                    if len > MAX_MEDIA_BYTES {
                        return None;
                    }
                }
            }
            let raw_mime = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .map(|v| v.trim().to_ascii_lowercase())
                .unwrap_or_default();

            let mut buf = Vec::new();
            let mut hasher = Sha256::new();
            let mut stream = response.bytes_stream();
            while let Some(item) = stream.next().await {
                let chunk = match item {
                    Ok(c) => c,
                    Err(err) => {
                        debug!("media download stream failed ({})", err);
                        return None;
                    }
                };
                if buf.len().saturating_add(chunk.len()) > MAX_MEDIA_BYTES {
                    return None;
                }
                buf.extend_from_slice(&chunk);
                hasher.update(&chunk);
            }
            if buf.is_empty() {
                return None;
            }
            return Some(Downloaded {
                data: buf,
                sha256: hex::encode(hasher.finalize()),
                mime_type: raw_mime,
            });
        }
        None
    }
}
