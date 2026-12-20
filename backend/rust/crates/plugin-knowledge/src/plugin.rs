//! `KnowledgePlugin` (`AgentPlugin` named `"knowledge"`): wires `kb_search`, `kb_read`,
//! `SessionSectionProvider` (`knowledge`), `TurnSectionProvider` (`knowledge_catalog`),
//! `EmbeddingService` on `ctx.services`, background `embed` and `catalog` jobs,
//! checked-numbers `TurnGraphSpec`, and `POST /search/debug` admin route.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_proto::{
    AgentPlugin, EmbeddingService, PluginBackgroundJob, PluginBundle, PluginContext,
    PluginJobRunner, PromptEnv, SessionData, SessionSectionProvider, ToolContext, ToolHandler,
    ToolNetwork, ToolOutput, ToolSpecMeta, TurnInfo, TurnSectionProvider,
};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::sync::Notify;

use crate::answer_graph::{answer_graph, UNSURE_REPLY};
use crate::embedder::{EmbedJobRunner, Embedder, EmbeddingConfigProvider, SharedEmbeddings, IDLE_S};
use crate::embedding::{EmbeddingClient, EmbeddingConfig};
use crate::judging::{JudgePlan, DEFAULT_LEVEL};
use crate::models::{new_id, CatalogEntry, Gap, SearchDebugRequest, Service};
use crate::search::{debug_view, tool_detail, tool_text, SearchResult, Searcher, VectorPlan};
use crate::store::PostgresKnowledgeStore;
use crate::text::{fold_collapsed, truncate_chars};

pub const PLUGIN_NAME: &str = "knowledge";
pub const SETTINGS_KEY: &str = "settings";
pub const KEY_RECORD: &str = "embedding_api_key";
pub const READ_CHARS: usize = 8000;
pub const MAX_CHAR_BUDGET: usize = 8000;
pub const GAP_MIN_CHARS: usize = 6;
pub const CATALOG_MAX_DOCS: usize = 40;
pub const CATALOG_REFRESH_S: f64 = 60.0;

