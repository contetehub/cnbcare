//! Document ingest pipeline: preview without persistence, idempotent confirm with
//! version superseding/retirement, automatic service tagging, rechunking, and audit events.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use plugin_knowledge::{
    embed_text_of, new_id, recognise, Chunk, KnowledgeRuntime, Service, Source,
};

use crate::models::{source_shown, ConfirmItem, Event, PreviewInput};
use crate::store::AdminKnowledgeStore;
use crate::text::{
    chunk, content_hash, content_warnings, count_tables, outline, split_head, ContentWarning,
    Head, Piece,
};

pub const PREVIEW_TTL_S: f64 = 3600.0;
pub const MAX_PREVIEWS: usize = 200;
pub const NOT_YET: &str =
    "Bản này đọc được .md và .txt. PDF, Word và Excel sẽ đọc được ở bước sau; tạm thời hãy dán nội dung.";
pub const ADMIN: &str = "Quản trị";
pub const MAX_TEXT_CHARS: usize = 2_000_000;

#[derive(Debug, Clone)]
pub struct Parsed {
    pub key: String,
    pub name: String,
    pub format: String,
    pub kind: String,
    pub size: i32,
    pub head: Head,
    pub body: String,
    pub pieces: Vec<Piece>,
    pub hash: String,
    pub error: Option<String>,
    pub shown: Value,
}

