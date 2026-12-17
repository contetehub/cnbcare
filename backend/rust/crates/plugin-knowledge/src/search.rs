//! Hybrid knowledge search pipeline:
//! question understanding -> parallel keyword (BM25 tsvector) + vector (pgvector cosine) ->
//! `vector_first` per variant -> RRF across variants -> service boost -> per-document cap ->
//! optional parent section expansion -> optional JEV judging -> character budget packing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use serde_json::{json, Map, Value};

use crate::embedder::Embedder;
use crate::embedding::{format_seconds, EmbeddingErrorKind};
use crate::fusion::{rank_fusion, vector_first};
use crate::judging::{judge_hits, JudgeOutcome, JudgePlan, JudgeReason, JUDGED};
use crate::models::{Hit, Service};
use crate::section::{in_section, parent_of, widen};
use crate::store::PostgresKnowledgeStore;
use crate::text::{fold, fold_collapsed, query_terms, recognise, truncate_chars};

pub const CANDIDATES: i64 = 40;
pub const SERVICE_BOOST: f64 = 1.25;
pub const PER_DOCUMENT: usize = 3;
pub const MAX_QUERIES: usize = 3;
pub const EXCERPT_CHARS: usize = 280;
pub const NO_VECTOR: &str = "Embedding chưa bật: chỉ tìm bằng từ khóa.";
pub const VECTOR_FAILED: &str = "Lỗi khi tìm theo nghĩa: lượt này chỉ tìm bằng từ khóa.";

#[derive(Clone)]
pub struct VectorPlan {
    pub min_similarity: f64,
    pub timeout_s: f64,
    pub embedder: Arc<Embedder>,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub question: String,
    pub folded: String,
    pub terms: Vec<String>,
    pub services: Vec<String>,
    pub as_of: NaiveDate,
    pub candidates: Vec<Hit>,
    pub vector: Vec<Hit>,
    pub fused: Vec<Hit>,
    pub final_hits: Vec<Hit>,
    pub keyword_ms: f64,
    pub vector_ms: f64,
    pub vector_note: Option<String>,
    pub vector_skip: Option<String>,
    pub fusion: bool,
    pub total_ms: f64,
    pub variants: Vec<String>,
    pub judge: Option<JudgeOutcome>,
}

impl SearchResult {
    pub fn vector_used(&self) -> bool {
        self.vector_note.is_none()
    }
}

struct VectorOutcome {
    hits: Vec<Hit>,
    ms: f64,
    note: Option<String>,
    skip: Option<String>,
}

struct Branch {
    keyword: Vec<Hit>,
    keyword_ms: f64,
    vector: VectorOutcome,
}

impl Branch {
    fn fused(&self) -> bool {
        self.vector.note.is_none() && !self.vector.hits.is_empty()
    }

    fn ranked(&self) -> Vec<Hit> {
        if self.fused() {
            vector_first(&self.vector.hits, &self.keyword)
        } else {
            self.keyword.clone()
        }
    }
}

pub struct Searcher {
    store: Arc<PostgresKnowledgeStore>,
    expand_chars: usize,
}

