//! Full `knowledge` plugin wiring (`FullKnowledgePlugin`), combining retrieval/RAG
//! components from `plugin-knowledge` with all admin/ingest routes on a single shared
//! `Arc<KnowledgeRuntime>`.

use std::sync::Arc;

use agent_proto::{
    AgentPlugin, PluginBackgroundJob, PluginBundle, PluginContext, PluginJobRunner,
};
use async_trait::async_trait;
use axum::Router;

use plugin_knowledge::{
    answer_graph, search_debug_router_for_runtime, EmbedJobRunner, KbReadTool, KbSearchTool,
    KnowledgeCatalogSection, KnowledgeGuidanceSection, KnowledgeRuntime, PLUGIN_NAME,
};

use crate::routes::build_admin_router;

/// Builds the knowledge admin/ingest `axum::Router` bound to an existing shared `Arc<KnowledgeRuntime>`.
pub fn knowledge_admin_router_for_runtime(runtime: Arc<KnowledgeRuntime>) -> Router {
    build_admin_router(runtime)
}

/// Builds the knowledge admin/ingest `axum::Router` directly from a `PluginContext`.
pub fn knowledge_admin_router(ctx: PluginContext) -> Router {
    let runtime = Arc::new(KnowledgeRuntime::new(ctx));
    knowledge_admin_router_for_runtime(runtime)
}

struct CatalogJobRunner {
    runtime: Arc<KnowledgeRuntime>,
}

#[async_trait]
impl PluginJobRunner for CatalogJobRunner {
    async fn run(&self) {
        self.runtime.keep_catalog().await;
    }
}

/// Complete `knowledge` `AgentPlugin` registering retrieval tools (`kb_search`, `kb_read`),
/// prompt sections (`knowledge`, `knowledge_catalog`), checked-numbers `answer_graph`,
/// cross-plugin `EmbeddingService`, background `embed` & `catalog` jobs, and all admin/ingest
/// + `POST /search/debug` HTTP routes over one shared `Arc<KnowledgeRuntime>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct FullKnowledgePlugin;

impl FullKnowledgePlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for FullKnowledgePlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        let runtime = Arc::new(KnowledgeRuntime::new(ctx.clone()));

        ctx.services.provide_embeddings(runtime.shared_embeddings());

        let admin_router = search_debug_router_for_runtime(runtime.clone())
            .merge(knowledge_admin_router_for_runtime(runtime.clone()));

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