pub const GUIDANCE: &str = "## Kho tri thức
Kho tri thức cho biết cơ sở là ai, làm gì, có dịch vụ hay sản phẩm nào, giá, chính sách, quy trình và kiến thức
chuyên môn của cơ sở. Mọi tài liệu trong kho (danh mục, bảng giá, chính sách, sách, cẩm nang…) đều là hiểu biết
của cơ sở; đừng mặc định cơ sở thuộc ngành nào. Cách làm:
- Câu hỏi liên quan đến cơ sở, lĩnh vực của cơ sở, dịch vụ, sản phẩm, giá, chính sách, quy trình hay kiến thức
  chuyên môn: gọi `kb_search` trước khi trả lời. Câu tìm phải đủ ý: câu hỏi nối tiếp (\"còn giá cái đó?\",
  \"gói thì sao?\") thì ghép tên dịch vụ hay chủ đề đang nói vào câu tìm. Câu hỏi có nhiều ý thì tìm từng ý.
- Câu hỏi ngắn, mơ hồ hoặc khách nói theo lời thường (không có tên dịch vụ hay chính sách): viết thêm một
  hay hai cách hỏi khác vào `alternatives` (dùng từ tài liệu hay dùng: tên dịch vụ, tên chính sách), tìm một
  lần thay vì tìm đi tìm lại.
- Khách hỏi theo nhu cầu hay vấn đề (không trùng tên mục nào trong kho): tìm theo nhu cầu đó và theo các dịch vụ,
  chủ đề gần nhất, tổng hợp nhiều đoạn, rồi tư vấn cơ sở giúp được gì dựa trên những gì kho có. Mở đầu bằng điều
  giúp được; không mở đầu bằng \"không có dịch vụ tên đó\" và không tự giới hạn \"chỉ trả lời được trong phạm vi này\".
- Kết quả chưa đủ để trả lời thì tìm lại với từ khác (tên dịch vụ, tên chính sách), hoặc đọc trọn tài liệu
  bằng `kb_read` với mã ở đầu đoạn hay mã trong mục lục kho (khi cần cả bảng, điều kiện, ngoại lệ).
- Được diễn giải, tổng hợp bằng lời của mình từ các đoạn tìm được; không bịa tên dịch vụ, gói, giá hay chính sách
  mà kho không có. Con số (giá, số lượng, thời lượng, phần trăm, ngày) phải lấy đúng như trong đoạn; tự tính thì
  nói rõ là tính từ số nào.
- Chỉ nói chưa có thông tin sau khi đã tìm ít nhất hai cách khác nhau mà không thấy; khi đó nói thật và đề
  nghị nhân viên liên hệ lại, không đoán.
- Không nhắc tên công cụ hay mã tài liệu với khách; trả lời ngắn, tự nhiên, bằng tiếng Việt.";

pub const CATALOG_HEAD: &str = "## Mục lục kho tri thức
Các tài liệu đang có hiệu lực (mã: tiêu đề). Biết tài liệu cần là tài liệu nào thì có thể gọi `kb_read` với mã
đó. Tài liệu vừa thêm có thể chưa có ở đây: vẫn tìm bằng `kb_search` trước khi nói không có.";

const SERVICES_HEAD: &str = "## Dịch vụ đang có
Các dịch vụ cơ sở đang khai báo trong kho tri thức. Chi tiết, giá và điều kiện phải tra bằng `kb_search`. Danh sách
này có thể chưa đủ: dịch vụ hay kiến thức khác vẫn có thể nằm trong tài liệu.";
const SERVICES_MAX: usize = 40;
const SERVICE_DESC_CHARS: usize = 120;

pub fn default_settings(config: &Map<String, Value>) -> Value {
    let str_cfg = |key: &str, default: &str| -> String {
        config
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_string()
    };
    let int_cfg = |key: &str, default: i64| -> i64 {
        config.get(key).and_then(Value::as_i64).unwrap_or(default)
    };
    let float_cfg = |key: &str, default: f64| -> f64 {
        config.get(key).and_then(Value::as_f64).unwrap_or(default)
    };
    let bool_cfg = |key: &str, default: bool| -> bool {
        config.get(key).and_then(Value::as_bool).unwrap_or(default)
    };

    let char_budget = (int_cfg("char_budget", 6000).max(500) as usize).min(MAX_CHAR_BUDGET);

    json!({
        "embedding": {
            "base_url": str_cfg("embedding_base_url", ""),
            "model": str_cfg("embedding_model", "qwen/qwen3-embedding-8b"),
            "dimensions": int_cfg("embedding_dimensions", 1024),
            "query_prefix": str_cfg("embedding_query_prefix", ""),
            "document_prefix": str_cfg("embedding_document_prefix", ""),
            "has_key": false,
            "origin": "profile",
            "chunks_without_vector": 0,
        },
        "judging": {
            "enabled": false,
            "level": DEFAULT_LEVEL,
        },
        "search": {
            "results": int_cfg("results", 6),
            "min_score": float_cfg("vector_min_similarity", 0.35),
            "char_budget": char_budget,
        },
        "benchmark_mode": bool_cfg("benchmark_mode", false),
        "answer": {
            "graph": str_cfg("answer_graph", "on"),
            "origin": "profile",
            "unsure_reply": UNSURE_REPLY,
        },
    })
}

fn merge_value(base: Value, saved: Option<&Value>) -> Value {
    let Some(saved) = saved else {
        return base;
    };
    if saved.is_null() {
        return base;
    }
    match (base, saved) {
        (Value::Object(mut base_map), Value::Object(saved_map)) => {
            for (k, v) in saved_map {
                if base_map.contains_key(k) {
                    base_map.insert(k.clone(), v.clone());
                }
            }
            Value::Object(base_map)
        }
        (_, other) => other.clone(),
    }
}

/// Reads settings & sealed embedding key from `ctx.storage` without holding a back-reference
/// to `KnowledgeRuntime` (avoiding cyclic `Arc`s).
pub struct SettingsLoader {
    ctx: PluginContext,
}

impl SettingsLoader {
    pub fn new(ctx: PluginContext) -> Self {
        Self { ctx }
    }

    pub async fn settings(&self) -> anyhow::Result<Value> {
        let saved = self.ctx.storage.get(SETTINGS_KEY).await?;
        let has_key = self.ctx.storage.get(KEY_RECORD).await?.is_some();

        let base = default_settings(&self.ctx.config);
        let saved_obj = saved.as_ref().and_then(Value::as_object);
        let mut merged = Map::new();
        if let Value::Object(base_map) = base {
            for (key, base_val) in base_map {
                let saved_val = saved_obj.and_then(|m| m.get(&key));
                let default_graph = base_val.get("graph").cloned();
                let mut value = merge_value(base_val, saved_val);
                // Nhóm `answer` chưa được người dùng chủ động lưu: bỏ `graph` đã nằm sẵn trong DB, lấy mặc định của profile.
                if key == "answer" && value.get("origin").and_then(Value::as_str) != Some("saved") {
                    if let (Some(map), Some(graph)) = (value.as_object_mut(), default_graph) {
                        map.insert("graph".to_string(), graph);
                        map.insert("origin".to_string(), Value::String("profile".to_string()));
                    }
                }
                merged.insert(key, value);
            }
        }
        if let Some(Value::Object(emb)) = merged.get_mut("embedding") {
            emb.insert("has_key".to_string(), Value::Bool(has_key));
        }
        Ok(Value::Object(merged))
    }
}

#[async_trait]
impl EmbeddingConfigProvider for SettingsLoader {
    async fn embedding_config(&self) -> anyhow::Result<EmbeddingConfig> {
        let settings = self.settings().await?;
        let emb = settings.get("embedding");

        let sealed = self.ctx.storage.get(KEY_RECORD).await?;
        let (api_key, key_broken) = match sealed {
            Some(Value::String(ref raw)) => match self.ctx.decrypt(raw) {
                Ok(plain) => (plain, false),
                Err(_) => (String::new(), true),
            },
            _ => (String::new(), false),
        };

        let get_str = |field: &str| -> String {
            emb.and_then(|e| e.get(field))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let dimensions = emb
            .and_then(|e| e.get("dimensions"))
            .and_then(Value::as_u64)
            .unwrap_or(1024) as usize;

        Ok(EmbeddingConfig {
            base_url: get_str("base_url"),
            model: get_str("model"),
            dimensions,
            query_prefix: get_str("query_prefix"),
            document_prefix: get_str("document_prefix"),
            api_key,
            key_broken,
        })
    }
}

/// Shared runtime state for the `knowledge` retrieval/search/RAG plugin.
pub struct KnowledgeRuntime {
    pub ctx: PluginContext,
    pub store: Arc<PostgresKnowledgeStore>,
    pub settings_loader: Arc<SettingsLoader>,
    pub client: Arc<EmbeddingClient>,
    pub embedder: Arc<Embedder>,
    pub searcher: Arc<Searcher>,
    zone: Tz,
    vector_timeout_s: f64,
    judge_timeout_s: f64,
    catalog_max: usize,
    catalog: RwLock<Vec<CatalogEntry>>,
    services: RwLock<Vec<Service>>,
    catalog_changed: Notify,
}

impl KnowledgeRuntime {
    pub fn new(ctx: PluginContext) -> Self {
        let store = Arc::new(PostgresKnowledgeStore::new(
            ctx.db.clone(),
            ctx.tenant_id.clone(),
            ctx.agent_name.clone(),
        ));
        let settings_loader = Arc::new(SettingsLoader::new(ctx.clone()));
        let client = Arc::new(EmbeddingClient::new());

        let idle_s = ctx
            .config
            .get("embedding_idle_s")
            .and_then(Value::as_f64)
            .unwrap_or(IDLE_S);
        let embedder = Arc::new(Embedder::new(
            store.clone(),
            client.clone(),
            settings_loader.clone(),
            idle_s,
        ));

        let expand_chars = ctx
            .config
            .get("expand_chars")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let searcher = Arc::new(Searcher::new(store.clone(), expand_chars));

        let tz_name = ctx
            .config
            .get("timezone")
            .and_then(Value::as_str)
            .unwrap_or("Asia/Ho_Chi_Minh");
        let zone = match core_context::parse_timezone(tz_name) {
            Ok(z) => z,
            Err(_) => {
                tracing::warn!("unknown time zone {tz_name}; using UTC");
                Tz::UTC
            }
        };

        let vector_timeout_s = ctx
            .config
            .get("vector_timeout_s")
            .and_then(Value::as_f64)
            .unwrap_or(10.0);
        let judge_timeout_s = ctx
            .config
            .get("judge_timeout_s")
            .and_then(Value::as_f64)
            .unwrap_or(4.0);
        let catalog_max = ctx
            .config
            .get("catalog_max_docs")
            .and_then(Value::as_i64)
            .unwrap_or(CATALOG_MAX_DOCS as i64)
            .max(0) as usize;

        Self {
            ctx,
            store,
            settings_loader,
            client,
            embedder,
            searcher,
            zone,
            vector_timeout_s,
            judge_timeout_s,
            catalog_max,
            catalog: RwLock::new(Vec::new()),
            services: RwLock::new(Vec::new()),
            catalog_changed: Notify::new(),
        }
    }

    pub fn zone(&self) -> Tz {
        self.zone
    }

    pub fn today(&self) -> NaiveDate {
        Utc::now().with_timezone(&self.zone).date_naive()
    }

    pub fn asked_on(&self, moment: DateTime<Utc>) -> NaiveDate {
        moment.with_timezone(&self.zone).date_naive()
    }

    pub fn changed(&self) {
        self.embedder.wake();
        self.catalog_changed.notify_one();
    }

    pub fn shared_embeddings(&self) -> Arc<dyn EmbeddingService> {
        Arc::new(SharedEmbeddings::new(
            self.settings_loader.clone(),
            self.client.clone(),
            self.embedder.clone(),
        ))
    }

    pub async fn settings(&self) -> anyhow::Result<Value> {
        self.settings_loader.settings().await
    }

    pub async fn embedding_config(&self) -> anyhow::Result<EmbeddingConfig> {
        self.settings_loader.embedding_config().await
    }

    pub async fn vector_plan(&self, search_settings: &Value) -> anyhow::Result<Option<VectorPlan>> {
        if !self.embedding_config().await?.ready() {
            return Ok(None);
        }
        let min_similarity = search_settings
            .get("min_score")
            .and_then(Value::as_f64)
            .unwrap_or(0.35);
        Ok(Some(VectorPlan {
            min_similarity,
            timeout_s: self.vector_timeout_s,
            embedder: self.embedder.clone(),
        }))
    }

    pub async fn judge_plan(&self) -> anyhow::Result<Option<JudgePlan>> {
        let settings = self.settings().await?;
        let judging = settings.get("judging");
        let enabled = judging
            .and_then(|j| j.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !enabled {
            return Ok(None);
        }
        let level = judging
            .and_then(|j| j.get("level"))
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_LEVEL)
            .to_string();
        Ok(Some(JudgePlan::new(
            self.ctx.services.judge(),
            level,
            self.judge_timeout_s,
        )))
    }

    pub async fn refresh_catalog(&self) -> anyhow::Result<()> {
        if self.catalog_max == 0 {
            if let Ok(mut guard) = self.catalog.write() {
                guard.clear();
            }
            return Ok(());
        }
        self.store.require_ready().await?;
        let found = self
            .store
            .catalog(self.today(), (self.catalog_max + 1) as i64)
            .await?;
        if let Ok(mut guard) = self.catalog.write() {
            if found.len() <= self.catalog_max {
                *guard = found;
            } else {
                guard.clear();
            }
        }
        Ok(())
    }

    /// Keeps the old snapshot when the read fails (the caller logs the error).
    async fn refresh_services(&self) -> anyhow::Result<()> {
        self.store.require_ready().await?;
        let mut found = self.store.services().await?;
        found.retain(|s| s.enabled);
        found.truncate(SERVICES_MAX);
        if let Ok(mut guard) = self.services.write() {
            *guard = found;
        }
        Ok(())
    }

    fn services_snapshot(&self) -> Vec<Service> {
        self.services
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub async fn keep_catalog(&self) {
        let interval = Duration::from_secs_f64(CATALOG_REFRESH_S);
        loop {
            if let Err(err) = self.refresh_catalog().await {
                tracing::warn!("knowledge catalog not read: {err}");
            }
            if let Err(err) = self.refresh_services().await {
                tracing::warn!("knowledge services not read: {err}");
            }
            tokio::select! {
                _ = self.catalog_changed.notified() => {}
                _ = tokio::time::sleep(interval) => {}
            }
        }
    }

    pub fn catalog_snapshot(&self) -> Vec<CatalogEntry> {
        self.catalog
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub async fn record_gap(&self, question: &str, channel: &str) -> anyhow::Result<()> {
        let folded = fold_collapsed(question);
        if folded.chars().count() < GAP_MIN_CHARS {
            return Ok(());
        }
        let gap = Gap {
            id: new_id("gap"),
            folded,
            question: truncate_chars(question.trim(), 500).to_string(),
            count: 1,
            channel: channel.to_string(),
            last_asked_at: Utc::now(),
            state: "open".to_string(),
        };
        self.store.record_gap(&gap).await
    }

    pub async fn search_for(
        &self,
        query: &str,
        variants: &[String],
        now: DateTime<Utc>,
        channel: &str,
        results_override: Option<usize>,
    ) -> anyhow::Result<SearchResult> {
        self.store.require_ready().await?;
        let all_settings = self.settings().await?;
        let search_settings = all_settings
            .get("search")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let results = results_override.unwrap_or_else(|| {
            search_settings
                .get("results")
                .and_then(Value::as_u64)
                .unwrap_or(6) as usize
        });
        let char_budget = (search_settings
            .get("char_budget")
            .and_then(Value::as_u64)
            .unwrap_or(6000) as usize)
            .min(MAX_CHAR_BUDGET);

        let services = self.store.services().await?;
        let vector = self.vector_plan(&search_settings).await?;
        let judge = self.judge_plan().await?;
        let cleaned_variants: Vec<String> = variants
            .iter()
            .filter(|t| t.trim().chars().count() >= 2)
            .map(|t| truncate_chars(t, 300).to_string())
            .collect();

        let result = self
            .searcher
            .search(
                query,
                self.asked_on(now),
                results,
                char_budget,
                &services,
                vector,
                &cleaned_variants,
                judge,
            )
            .await?;

        if result.final_hits.is_empty() {
            if let Err(err) = self.record_gap(query, channel).await {
                tracing::warn!("failed to record kb_gap: {err:#}");
            }
        }
        Ok(result)
    }
}

// ============================================================================
// Tools: kb_search & kb_read
// ============================================================================

#[derive(Debug, Deserialize)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    alternatives: Vec<String>,
    #[serde(default)]
    results: Option<usize>,
}

pub struct KbSearchTool {
    spec: ToolSpecMeta,
    runtime: Arc<KnowledgeRuntime>,
}

impl KbSearchTool {
    pub fn new(runtime: Arc<KnowledgeRuntime>) -> Self {
        let spec = ToolSpecMeta {
            name: "kb_search".to_string(),
            description: "Tìm trong kho tri thức của cơ sở (mọi tài liệu: dịch vụ, sản phẩm, giá, chính sách, quy trình, kiến thức chuyên môn…). Trả về các đoạn liên quan kèm mã tài liệu. Câu tìm phải đủ ý; chưa thấy thì tìm lại bằng từ khác.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 2,
                        "maxLength": 300,
                        "description": "Điều cần tìm, đủ ý (câu hỏi nối tiếp thì ghép chủ đề đang nói), bằng lời của khách hoặc từ khóa (tên dịch vụ, sản phẩm, chủ đề, nhu cầu...)"
                    },
                    "alternatives": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 2,
                        "default": [],
                        "description": "Tối đa hai cách hỏi khác của cùng ý (tên dịch vụ, tên chính sách, từ tài liệu hay dùng), tìm cùng lúc với câu tìm. Dùng khi câu hỏi ngắn hay mơ hồ."
                    },
                    "results": {
                        "type": ["integer", "null"],
                        "minimum": 1,
                        "maximum": 10,
                        "description": "Số đoạn muốn lấy (mặc định theo cài đặt)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            timeout_s: 20.0,
            max_result_chars: 9000,
            read_only: true,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internal,
        };
        Self { spec, runtime }
    }
}

#[async_trait]
impl ToolHandler for KbSearchTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: SearchArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => return ToolOutput::err(format!("Tham số kb_search không hợp lệ: {err}")),
        };
        let query = parsed.query.trim();
        let qlen = query.chars().count();
        if !(2..=300).contains(&qlen) {
            return ToolOutput::err("query phải dài từ 2 đến 300 ký tự.");
        }
        if parsed.alternatives.len() > 2 {
            return ToolOutput::err("alternatives tối đa 2 phần tử.");
        }
        if let Some(r) = parsed.results {
            if !(1..=10).contains(&r) {
                return ToolOutput::err("results phải từ 1 đến 10.");
            }
        }

        match self
            .runtime
            .search_for(
                query,
                &parsed.alternatives,
                ctx.now,
                ctx.channel.as_deref().unwrap_or(""),
                parsed.results,
            )
            .await
        {
            Ok(result) => ToolOutput::ok(tool_text(&result)).with_detail(tool_detail(&result)),
            Err(err) => ToolOutput::err(format!("Kho tri thức chưa sẵn sàng: {err}")),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ReadArgs {
    doc_code: String,
}

pub struct KbReadTool {
    spec: ToolSpecMeta,
    runtime: Arc<KnowledgeRuntime>,
}

impl KbReadTool {
    pub fn new(runtime: Arc<KnowledgeRuntime>) -> Self {
        let spec = ToolSpecMeta {
            name: "kb_read".to_string(),
            description: "Đọc trọn một tài liệu của kho theo mã tài liệu (mã ở đầu đoạn kb_search trả về hoặc mã trong mục lục kho), khi cần cả bảng, điều kiện hay ngoại lệ.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "doc_code": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 120,
                        "description": "Mã ở đầu một đoạn kb_search trả về hoặc mã trong mục lục kho (mã tài liệu hoặc mã nguồn)."
                    }
                },
                "required": ["doc_code"],
                "additionalProperties": false
            }),
            timeout_s: 10.0,
            max_result_chars: READ_CHARS + 200,
            read_only: true,
            prompt_args: Vec::new(),
            network: ToolNetwork::Internal,
        };
        Self { spec, runtime }
    }
}