impl Searcher {
    pub fn new(store: Arc<PostgresKnowledgeStore>, expand_chars: usize) -> Self {
        Self {
            store,
            expand_chars,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search(
        &self,
        question: &str,
        as_of: NaiveDate,
        results: usize,
        char_budget: usize,
        services: &[Service],
        vector: Option<VectorPlan>,
        variants: &[String],
        judge: Option<JudgePlan>,
        include_staff: bool,
    ) -> anyhow::Result<SearchResult> {
        let started = Instant::now();
        let asked = distinct_queries(question, variants);

        let mut named_seen = HashSet::new();
        let mut named = Vec::new();
        for text in &asked {
            for code in recognise(text, services) {
                if named_seen.insert(code.clone()) {
                    named.push(code);
                }
            }
        }

        let wanted = query_terms(question);

        let branches = if asked.is_empty() {
            vec![Branch {
                keyword: Vec::new(),
                keyword_ms: 0.0,
                vector: VectorOutcome {
                    hits: Vec::new(),
                    ms: 0.0,
                    note: if vector.is_none() {
                        Some(NO_VECTOR.to_string())
                    } else {
                        None
                    },
                    skip: if vector.is_none() {
                        Some("off".to_string())
                    } else {
                        None
                    },
                },
            }]
        } else if asked.len() == 1 {
            vec![
                self.run_branch(&asked[0], as_of, vector.as_ref(), include_staff)
                    .await?,
            ]
        } else {
            let mut handles = Vec::with_capacity(asked.len());
            for (idx, text) in asked.iter().cloned().enumerate() {
                let store = self.store.clone();
                let plan = vector.clone();
                handles.push(tokio::spawn(async move {
                    let branch =
                        run_branch_with(store, &text, as_of, plan.as_ref(), include_staff).await?;
                    Ok::<(usize, Branch), anyhow::Error>((idx, branch))
                }));
            }
            let mut indexed = Vec::with_capacity(handles.len());
            for handle in handles {
                indexed.push(handle.await??);
            }
            indexed.sort_by_key(|(idx, _)| *idx);
            indexed.into_iter().map(|(_, b)| b).collect()
        };

        let candidates = union_hits(branches.iter().flat_map(|b| b.keyword.iter()));
        let found = union_hits(branches.iter().flat_map(|b| b.vector.hits.iter()));

        let outcome = branches
            .iter()
            .find(|b| b.vector.note.is_none())
            .map(|b| &b.vector)
            .unwrap_or(&branches[0].vector);
        let fusion = branches.iter().any(Branch::fused);

        let ranked = if branches.len() == 1 {
            branches[0].ranked()
        } else {
            let lists: Vec<Vec<Hit>> = branches.iter().map(Branch::ranked).collect();
            rank_fusion(&lists)
        };

        let named_set: HashSet<&str> = named.iter().map(String::as_str).collect();
        let mut boosted: Vec<Hit> = ranked
            .iter()
            .map(|hit| boosted_hit(hit, &named_set))
            .collect();
        boosted.sort_by(|a, b| b.score.total_cmp(&a.score));

        let mut spread = spread_hits(&boosted);
        if self.expand_chars > 0 && !spread.is_empty() {
            let split_at = spread.len().min(JUDGED);
            let mut widened = self.widened(&spread[..split_at]).await?;
            widened.extend(spread.drain(split_at..));
            spread = widened;
        }

        let used_variants: Vec<String> = if asked.len() > 1 {
            asked[1..].to_vec()
        } else {
            Vec::new()
        };

        let judged = match &judge {
            None => None,
            Some(plan) => {
                let top = &spread[..spread.len().min(JUDGED)];
                Some(judge_hits(plan, question, &used_variants, top).await)
            }
        };

        let source_for_pack: &[Hit] = match &judged {
            Some(outcome) if outcome.judged() => &outcome.kept,
            _ => &spread,
        };
        let final_hits = pack_hits(source_for_pack, results, char_budget);

        let keyword_ms = branches
            .iter()
            .map(|b| b.keyword_ms)
            .reduce(f64::max)
            .unwrap_or(0.0);
        let vector_ms = branches
            .iter()
            .map(|b| b.vector.ms)
            .reduce(f64::max)
            .unwrap_or(0.0);

        Ok(SearchResult {
            question: question.to_string(),
            folded: fold(question).trim().to_string(),
            terms: wanted,
            services: named,
            as_of,
            candidates,
            vector: found,
            fused: ranked,
            final_hits,
            keyword_ms,
            vector_ms,
            vector_note: outcome.note.clone(),
            vector_skip: outcome.skip.clone(),
            fusion,
            total_ms: started.elapsed().as_secs_f64() * 1000.0,
            variants: used_variants,
            judge: judged,
        })
    }

    async fn widened(&self, hits: &[Hit]) -> anyhow::Result<Vec<Hit>> {
        let sections: Vec<(String, String)> = hits
            .iter()
            .filter_map(|h| {
                let p = parent_of(&h.chunk.path);
                if p.is_empty() {
                    None
                } else {
                    Some((h.chunk.source_id.clone(), p))
                }
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        if sections.is_empty() {
            return Ok(hits.to_vec());
        }

        let found = self.store.section_chunks(&sections).await?;
        let mut covered: HashSet<String> = HashSet::new();
        let mut out = Vec::with_capacity(hits.len());

        for hit in hits {
            if covered.contains(&hit.chunk.id) {
                continue;
            }
            let parent = parent_of(&hit.chunk.path);
            let members: Vec<_> = if parent.is_empty() {
                Vec::new()
            } else {
                found
                    .iter()
                    .filter(|c| {
                        c.source_id == hit.chunk.source_id
                            && in_section(&c.path, &parent)
                            && !covered.contains(&c.id)
                    })
                    .cloned()
                    .collect()
            };
            let (wide, taken) = widen(hit, &members, self.expand_chars);
            covered.extend(taken);
            out.push(wide);
        }
        Ok(out)
    }

    async fn run_branch(
        &self,
        text: &str,
        as_of: NaiveDate,
        plan: Option<&VectorPlan>,
        include_staff: bool,
    ) -> anyhow::Result<Branch> {
        run_branch_with(self.store.clone(), text, as_of, plan, include_staff).await
    }
}

async fn run_branch_with(
    store: Arc<PostgresKnowledgeStore>,
    text: &str,
    as_of: NaiveDate,
    plan: Option<&VectorPlan>,
    include_staff: bool,
) -> anyhow::Result<Branch> {
    let wanted = query_terms(text);
    let kw_store = store.clone();
    let vec_store = store;

    let kw_fut = async move {
        let started = Instant::now();
        let found = kw_store
            .search(&wanted, as_of, CANDIDATES, include_staff)
            .await?;
        Ok::<(Vec<Hit>, f64), anyhow::Error>((found, started.elapsed().as_secs_f64() * 1000.0))
    };

    let vec_fut = run_vector_branch(vec_store, text, as_of, plan, include_staff);
    let (kw_res, vec_outcome) = tokio::join!(kw_fut, vec_fut);
    let (keyword, keyword_ms) = kw_res?;

    Ok(Branch {
        keyword,
        keyword_ms,
        vector: vec_outcome,
    })
}

async fn run_vector_branch(
    store: Arc<PostgresKnowledgeStore>,
    question: &str,
    as_of: NaiveDate,
    plan: Option<&VectorPlan>,
    include_staff: bool,
) -> VectorOutcome {
    let Some(plan) = plan else {
        return VectorOutcome {
            hits: Vec::new(),
            ms: 0.0,
            note: Some(NO_VECTOR.to_string()),
            skip: Some("off".to_string()),
        };
    };

    let started = Instant::now();
    let spent = || started.elapsed().as_secs_f64() * 1000.0;
    let timeout = Duration::from_secs_f64(plan.timeout_s.max(0.1));

    let embed_res =
        tokio::time::timeout(timeout, plan.embedder.query_vector(question, plan.timeout_s)).await;

    let (vector, space) = match embed_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            let skip = if err.kind == EmbeddingErrorKind::Timeout {
                "timeout"
            } else {
                "error"
            };
            return VectorOutcome {
                hits: Vec::new(),
                ms: spent(),
                note: Some(err.message),
                skip: Some(skip.to_string()),
            };
        }
        Err(_) => {
            return VectorOutcome {
                hits: Vec::new(),
                ms: spent(),
                note: Some(format!(
                    "Nhúng câu hỏi quá {} giây: lượt này chỉ tìm bằng từ khóa.",
                    format_seconds(plan.timeout_s)
                )),
                skip: Some("timeout".to_string()),
            };
        }
    };

    match store
        .vector_search(
            &space,
            &vector,
            as_of,
            CANDIDATES,
            plan.min_similarity,
            include_staff,
        )
        .await
    {
        Ok(hits) => VectorOutcome {
            hits,
            ms: spent(),
            note: None,
            skip: None,
        },
        Err(err) => {
            tracing::warn!("vector search failed: {err:#}");
            VectorOutcome {
                hits: Vec::new(),
                ms: spent(),
                note: Some(VECTOR_FAILED.to_string()),
                skip: Some("error".to_string()),
            }
        }
    }
}

fn distinct_queries(question: &str, variants: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in std::iter::once(question).chain(variants.iter().map(String::as_str)) {
        let key = fold_collapsed(raw);
        if key.is_empty() {
            continue;
        }
        if seen.insert(key) {
            out.push(raw.trim().to_string());
            if out.len() >= MAX_QUERIES {
                break;
            }
        }
    }
    out
}

fn union_hits<'a>(hits: impl Iterator<Item = &'a Hit>) -> Vec<Hit> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for hit in hits {
        if seen.insert(hit.chunk.id.clone()) {
            out.push(hit.clone());
        }
    }
    out
}