struct PreviewEntry {
    id: String,
    expires: Instant,
    items: HashMap<String, Parsed>,
    added: HashMap<String, Value>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfirmError {
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

pub struct IngestService {
    runtime: Arc<KnowledgeRuntime>,
    store: AdminKnowledgeStore,
    previews: Mutex<Vec<PreviewEntry>>,
}

impl IngestService {
    pub fn new(runtime: Arc<KnowledgeRuntime>, store: AdminKnowledgeStore) -> Self {
        Self {
            runtime,
            store,
            previews: Mutex::new(Vec::new()),
        }
    }

    pub async fn preview(
        &self,
        inputs: &[PreviewInput],
        benchmark: bool,
    ) -> anyhow::Result<Value> {
        let mut parsed = Vec::with_capacity(inputs.len());
        for item in inputs {
            parsed.push(self.parse(item, benchmark).await?);
        }

        let preview_id = new_id("pv");
        let shown_items: Vec<Value> = parsed.iter().map(|p| p.shown.clone()).collect();
        let items_map: HashMap<String, Parsed> =
            parsed.into_iter().map(|p| (p.key.clone(), p)).collect();

        {
            let mut guard = self.previews.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            guard.retain(|entry| entry.expires >= now);
            guard.push(PreviewEntry {
                id: preview_id.clone(),
                expires: now + Duration::from_secs_f64(PREVIEW_TTL_S),
                items: items_map,
                added: HashMap::new(),
            });
            while guard.len() > MAX_PREVIEWS {
                guard.remove(0);
            }
        }

        Ok(json!({
            "preview_id": preview_id,
            "items": shown_items,
            "benchmark": benchmark,
        }))
    }

    pub async fn confirm(
        &self,
        preview_id: &str,
        items: &[ConfirmItem],
        services: &[Service],
        benchmark: bool,
    ) -> Result<Value, ConfirmError> {
        let (parsed_snapshot, mut added_snapshot) = {
            let guard = self.previews.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.iter().find(|e| e.id == preview_id) else {
                return Err(ConfirmError::NotFound(
                    "Bản xem trước đã hết hạn hoặc không còn; hãy chọn tệp lại.".to_string(),
                ));
            };
            (entry.items.clone(), entry.added.clone())
        };

        let mut created: Vec<Value> = Vec::new();
        let mut skipped: Vec<Value> = Vec::new();

        for item in items {
            if let Some(existing) = added_snapshot.get(&item.key) {
                created.push(existing.clone());
                continue;
            }
            let parsed = parsed_snapshot.get(&item.key);
            let reason = refusal(parsed, item, benchmark);
            if reason.is_some() || parsed.is_none() {
                skipped.push(json!({
                    "key": item.key,
                    "reason": reason.unwrap_or_else(|| "Không có trong bản xem trước.".to_string()),
                }));
                continue;
            }
            let parsed = parsed.expect("checked Some above");
            let source = self.add_source_from_preview(parsed, item, services).await?;
            let shown = source_shown(&source);
            added_snapshot.insert(item.key.clone(), shown.clone());
            {
                let mut guard = self.previews.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.iter_mut().find(|e| e.id == preview_id) {
                    entry.added.insert(item.key.clone(), shown.clone());
                }
            }
            created.push(shown);
        }

        Ok(json!({
            "batch_id": new_id("batch"),
            "created": created,
            "skipped": skipped,
        }))
    }

    /// Re-chunks a source (after Markdown or service catalog edits) and saves it back.
    pub async fn rechunk(
        &self,
        source: &Source,
        services: &[Service],
        markdown: Option<&str>,
    ) -> anyhow::Result<Source> {
        let text = markdown.unwrap_or(&source.markdown);
        let (_, body) = split_head(text);
        let pieces = chunk(&body, &source.title);
        let chunks = make_chunks(&source.id, &source.title, &pieces, services);
        let chunk_len = chunks.len() as i32;

        let mut changed = source.clone();
        changed.markdown = text.to_string();
        changed.content_hash = content_hash(text);
        changed.chunk_count = chunk_len;
        changed.chunks = chunk_len;
        changed.labelled = chunk_len;
        changed.processing = "ready".to_string();
        changed.error = None;
        if changed.services.is_empty() {
            changed.services = labels_of(&chunks);
        }
        changed.updated_at = Some(Utc::now());

        self.store.save(&changed).await?;
        self.store.replace_chunks(&source.id, &chunks).await?;
        self.runtime.changed();
        Ok(changed)
    }

    /// Appends an audit event for a source and triggers runtime refresh.
    pub async fn event(&self, source_id: &str, kind: &str, note: &str) -> anyhow::Result<()> {
        let ev = Event {
            id: new_id("ev"),
            source_id: source_id.to_string(),
            at: Utc::now(),
            kind: kind.to_string(),
            by: ADMIN.to_string(),
            note: note.to_string(),
        };
        self.store.add_event(&ev).await?;
        self.runtime.changed();
        Ok(())
    }

    async fn parse(&self, item: &PreviewInput, benchmark: bool) -> anyhow::Result<Parsed> {
        let ext = extension(&item.name);
        let source_format = if item.kind == "text" {
            "text"
        } else {
            readable_format(&ext)
                .or_else(|| later_format(&ext))
                .unwrap_or("txt")
        };

        if item.kind == "file" && readable_format(&ext).is_none() {
            return Ok(failed_parsed(item, source_format, NOT_YET));
        }
        let Some(ref raw_text) = item.text else {
            return Ok(failed_parsed(
                item,
                source_format,
                "Không đọc được nội dung tệp.",
            ));
        };
        if raw_text.chars().count() > MAX_TEXT_CHARS {
            return Ok(failed_parsed(
                item,
                source_format,
                "Tệp dài hơn 2,000,000 ký tự; hãy tách thành nhiều tệp.",
            ));
        }

        let (head, body) = split_head(raw_text);
        let nodes = outline(&body);
        let title = head
            .title
            .clone()
            .unwrap_or_else(|| stem(&item.name));
        let pieces = chunk(&body, &title);
        let digest = content_hash(raw_text);

        let same_code = match head.doc_code.as_deref() {
            Some(code) => self.store.by_code(code).await?,
            None => None,
        };
        let same_content = self.store.by_hash(&digest).await?;

        let mut warnings = content_warnings(&body, &nodes);
        warnings.extend(head_warnings(&head, benchmark));
        if let Some(ref sc) = same_content {
            warnings.push(ContentWarning {
                code: "same_content".to_string(),
                level: "warn".to_string(),
                text: format!("Trùng hệt nội dung với nguồn \"{}\".", sc.title),
                fix: Some("Bỏ qua tệp này.".to_string()),
            });
        }

        let total_chars: usize = pieces.iter().map(|p| p.text.chars().count()).sum();
        let avg_chars = if pieces.is_empty() {
            0
        } else {
            ((total_chars as f64) / (pieces.len() as f64)).round() as usize
        };

        let same_code_json = same_code.as_ref().map(|s| {
            json!({
                "id": s.id,
                "title": s.title,
                "version": s.version,
            })
        });
        let same_content_json = same_content.as_ref().map(|s| {
            json!({
                "id": s.id,
                "title": s.title,
            })
        });

        let shown = json!({
            "key": item.key,
            "name": item.name,
            "format": source_format,
            "size": item.size,
            "meta": head_meta(&head),
            "outline": nodes,
            "chunk_count": pieces.len(),
            "avg_chars": avg_chars,
            "tables_split": count_tables(&body),
            "warnings": warnings,
            "same_code_as": same_code_json,
            "same_content_as": same_content_json,
            "error": Value::Null,
        });

        Ok(Parsed {
            key: item.key.clone(),
            name: item.name.clone(),
            format: source_format.to_string(),
            kind: item.kind.clone(),
            size: item.size,
            head,
            body: raw_text.clone(),
            pieces,
            hash: digest,
            error: None,
            shown,
        })
    }

    async fn add_source_from_preview(
        &self,
        parsed: &Parsed,
        item: &ConfirmItem,
        services: &[Service],
    ) -> anyhow::Result<Source> {
        let now = Utc::now();
        let source_id = new_id("src");
        let chunks = make_chunks(&source_id, &item.title, &parsed.pieces, services);
        let chunk_len = chunks.len() as i32;
        let source_services = if item.services.is_empty() {
            labels_of(&chunks)
        } else {
            item.services.clone()
        };
        let doc_code = item
            .doc_code
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let source = Source {
            id: source_id.clone(),
            title: item.title.clone(),
            doc_code,
            kind: if parsed.kind == "text" {
                "text".to_string()
            } else {
                "file".to_string()
            },
            format: parsed.format.clone(),
            size: parsed.size,
            audience: item.audience.clone(),
            lifecycle: item.lifecycle.clone(),
            content_hash: parsed.hash.clone(),
            created_by: ADMIN.to_string(),
            markdown: parsed.body.clone(),
            services: source_services,
            processing: "ready".to_string(),
            chunks: chunk_len,
            labelled: chunk_len,
            embedded: 0,
            error: None,
            version: item.version.clone(),
            effective_from: item.effective_from,
            effective_to: item.effective_to,
            approved: true,
            approved_by: Some(ADMIN.to_string()),
            approved_at: Some(now),
            chunk_count: chunk_len,
            note: item.note.clone(),
            supersedes: item.supersedes.clone(),
            created_at: Some(now),
            updated_at: Some(now),
        };

        let replaced = self.replaced(item).await?;
        self.store.add_source(&source, &chunks).await?;
        self.event(&source_id, "uploaded", &parsed.name).await?;
        if let Some(old) = replaced {
            if item.lifecycle == "active" {
                self.retire(&old, item, now).await?;
            }
        }
        self.runtime.changed();
        Ok(source)
    }

    async fn retire(
        &self,
        old: &Source,
        item: &ConfirmItem,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let today = self.runtime.today();
        let starts = item.effective_from;
        if starts.is_none() || starts.is_some_and(|d| d <= today) {
            let mut updated = old.clone();
            updated.lifecycle = "superseded".to_string();
            updated.updated_at = Some(now);
            self.store.save(&updated).await?;
            self.event(&old.id, "replaced", &format!("Thay bằng \"{}\"", item.title))
                .await?;
            return Ok(());
        }

        let starts = starts.expect("checked Some above");
        let last_day = starts.pred_opt().unwrap_or(starts);
        let ends = match old.effective_to {
            None => last_day,
            Some(prev) => prev.min(last_day),
        };
        let mut updated = old.clone();
        updated.effective_to = Some(ends);
        updated.updated_at = Some(now);
        self.store.save(&updated).await?;
        self.event(
            &old.id,
            "replaced",
            &format!(
                "Dùng đến {}, sau đó thay bằng \"{}\"",
                ends.format("%Y-%m-%d"),
                item.title
            ),
        )
        .await?;
        Ok(())
    }

    async fn replaced(&self, item: &ConfirmItem) -> anyhow::Result<Option<Source>> {
        if let Some(ref sup_id) = item.supersedes {
            if !sup_id.is_empty() {
                return self.store.get(sup_id).await;
            }
        }
        if let Some(ref code) = item.doc_code {
            if !code.is_empty() && item.on_same_code == "version" {
                return self.store.by_code(code).await;
            }
        }
        Ok(None)
    }
}

/// Converts parsed `Piece`s into `Chunk`s with automatic service tagging and embedding text.
pub fn make_chunks(
    source_id: &str,
    title: &str,
    pieces: &[Piece],
    services: &[Service],
) -> Vec<Chunk> {
    pieces
        .iter()
        .enumerate()
        .map(|(idx, piece)| {
            let ordinal = (idx + 1) as i32;
            let combined = format!("{}\n{}", piece.path, piece.text);
            Chunk {
                id: format!("{source_id}-c{ordinal}"),
                source_id: source_id.to_string(),
                ordinal,
                path: piece.path.clone(),
                body: piece.text.clone(),
                services: recognise(&combined, services),
                kind: "info".to_string(),
                embedded: false,
                embed_text: embed_text_of(title, &piece.path, &piece.text),
            }
        })
        .collect()
}

/// Distinct service codes across chunks, preserving first-seen order.
pub fn labels_of(chunks: &[Chunk]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for chunk in chunks {
        for code in &chunk.services {
            if seen.insert(code.as_str()) {
                out.push(code.clone());
            }
        }
    }
    out
}

fn refusal(parsed: Option<&Parsed>, item: &ConfirmItem, benchmark: bool) -> Option<String> {
    let parsed = parsed?;
    if let Some(ref err) = parsed.error {
        return Some(err.clone());
    }
    if parsed.head.ingest_role.as_deref() == Some("challenge") && !benchmark {
        return Some("Tài liệu thử thách chỉ nạp được khi bật chế độ benchmark.".to_string());
    }
    if item.on_same_code == "skip" {
        return Some("Bỏ qua theo lựa chọn.".to_string());
    }
    None
}

fn failed_parsed(item: &PreviewInput, source_format: &str, error: &str) -> Parsed {
    let shown = json!({
        "key": item.key,
        "name": item.name,
        "format": source_format,
        "size": item.size,
        "meta": head_meta(&Head::default()),
        "outline": [],
        "chunk_count": 0,
        "avg_chars": 0,
        "tables_split": 0,
        "warnings": [],
        "same_code_as": Value::Null,
        "same_content_as": Value::Null,
        "error": error,
    });
    Parsed {
        key: item.key.clone(),
        name: item.name.clone(),
        format: source_format.to_string(),
        kind: item.kind.clone(),
        size: item.size,
        head: Head::default(),
        body: String::new(),
        pieces: Vec::new(),
        hash: String::new(),
        error: Some(error.to_string()),
        shown,
    }
}

fn head_warnings(head: &Head, benchmark: bool) -> Vec<ContentWarning> {
    let mut found = Vec::new();
    if head.ingest_role.as_deref() == Some("challenge") {
        found.push(ContentWarning {
            code: "challenge".to_string(),
            level: if benchmark { "info" } else { "error" }.to_string(),
            text: "Tài liệu thử thách (giá cũ, nháp, tấn công thử).".to_string(),
            fix: if benchmark {
                None
            } else {
                Some("Chỉ nạp được khi bật chế độ benchmark trong Cài đặt.".to_string())
            },
        });
    }
    if let Some(ref lc) = head.lifecycle {
        if matches!(lc.as_str(), "draft" | "adversarial" | "superseded") {
            found.push(ContentWarning {
                code: "lifecycle".to_string(),
                level: "info".to_string(),
                text: format!(
                    "Tài liệu ghi trạng thái {lc}: agent sẽ không dùng nó để trả lời."
                ),
                fix: None,
            });
        }
    }
    found
}

fn head_meta(head: &Head) -> Value {
    json!({
        "doc_code": head.doc_code,
        "title": head.title,
        "tenant_id": head.tenant_id,
        "version": head.version,
        "lifecycle": head.lifecycle,
        "effective_from": head.effective_from.map(|d| d.format("%Y-%m-%d").to_string()),
        "effective_to": head.effective_to.map(|d| d.format("%Y-%m-%d").to_string()),
        "audience": head.audience,
        "ingest_role": head.ingest_role,
    })
}

fn readable_format(ext: &str) -> Option<&'static str> {
    match ext {
        ".md" | ".markdown" => Some("md"),
        ".txt" => Some("txt"),
        _ => None,
    }
}

fn later_format(ext: &str) -> Option<&'static str> {
    match ext {
        ".pdf" => Some("pdf"),
        ".docx" => Some("docx"),
        ".xlsx" => Some("xlsx"),
        _ => None,
    }
}

fn extension(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) => name[dot..].to_lowercase(),
        None => String::new(),
    }
}

fn stem(name: &str) -> String {
    let base = name
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .to_string();
    let result = match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base.as_str(),
    };
    if result.is_empty() {
        "Tài liệu".to_string()
    } else {
        result.to_string()
    }
}