#[async_trait]
impl ToolHandler for KbReadTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let parsed: ReadArgs = match serde_json::from_value(args) {
            Ok(v) => v,
            Err(err) => return ToolOutput::err(format!("Tham số kb_read không hợp lệ: {err}")),
        };
        let code = parsed.doc_code.trim();
        let clen = code.chars().count();
        if !(1..=120).contains(&clen) {
            return ToolOutput::err("doc_code phải dài từ 1 đến 120 ký tự.");
        }

        if let Err(err) = self.runtime.store.require_ready().await {
            return ToolOutput::err(format!("Kho tri thức chưa sẵn sàng: {err}"));
        }

        let source = match self
            .runtime
            .store
            .in_force(code, self.runtime.asked_on(ctx.now))
            .await
        {
            Ok(Some(s)) => s,
            Ok(None) => {
                return ToolOutput::err(format!(
                    "Không có tài liệu mã {} đang có hiệu lực trong kho.",
                    parsed.doc_code
                ));
            }
            Err(err) => {
                return ToolOutput::err(format!("Lỗi đọc kho tri thức: {err}"));
            }
        };

        let body = truncate_chars(&source.markdown, READ_CHARS);
        let more = if source.markdown.chars().count() > READ_CHARS {
            "\n\n…(còn tiếp; tìm bằng kb_search để lấy phần cần)"
        } else {
            ""
        };
        let doc_id = source.doc_code.as_deref().unwrap_or(&source.id);
        let text = format!("{doc_id} · {}\n\n{body}{more}", source.title);

        ToolOutput::ok(text).with_detail(json!({
            "doc_ids": [doc_id],
            "source_id": source.id,
            "chars": body.chars().count(),
        }))
    }
}