fn boosted_hit(hit: &Hit, named: &HashSet<&str>) -> Hit {
    if !named.is_empty()
        && hit
            .chunk
            .services
            .iter()
            .any(|code| named.contains(code.as_str()))
    {
        hit.with_score(hit.score * SERVICE_BOOST)
    } else {
        hit.clone()
    }
}

fn spread_hits(hits: &[Hit]) -> Vec<Hit> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut kept = Vec::with_capacity(hits.len());
    for hit in hits {
        let count = seen.entry(hit.chunk.source_id.as_str()).or_insert(0);
        if *count < PER_DOCUMENT {
            kept.push(hit.clone());
            *count += 1;
        }
    }
    kept
}

fn pack_hits(hits: &[Hit], results: usize, char_budget: usize) -> Vec<Hit> {
    let mut kept = Vec::new();
    let mut used = 0usize;
    for hit in hits.iter().take(results) {
        let size = hit.chunk.body.chars().count();
        if !kept.is_empty() && used + size > char_budget {
            break;
        }
        kept.push(hit.clone());
        used += size;
    }
    kept
}

/// Formats search results for the agent to read.
pub fn tool_text(result: &SearchResult) -> String {
    if result.final_hits.is_empty()
        && result
            .judge
            .as_ref()
            .is_some_and(|j| !j.verdicts.is_empty())
    {
        return "Có đoạn tài liệu gần chủ đề nhưng không đoạn nào đủ căn cứ để trả lời câu hỏi này. Đừng đoán: thử tìm lại với từ khóa khác, hoặc nói với khách là chưa có thông tin và đề nghị chuyển nhân viên."
            .to_string();
    }
    if result.final_hits.is_empty() {
        return "Không có đoạn tài liệu nào khớp câu hỏi này trong kho tri thức. Đừng đoán: thử tìm lại với từ khóa khác (tên dịch vụ, chính sách) hoặc nói với khách là chưa có thông tin và đề nghị chuyển nhân viên."
            .to_string();
    }

    let asked = result.as_of.format("%d/%m/%Y");
    let blocks: Vec<String> = result
        .final_hits
        .iter()
        .enumerate()
        .map(|(idx, hit)| {
            let doc = hit.doc_code.as_deref().unwrap_or(&hit.chunk.source_id);
            format!(
                "[{}] {} · {} · {}\n{}",
                idx + 1,
                doc,
                hit.source_title,
                hit.chunk.path,
                hit.chunk.body
            )
        })
        .collect();
    format!(
        "Tìm thấy {} đoạn (áp dụng ngày {asked}):\n\n{}",
        result.final_hits.len(),
        blocks.join("\n\n---\n\n")
    )
}