// ============================================================================
// Prompt Sections: Session ("knowledge") & Turn ("knowledge_catalog")
// ============================================================================

pub struct KnowledgeGuidanceSection;

impl SessionSectionProvider for KnowledgeGuidanceSection {
    fn name(&self) -> &str {
        "knowledge"
    }

    fn render(&self, env: &PromptEnv, _data: &SessionData) -> Option<String> {
        if env.tool_names.iter().any(|t| t == "kb_search") {
            Some(GUIDANCE.to_string())
        } else {
            None
        }
    }
}

pub struct KnowledgeCatalogSection {
    runtime: Arc<KnowledgeRuntime>,
}

impl KnowledgeCatalogSection {
    pub fn new(runtime: Arc<KnowledgeRuntime>) -> Self {
        Self { runtime }
    }
}

impl TurnSectionProvider for KnowledgeCatalogSection {
    fn name(&self) -> &str {
        "knowledge_catalog"
    }

    fn render(&self, env: &PromptEnv, _turn: &TurnInfo) -> Option<String> {
        if !env.tool_names.iter().any(|t| t == "kb_read") {
            return None;
        }
        let entries: Vec<CatalogEntry> = self.runtime.catalog_snapshot();
        let services = self.runtime.services_snapshot();
        let mut blocks: Vec<String> = Vec::new();
        if !services.is_empty() {
            let lines = services
                .iter()
                .map(|s| {
                    let desc = truncate_chars(s.description.trim(), SERVICE_DESC_CHARS)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if desc.is_empty() {
                        format!("- {}", s.name)
                    } else {
                        format!("- {}: {desc}", s.name)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            blocks.push(format!("{SERVICES_HEAD}\n{lines}"));
        }
        if !entries.is_empty() {
            let lines = entries
                .iter()
                .map(|e| format!("- {}: {}", e.code, e.title))
                .collect::<Vec<_>>()
                .join("\n");
            blocks.push(format!("{CATALOG_HEAD}\n{lines}"));
        }
        if blocks.is_empty() {
            None
        } else {
            Some(blocks.join("\n\n"))
        }
    }
}

// ============================================================================
// Background Catalog Refresh Job
// ============================================================================

struct CatalogJobRunner {
    runtime: Arc<KnowledgeRuntime>,
}

#[async_trait]
impl PluginJobRunner for CatalogJobRunner {
    async fn run(&self) {
        self.runtime.keep_catalog().await;
    }
}

// ============================================================================
// Admin Route: POST /search/debug
// ============================================================================

async fn search_debug_handler(
    State(runtime): State<Arc<KnowledgeRuntime>>,
    Json(body): Json<SearchDebugRequest>,
) -> Response {
    let qlen = body.question.trim().chars().count();
    if !(1..=1000).contains(&qlen) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "detail": "Câu hỏi phải dài từ 1 đến 1000 ký tự." })),
        )
            .into_response();
    }

    if let Err(err) = runtime.store.require_ready().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "detail": err.to_string() })),
        )
            .into_response();
    }

    let settings = match runtime.settings().await {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "detail": err.to_string() })),
            )
                .into_response();
        }
    };
    let search_settings = settings.get("search").cloned().unwrap_or_else(|| json!({}));
    let results = search_settings
        .get("results")
        .and_then(Value::as_u64)
        .unwrap_or(6) as usize;
    let char_budget = (search_settings
        .get("char_budget")
        .and_then(Value::as_u64)
        .unwrap_or(6000) as usize)
        .min(MAX_CHAR_BUDGET);
    let min_score = search_settings
        .get("min_score")
        .and_then(Value::as_f64)
        .unwrap_or(0.35);

    let services = match runtime.store.services().await {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "detail": err.to_string() })),
            )
                .into_response();
        }
    };
    let vector = match runtime.vector_plan(&search_settings).await {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "detail": err.to_string() })),
            )
                .into_response();
        }
    };
    let judge = match runtime.judge_plan().await {
        Ok(j) => j,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "detail": err.to_string() })),
            )
                .into_response();
        }
    };

    match runtime
        .searcher
        .search(
            &body.question,
            body.as_of,
            results,
            char_budget,
            &services,
            vector,
            &[],
            judge,
        )
        .await
    {
        Ok(result) => (StatusCode::OK, Json(debug_view(&result, min_score))).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "detail": err.to_string() })),
        )
            .into_response(),
    }
}