/// Compact search metrics recorded into `ToolOutput.detail` for turn tracing.
pub fn tool_detail(result: &SearchResult) -> Value {
    let mut doc_seen = HashSet::new();
    let mut doc_ids = Vec::new();
    for hit in &result.final_hits {
        let id = hit
            .doc_code
            .clone()
            .unwrap_or_else(|| hit.chunk.source_id.clone());
        if doc_seen.insert(id.clone()) {
            doc_ids.push(id);
        }
    }

    let mut map = Map::new();
    map.insert("terms".to_string(), json!(result.terms.len()));
    map.insert("services".to_string(), json!(result.services));
    map.insert("candidates".to_string(), json!(result.candidates.len()));
    map.insert("queries".to_string(), json!(1 + result.variants.len()));
    map.insert(
        "keyword_candidates".to_string(),
        json!(result.candidates.len()),
    );
    map.insert("vector_candidates".to_string(), json!(result.vector.len()));
    map.insert("vector_used".to_string(), json!(result.vector_used()));
    map.insert("vector_ms".to_string(), json!(result.vector_ms.round() as i64));
    map.insert("vector_skip".to_string(), json!(result.vector_skip));
    map.insert(
        "top_similarity".to_string(),
        json!(result
            .vector
            .first()
            .map(|h| round4(h.score))
            .unwrap_or(0.0)),
    );
    map.insert("returned".to_string(), json!(result.final_hits.len()));
    map.insert(
        "top_score".to_string(),
        json!(result
            .final_hits
            .first()
            .map(|h| round4(h.score))
            .unwrap_or(0.0)),
    );
    map.insert("doc_ids".to_string(), json!(doc_ids));
    map.insert(
        "as_of".to_string(),
        json!(result.as_of.format("%Y-%m-%d").to_string()),
    );

    if let Some(outcome) = &result.judge {
        let dropped = outcome.verdicts.iter().filter(|v| !v.kept()).count();
        map.insert("judged".to_string(), json!(outcome.judged()));
        map.insert("judge_dropped".to_string(), json!(dropped));
        map.insert(
            "judge_ms".to_string(),
            json!(outcome.ms.round() as i64),
        );
    }

    Value::Object(map)
}

/// Full stage-by-stage breakdown returned by `POST /search/debug` ("Thử tìm" UI).
pub fn debug_view(result: &SearchResult, min_similarity: f64) -> Value {
    let terms_preview = if result.terms.is_empty() {
        "(không có)".to_string()
    } else {
        result
            .terms
            .iter()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut understand = format!("Từ khóa: {terms_preview}");
    if !result.services.is_empty() {
        understand.push_str(&format!(". Dịch vụ: {}", result.services.join(", ")));
    }
    if !result.variants.is_empty() {
        understand.push_str(&format!(". Cách hỏi khác: {}", result.variants.join(" | ")));
    }

    let mut stages = Vec::new();
    stages.push(stage_json("understand", "Hiểu câu hỏi", 0.0, &understand, &[], false));
    stages.push(stage_json(
        "keyword",
        "Ứng viên từ khóa",
        result.keyword_ms,
        &format!(
            "{} đoạn khớp, chỉ tính nguồn đang dùng vào ngày {}",
            result.candidates.len(),
            result.as_of.format("%Y-%m-%d")
        ),
        &result.candidates[..result.candidates.len().min(20)],
        false,
    ));

    let vector_note = result.vector_note.clone().unwrap_or_else(|| {
        format!(
            "{} đoạn gần nghĩa, độ giống ≥ {}",
            result.vector.len(),
            format_seconds(min_similarity)
        )
    });
    stages.push(stage_json(
        "vector",
        "Ứng viên vector",
        result.vector_ms,
        &vector_note,
        &result.vector[..result.vector.len().min(20)],
        !result.vector_used(),
    ));

    let fused_note = if result.fusion {
        "Các đoạn gần nghĩa đứng trước, các đoạn chỉ khớp từ khóa nối sau."
    } else {
        "Không xếp lại: lượt này chỉ có kết quả từ khóa."
    };
    let fused_slice: &[Hit] = if result.fusion {
        &result.fused[..result.fused.len().min(20)]
    } else {
        &[]
    };
    stages.push(stage_json(
        "fused",
        "Xếp hạng: vector trước, từ khóa sau",
        0.0,
        fused_note,
        fused_slice,
        !result.fusion,
    ));

    stages.extend(judge_stages(result.judge.as_ref()));

    let final_note = if result.final_hits.is_empty() {
        "Không có đoạn nào: agent sẽ nói chưa có thông tin.".to_string()
    } else {
        format!(
            "{} đoạn, tối đa {PER_DOCUMENT} đoạn mỗi tài liệu",
            result.final_hits.len()
        )
    };
    stages.push(stage_json(
        "final",
        "Gói cuối đúng như agent thấy",
        0.0,
        &final_note,
        &result.final_hits,
        false,
    ));

    json!({
        "question": result.question,
        "folded": result.folded,
        "services": result.services,
        "total_ms": round1(result.total_ms),
        "stages": stages,
    })
}

fn judge_stages(outcome: Option<&JudgeOutcome>) -> Vec<Value> {
    let Some(outcome) = outcome else {
        return Vec::new();
    };
    if !outcome.judged() {
        return vec![stage_json(
            "judge",
            "Bộ chấm Jev",
            outcome.ms,
            outcome.note.as_deref().unwrap_or(""),
            &[],
            true,
        )];
    }

    let dropped: Vec<&crate::judging::Verdict> =
        outcome.verdicts.iter().filter(|v| !v.kept()).collect();
    let weak_count = dropped
        .iter()
        .filter(|v| v.reason == JudgeReason::Weak)
        .count();
    let no_ev_count = dropped
        .iter()
        .filter(|v| v.reason == JudgeReason::NoEvidence)
        .count();

    let mut why_parts = Vec::new();
    if weak_count > 0 {
        why_parts.push(format!("{weak_count} kém hơn hẳn đoạn tốt nhất"));
    }
    if no_ev_count > 0 {
        why_parts.push(format!("{no_ev_count} không đoạn nào đủ căn cứ"));
    }
    let mut note = format!(
        "Giữ {}/{} đoạn, xếp theo khả năng nêu đúng điều khách hỏi",
        outcome.kept.len(),
        outcome.verdicts.len()
    );
    if !why_parts.is_empty() {
        note.push_str(&format!("; bỏ {}", why_parts.join(", ")));
    }

    let dropped_hits: Vec<Hit> = dropped
        .iter()
        .map(|v| v.hit.with_score(v.ranks))
        .collect();
    let dropped_note = if dropped_hits.is_empty() {
        "Không bỏ đoạn nào.".to_string()
    } else {
        format!("{} đoạn không đưa cho agent", dropped_hits.len())
    };

    vec![
        stage_json("judge", "Bộ chấm Jev: giữ", outcome.ms, &note, &outcome.kept, false),
        stage_json(
            "judge_dropped",
            "Bộ chấm Jev: bỏ",
            0.0,
            &dropped_note,
            &dropped_hits,
            dropped_hits.is_empty(),
        ),
    ]
}

fn stage_json(
    stage_id: &str,
    title: &str,
    ms: f64,
    note: &str,
    hits: &[Hit],
    skipped: bool,
) -> Value {
    let candidates: Vec<Value> = hits
        .iter()
        .map(|hit| {
            json!({
                "chunk_id": hit.chunk.id,
                "doc_code": hit.doc_code,
                "source_title": hit.source_title,
                "path": hit.chunk.path,
                "excerpt": truncate_chars(&hit.chunk.body, EXCERPT_CHARS),
                "score": round4(hit.score),
            })
        })
        .collect();

    json!({
        "id": stage_id,
        "title": title,
        "ms": round1(ms),
        "note": note,
        "skipped": skipped,
        "candidates": candidates,
    })
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