/// Builds the `POST /search/debug` router bound to an existing `Arc<KnowledgeRuntime>`.
pub fn search_debug_router_for_runtime(runtime: Arc<KnowledgeRuntime>) -> Router {
    Router::new()
        .route("/search/debug", post(search_debug_handler))
        .with_state(runtime)
}

/// Builds the `POST /search/debug` router directly from a `PluginContext`.
pub fn search_debug_router(ctx: PluginContext) -> Router {
    let runtime = Arc::new(KnowledgeRuntime::new(ctx));
    search_debug_router_for_runtime(runtime)
}

// ============================================================================
// KnowledgePlugin (AgentPlugin)
// ============================================================================

#[derive(Default)]
pub struct KnowledgePlugin {
    pub extra_admin_router: Option<Router>,
}

impl KnowledgePlugin {
    pub fn new() -> Self {
        Self {
            extra_admin_router: None,
        }
    }

    pub fn with_admin_router(router: Router) -> Self {
        Self {
            extra_admin_router: Some(router),
        }
    }
}

#[async_trait]
impl AgentPlugin for KnowledgePlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let runtime = Arc::new(KnowledgeRuntime::new(ctx.clone()));

        ctx.services.provide_embeddings(runtime.shared_embeddings());

        let mut admin_router = search_debug_router_for_runtime(runtime.clone());
        if let Some(extra) = &self.extra_admin_router {
            admin_router = admin_router.merge(extra.clone());
        }

        let mut bundle = PluginBundle::default();
        bundle.admin_routes = Some(admin_router);
        bundle.tools = vec![
            Arc::new(KbSearchTool::new(runtime.clone())),
            Arc::new(KbReadTool::new(runtime.clone())),
        ];
        bundle.session_sections = vec![Arc::new(KnowledgeGuidanceSection)];
        bundle.turn_sections = vec![Arc::new(KnowledgeCatalogSection::new(runtime.clone()))];
        bundle.turn_graph = Some(Arc::new(answer_graph(runtime.clone())));
        bundle.background_jobs = vec![
            PluginBackgroundJob {
                plugin: PLUGIN_NAME.to_string(),
                name: "embed".to_string(),
                runner: Arc::new(EmbedJobRunner::new(runtime.embedder.clone())),
            },
            PluginBackgroundJob {
                plugin: PLUGIN_NAME.to_string(),
                name: "catalog".to_string(),
                runner: Arc::new(CatalogJobRunner {
                    runtime: runtime.clone(),
                }),
            },
        ];

        Ok(bundle)
    }
}
