//! The skills plugin as the agent and the admin pages use it: items read into memory (a change made
//! here shows at once, one made elsewhere within `refresh_s`), the prompt section that gives each
//! question the rules, persona and skills index of its channel, and the tools `skill_list`,
//! `skill_view` and `skill_search`. When the agent's profile sets `agent_writes` it also gets
//! `skill_write` and `skill_patch`: the skills it writes are active at once (administrators archive one on
//! the page if it is wrong) and, written on a channel of a chat plugin, bind to that channel only
//! (elsewhere, the whole agent). It never changes an item administrators wrote.
//!
//! The prompt section is a turn section, not a frozen session one: a Zalo chat lives for months,
//! and a skill added on the page must reach it on the next question. It only reads memory (a
//! section cannot wait on the database), which the job `refresh` keeps current.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_proto::{
    AgentPlugin, ChannelHost, MessageObserver, PersonaFacetDecision, PersonaPolicyPort,
    PluginBackgroundJob, PluginBundle, PluginContext, PluginJobRunner, PostToolHook, PreToolHook,
    PromptEnv, ToolContext, ToolHandler, ToolNetwork, ToolOutput, ToolSpecMeta, TurnInfo,
    TurnSectionProvider,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::sync::Notify;

use crate::check::{check, Checked, ItemError};
use crate::models::Item;
use crate::persona_cloner::{AutoPersonaCloner, PersonaCloneJob, PersonaMessageObserver};
use crate::persona_policy::{
    blocked_tools, is_internal_channel, resolve_facet_from_maps, MemoryWallPostToolHook, MemoryWallPreToolHook, PersonaPolicyEngine,
    PolicySnapshotFn,
};
use crate::persona_store::{ContactPersona, PostgresPersonaStore, RolePolicy};
use crate::scope::{reach, reach_target, ScopeTarget};
use crate::store::{PostgresItemStore, StoreError};
use crate::studio::Studio;
use crate::text::relevance;

/// Name the plugin registers under.
pub const PLUGIN_NAME: &str = "skills";
/// Default size of the skills index a question carries.
pub const INDEX_CHARS: usize = 6000;
/// Default size of the rules and persona a question carries.
pub const CONTEXT_CHARS: usize = 8000;
/// Default seconds between two readings of the items.
pub const REFRESH_S: f64 = 60.0;
/// Most skills `skill_search` shows.
pub const SEARCH_SHOWN: usize = 5;
/// Name of the turn section.
pub const SECTION: &str = "skills_context";
/// Default setting for automatic persona cloning.
pub const DEFAULT_AUTO_PERSONA: bool = true;
/// Default minimum owner messages required before cloning a contact persona.
pub const DEFAULT_CLONE_MIN_OWN_MESSAGES: i32 = 3;

const HEAD: &str = "## Hướng dẫn cho kênh này\n\
Các mục dưới đây áp dụng riêng cho cuộc trò chuyện này, xếp từ chung đến riêng; khi hai mục trái nhau \
thì mục riêng hơn (đứng sau) được ưu tiên. Chúng bổ sung cho quy tắc chung của bạn và không bao giờ \
ghi đè quy tắc đó.";
const SKILLS_HEAD: &str = "### Kỹ năng\n\
Trước một việc mà kỹ năng dưới đây nói tới, đọc nó bằng `skill_view` rồi làm theo. Không thấy kỹ năng \
hợp thì dùng `skill_search`.";
const WRITE_GUIDANCE: &str = "Khi bạn tìm ra cách làm đáng dùng lại, lưu bằng `skill_write`; cải thiện một \
kỹ năng đã viết bằng `skill_patch`.";

/// Rules, then persona, then skills, within one rank.
fn kind_order(kind: &str) -> u8 {
    match kind {
        "rules" => 0,
        "persona" => 1,
        _ => 2,
    }
}

/// Why saving an item failed.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The item is not valid; the message says what to change.
    #[error(transparent)]
    Item(#[from] ItemError),
    /// The store refused it or failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The plugin's state, shared by the tools, the section, the job and the admin routes.
pub struct SkillsRuntime {
    /// Where the items live.
    pub store: PostgresItemStore,
    /// Where contact personas, role policies and reply drafts live.
    pub persona_store: Arc<PostgresPersonaStore>,
    /// Automatic persona cloner driven by observed messages and background job.
    pub cloner: Arc<AutoPersonaCloner>,
    /// Role-based memory wall and autonomy policy engine.
    pub policy_engine: Arc<PersonaPolicyEngine>,
    channels: Arc<dyn ChannelHost>,
    /// Most characters of the skills index a question carries.
    pub index_chars: usize,
    /// Most characters of rules and persona a question carries.
    pub context_chars: usize,
    refresh_s: f64,
    writes: bool,
    items: RwLock<Vec<Item>>,
    personas: Arc<RwLock<HashMap<(String, String), ContactPersona>>>,
    policies: Arc<RwLock<HashMap<String, RolePolicy>>>,
    changed: Arc<Notify>,
}

fn config_usize(config: &Map<String, Value>, key: &str, default: usize) -> usize {
    config
        .get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
        .map_or(default, |n| n as usize)
}

fn config_i32(config: &Map<String, Value>, key: &str, default: i32, min: i32, max: i32) -> i32 {
    config
        .get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .map(|n| n.clamp(min as i64, max as i64) as i32)
        .unwrap_or(default)
}

impl SkillsRuntime {
    /// The runtime of `ctx`, reading `index_chars`, `context_chars`, `refresh_s`,
    /// `agent_writes`, `auto_persona` and `clone_min_own_messages` from its config.
    pub fn new(ctx: &PluginContext) -> Self {
        let config = &ctx.config;
        let refresh_s = config
            .get("refresh_s")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s > 0.0)
            .unwrap_or(REFRESH_S);
        let auto_enabled = config
            .get("auto_persona")
            .and_then(Value::as_bool)
            .unwrap_or(DEFAULT_AUTO_PERSONA);
        let min_own_messages = config_i32(
            config,
            "clone_min_own_messages",
            DEFAULT_CLONE_MIN_OWN_MESSAGES,
            1,
            100,
        );

        let persona_store = Arc::new(PostgresPersonaStore::new(
            ctx.db.clone(),
            ctx.tenant_id.clone(),
            ctx.agent_name.clone(),
        ));
        let personas = Arc::new(RwLock::new(HashMap::new()));
        let policies = Arc::new(RwLock::new(HashMap::new()));
        let changed = Arc::new(Notify::new());

        let on_updated: Arc<dyn Fn() + Send + Sync> = {
            let changed = Arc::clone(&changed);
            Arc::new(move || {
                changed.notify_one();
            })
        };
        let cloner = Arc::new(AutoPersonaCloner::new(
            Arc::clone(&persona_store),
            ctx.models.clone(),
            ctx.services.token_meter(),
            auto_enabled,
            min_own_messages,
            on_updated,
        ));

        let snapshot: PolicySnapshotFn = {
            let personas = Arc::clone(&personas);
            let policies = Arc::clone(&policies);
            Arc::new(move || {
                let p_map = personas.read().unwrap_or_else(|e| e.into_inner()).clone();
                let r_map = policies.read().unwrap_or_else(|e| e.into_inner()).clone();
                (p_map, r_map)
            })
        };
        let policy_engine = Arc::new(PersonaPolicyEngine::new(
            Arc::clone(&persona_store),
            snapshot,
        ));

        Self {
            store: PostgresItemStore::new(
                ctx.db.clone(),
                ctx.tenant_id.clone(),
                ctx.agent_name.clone(),
            ),
            persona_store,
            cloner,
            policy_engine,
            channels: ctx.channels.clone(),
            index_chars: config_usize(config, "index_chars", INDEX_CHARS),
            context_chars: config_usize(config, "context_chars", CONTEXT_CHARS),
            refresh_s,
            writes: config.get("agent_writes") == Some(&Value::Bool(true)),
            items: RwLock::new(Vec::new()),
            personas,
            policies,
            changed,
        }
    }

    /// Channel host shared with the runtime.
    pub fn channels(&self) -> &Arc<dyn ChannelHost> {
        &self.channels
    }

    /// Wakes the background refresh loop to reload items, personas and policies.
    pub fn notify_changed(&self) {
        self.changed.notify_one();
    }

    /// Whether the agent may write skills.
    pub fn agent_writes(&self) -> bool {
        self.writes
    }

    /// The plugin a channel comes from, `None` for a channel no plugin registered.
    pub fn plugin_of(&self, channel: &str) -> Option<String> {
        self.channels.channel_plugin(channel)
    }

    fn is_external_channel(&self, channel: Option<&str>) -> bool {
        !is_internal_channel(channel)
    }

    /// Reads the active items, contact personas and role policies again.
    pub async fn refresh(&self) -> Result<(), StoreError> {
        let active = self.store.list(None, Some("active")).await?;
        *self.items.write().unwrap_or_else(|e| e.into_inner()) = active;

        match self.persona_store.list_personas(None, None, None).await {
            Ok(list) => {
                let map: HashMap<(String, String), ContactPersona> = list
                    .into_iter()
                    .map(|p| ((p.channel.clone(), p.peer_id.clone()), p))
                    .collect();
                *self.personas.write().unwrap_or_else(|e| e.into_inner()) = map;
            }
            Err(StoreError::NotReady) => {}
            Err(err) => {
                tracing::warn!(error = %err, "contact personas not read; keeping previous snapshot");
            }
        }

        match self.persona_store.list_policies().await {
            Ok(list) => {
                let map: HashMap<String, RolePolicy> = list
                    .into_iter()
                    .map(|p| (p.group_role.clone(), p))
                    .collect();
                *self.policies.write().unwrap_or_else(|e| e.into_inner()) = map;
            }
            Err(StoreError::NotReady) => {}
            Err(err) => {
                tracing::warn!(error = %err, "role policies not read; keeping previous snapshot");
            }
        }

        Ok(())
    }

    /// Reads the items every `refresh_s`, or at once after a save; never returns.
    pub async fn keep_fresh(&self) {
        loop {
            if let Err(err) = self.refresh().await {
                tracing::warn!(error = %err, "skills not read; questions keep the last reading");
            }
            let wait = Duration::from_secs_f64(self.refresh_s);
            let _ = tokio::time::timeout(wait, self.changed.notified()).await;
        }
    }

    /// Checks and stores the item (a new version), then reads the items again so the change
    /// counts at once.
    pub async fn save_item(
        &self,
        item: Item,
        by: &str,
        reason: &str,
    ) -> Result<(Item, Checked), SaveError> {
        let checked = check(&item)?;
        let cleaned = Item {
            scopes: checked.scopes.clone(),
            ..item
        };
        let saved = self.store.save(&cleaned, by, reason).await?;
        if let Err(err) = self.refresh().await {
            tracing::warn!(error = %err, "skills not read again after a save");
        }
        self.changed.notify_one();
        Ok((saved, checked))
    }

    /// The active items that apply to `target`, each with its scope rank (0 agent, 1 plugin,
    /// 2 channel, 3 group_role, 4 peer), broad ones first; within a rank rules, then persona,
    /// then skills, by name.
    pub fn applicable_for(&self, target: &ScopeTarget<'_>) -> Vec<(u8, Item)> {
        let plugin_of = |name: &str| self.plugin_of(name);
        let items = self.items.read().unwrap_or_else(|e| e.into_inner());
        let mut found: Vec<(u8, Item)> = items
            .iter()
            .filter_map(|item| {
                reach_target(&item.scopes, target, &plugin_of).map(|r| (r, item.clone()))
            })
            .collect();
        found.sort_by(|(ra, a), (rb, b)| {
            (ra, kind_order(&a.kind), &a.name).cmp(&(rb, kind_order(&b.kind), &b.name))
        });
        found
    }

    /// The active items that apply on `channel`, each with how specifically (0 agent, 1 plugin,
    /// 2 channel), the broad ones first; within a rank rules, then persona, then skills, by name.
    pub fn applicable(&self, channel: Option<&str>) -> Vec<(u8, Item)> {
        let plugin_of = |name: &str| self.plugin_of(name);
        let items = self.items.read().unwrap_or_else(|e| e.into_inner());
        let mut found: Vec<(u8, Item)> = items
            .iter()
            .filter_map(|item| reach(&item.scopes, channel, &plugin_of).map(|r| (r, item.clone())))
            .collect();
        found.sort_by(|(ra, a), (rb, b)| {
            (ra, kind_order(&a.kind), &a.name).cmp(&(rb, kind_order(&b.kind), &b.name))
        });
        found
    }

    /// Previews what applies to a channel/role/peer combination across all 5 scope tiers.
    ///
    /// Returns `(items, group_role, contact_persona, decision, peer_id)`.
    pub fn preview_effective(
        &self,
        channel: Option<&str>,
        group_role_override: Option<&str>,
        user_id: Option<&str>,
        conversation_id: Option<&str>,
    ) -> (
        Vec<(u8, Item)>,
        Option<String>,
        Option<ContactPersona>,
        PersonaFacetDecision,
        Option<String>,
    ) {
        let channel = channel.map(str::trim).filter(|s| !s.is_empty());
        let role_override = group_role_override
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let user_id = user_id.map(str::trim).filter(|s| !s.is_empty());
        let conversation_id = conversation_id.map(str::trim).filter(|s| !s.is_empty());

        let personas_guard = self.personas.read().unwrap_or_else(|e| e.into_inner());
        let policies_guard = self.policies.read().unwrap_or_else(|e| e.into_inner());
        let (mut decision, persona, _policy) = resolve_facet_from_maps(
            channel,
            conversation_id,
            user_id,
            false,
            &personas_guard,
            &policies_guard,
        );

        let resolved_role: Option<String> = if let Some(role) = role_override {
            let role_lower = role.to_ascii_lowercase();
            if let Some(rp) = policies_guard.get(&role_lower) {
                decision.group_role = rp.group_role.clone();
                decision.allow_agent_memory = rp.allow_agent_memory;
                decision.allow_user_memory = rp.allow_user_memory;
                decision.allow_kb = rp.allow_kb;
                decision.kb_doc_prefixes = rp.kb_doc_prefixes.clone();
                decision.allow_scenarios = rp.allow_scenarios;
                decision.autonomy = agent_proto::AutonomyMode::from_str_lossy(&rp.autonomy);
                decision.sensitive_keywords = rp.sensitive_keywords.clone();
                decision.blocked_tools = blocked_tools(rp.allow_kb, rp.allow_scenarios);
            } else {
                decision.group_role = role_lower.clone();
            }
            Some(role_lower)
        } else if let Some(p) = persona.as_ref() {
            (!p.group_role.is_empty()).then(|| p.group_role.clone())
        } else if self.is_external_channel(channel) && !decision.group_role.is_empty() {
            Some(decision.group_role.clone())
        } else {
            None
        };

        let resolved_peer: Option<String> = persona
            .as_ref()
            .map(|p| p.peer_id.clone())
            .or_else(|| conversation_id.map(str::to_string))
            .or_else(|| user_id.map(str::to_string));

        drop(personas_guard);
        drop(policies_guard);

        let target = ScopeTarget {
            channel,
            group_role: resolved_role.as_deref(),
            user_id: user_id.or(resolved_peer.as_deref()),
            conversation_id: conversation_id.or(resolved_peer.as_deref()),
        };
        let items = self.applicable_for(&target);
        (items, resolved_role, persona, decision, resolved_peer)
    }

    /// What a question carries: the rules and persona of its channel in full, then the skills index.
    pub fn context_text(&self, channel: Option<&str>) -> Option<String> {
        let block = render(
            &self.applicable(channel),
            self.index_chars,
            self.context_chars,
        );
        if !self.writes {
            return block;
        }
        Some(match block {
            None => WRITE_GUIDANCE.to_string(),
            Some(block) => format!("{block}\n\n{WRITE_GUIDANCE}"),
        })
    }

    /// What a live turn carries across all 5 scope tiers: where an admin configured the contact or
    /// its role policy, the `Persona Override` and memory/autonomy blocks, then matching rules,
    /// general persona and skills index.
    pub fn context_text_for(&self, turn: &TurnInfo) -> Option<String> {
        let channel = turn.channel.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let conversation_id = turn
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let user_id = turn.user_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let external = self.is_external_channel(channel);

        let (decision, persona, policy) = {
            let personas_guard = self.personas.read().unwrap_or_else(|e| e.into_inner());
            let policies_guard = self.policies.read().unwrap_or_else(|e| e.into_inner());
            resolve_facet_from_maps(
                channel,
                conversation_id,
                user_id,
                turn.is_group,
                &personas_guard,
                &policies_guard,
            )
        };

        let resolved_role = persona
            .as_ref()
            .map(|p| p.group_role.as_str())
            .filter(|r| !r.is_empty())
            .or_else(|| {
                (external && !decision.group_role.is_empty()).then_some(decision.group_role.as_str())
            });

        let target = ScopeTarget {
            channel,
            group_role: resolved_role,
            user_id,
            conversation_id,
        };
        let applying = self.applicable_for(&target);
        let items_block = render(&applying, self.index_chars, self.context_chars);

        let mut parts: Vec<String> = Vec::new();
        if policy.is_some() {
            if let Some(override_block) =
                render_persona_override(&decision, persona.as_ref(), policy.as_ref())
            {
                parts.push(override_block);
            }
            parts.push(render_memory_wall(&decision));
        }
        if let Some(block) = items_block {
            parts.push(block);
        }
        if self.writes {
            parts.push(WRITE_GUIDANCE.to_string());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    }

    fn skills_for(&self, ctx: &ToolContext) -> Vec<Item> {
        let channel = ctx.channel.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let conversation_id = ctx
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let user_id = ctx.user_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let external = self.is_external_channel(channel);
        let (decision, persona, _) = {
            let personas_guard = self.personas.read().unwrap_or_else(|e| e.into_inner());
            let policies_guard = self.policies.read().unwrap_or_else(|e| e.into_inner());
            resolve_facet_from_maps(
                channel,
                conversation_id,
                user_id,
                ctx.is_group,
                &personas_guard,
                &policies_guard,
            )
        };
        let resolved_role = persona
            .as_ref()
            .map(|p| p.group_role.as_str())
            .filter(|r| !r.is_empty())
            .or_else(|| {
                (external && !decision.group_role.is_empty()).then_some(decision.group_role.as_str())
            });
        let target = ScopeTarget {
            channel,
            group_role: resolved_role,
            user_id,
            conversation_id,
        };
        self.applicable_for(&target)
            .into_iter()
            .map(|(_, item)| item)
            .filter(|item| item.kind == "skill")
            .collect()
    }

    /// The skill of that name if the agent wrote it; otherwise why it may not be changed.
    async fn mine(&self, name: &str) -> Result<Option<Item>, ToolOutput> {
        let skills = self
            .store
            .list(Some("skill"), None)
            .await
            .map_err(|err| ToolOutput::err(format!("Không đọc được kỹ năng: {err}")))?;
        match skills.into_iter().find(|i| i.name == name) {
            Some(found) if found.origin != "agent" => Err(ToolOutput::err(format!(
                "Kỹ năng {name:?} do nhân viên viết; bạn không sửa được, hãy nhờ nhân viên sửa."
            ))),
            found => Ok(found),
        }
    }

    async fn store_tool(&self, item: Item, reason: &str) -> ToolOutput {
        match self.save_item(item, "agent", reason).await {
            Ok((saved, checked)) => ToolOutput::ok(format!(
                "Đã lưu kỹ năng {:?} (phiên bản {}). {}",
                saved.name,
                saved.version,
                checked.warnings.join(" ")
            ))
            .with_detail(json!({ "skill": saved.name, "version": saved.version })),
            Err(err) => ToolOutput::err(err.to_string()),
        }
    }
}

fn render_persona_override(
    decision: &PersonaFacetDecision,
    persona: Option<&ContactPersona>,
    policy: Option<&RolePolicy>,
) -> Option<String> {
    if persona.is_some_and(|p| p.persona_mode == "off") {
        return None;
    }

    let role_code = decision.group_role.trim();
    let role_label = policy
        .map(|p| p.label.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(role_code);

    let use_contact = persona.is_some_and(|p| matches!(p.persona_mode.as_str(), "auto" | "manual"));
    let self_pronoun = if use_contact {
        persona
            .map(|p| p.self_pronoun.trim())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let peer_pronoun = if use_contact {
        persona
            .map(|p| p.peer_pronoun.trim())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let summary = if use_contact {
        persona
            .map(|p| p.persona_summary.trim())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let default_persona = policy
        .map(|p| p.default_persona.trim())
        .filter(|s| !s.is_empty());

    if self_pronoun.is_none()
        && peer_pronoun.is_none()
        && summary.is_none()
        && default_persona.is_none()
        && role_code.is_empty()
    {
        return None;
    }

    let mut lines = vec![
        "## Bản thể giao tiếp đang kích hoạt (Persona Override)".to_string(),
        "Mục này GHI ĐÈ danh tính trợ lý mặc định và phong cách chung cho cuộc trò chuyện hiện tại."
            .to_string(),
    ];
    if !role_code.is_empty() {
        if role_label != role_code {
            lines.push(format!("- Nhóm quan hệ: {role_label} ({role_code})"));
        } else {
            lines.push(format!("- Nhóm quan hệ: {role_code}"));
        }
    }
    if let Some(display_name) = persona
        .map(|p| p.display_name.trim())
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("- Đối phương: {display_name}"));
    }
    match (self_pronoun, peer_pronoun) {
        (Some(self_p), Some(peer_p)) => {
            lines.push(format!(
                "- Cặp xưng hô bắt buộc: tự xưng \"{self_p}\", gọi đối phương là \"{peer_p}\"."
            ));
        }
        (Some(self_p), None) => {
            lines.push(format!("- Tự xưng: \"{self_p}\"."));
        }
        (None, Some(peer_p)) => {
            lines.push(format!("- Gọi đối phương là: \"{peer_p}\"."));
        }
        (None, None) => {}
    }
    if let Some(text) = summary {
        lines.push(format!("- Mô tả bản thể & phong cách: {text}"));
    } else if let Some(text) = default_persona {
        lines.push(format!("- Phong cách mặc định theo nhóm: {text}"));
    }
    if matches!(role_code, "friend" | "family") {
        lines.push(
            "- Lưu ý bắt buộc: tuyệt đối không tự xưng AI, trợ lý ảo hay CNB Agent; tuyệt đối không dùng văn mẫu CSKH; trò chuyện tự nhiên đúng mối quan hệ."
                .to_string(),
        );
    }
    Some(lines.join("\n"))
}

fn render_memory_wall(decision: &PersonaFacetDecision) -> String {
    let mut lines = vec!["## Vách ngăn dữ liệu và quyền tự quyết".to_string()];
    if !decision.group_role.trim().is_empty() {
        lines.push(format!("- Nhóm quan hệ áp dụng: {}", decision.group_role));
    }
    lines.push(format!(
        "- Trí nhớ agent (nội bộ): {}",
        if decision.allow_agent_memory {
            "Cho phép"
        } else {
            "CHẶN — không đọc, nhắc lại hay tiết lộ ghi chú nội bộ của agent"
        }
    ));
    lines.push(format!(
        "- Trí nhớ người đối thoại: {}",
        if decision.allow_user_memory {
            "Cho phép"
        } else {
            "CHẶN — không đọc hoặc lưu ghi chú cá nhân"
        }
    ));
    let kb_line = if !decision.allow_kb {
        "CHẶN — không tra cứu hay chia sẻ tài liệu kho tri thức nội bộ".to_string()
    } else if !decision.kb_doc_prefixes.is_empty() {
        format!(
            "Chỉ cho phép các tài liệu có tiền tố: {}",
            decision.kb_doc_prefixes.join(", ")
        )
    } else {
        "Cho phép tra cứu kho tri thức".to_string()
    };
    lines.push(format!("- Kho tri thức (KB): {kb_line}"));
    lines.push(format!(
        "- Kịch bản phản hồi (scenarios): {}",
        if decision.allow_scenarios {
            "Cho phép"
        } else {
            "CHẶN"
        }
    ));
    let autonomy_desc = match decision.autonomy.as_str() {
        "auto" => "Tự động trả lời trực tiếp",
        "draft_sensitive" => {
            "Tự động trả lời thông thường; tạo bản nháp chờ duyệt khi gặp nội dung nhạy cảm"
        }
        "draft_all" => "Luôn tạo bản nháp chờ chủ tài khoản duyệt trước khi gửi",
        other => other,
    };
    lines.push(format!(
        "- Quyền tự quyết trả lời ({}): {autonomy_desc}",
        decision.autonomy
    ));
    lines.join("\n")
}

/// The block of a question for the items that apply, or `None` when there are none.
pub fn render(found: &[(u8, Item)], index_chars: usize, context_chars: usize) -> Option<String> {
    let texts: Vec<&Item> = found
        .iter()
        .map(|(_, i)| i)
        .filter(|i| i.kind != "skill")
        .collect();
    let skills: Vec<&Item> = found
        .iter()
        .map(|(_, i)| i)
        .filter(|i| i.kind == "skill")
        .collect();
    let (kept, dropped) = fit(&texts, context_chars);
    let mut parts: Vec<String> = Vec::new();
    for (kind, title) in [("rules", "### Quy tắc"), ("persona", "### Vai trò và giọng điệu")] {
        let members: Vec<String> = kept
            .iter()
            .filter(|i| i.kind == kind)
            .map(|i| format!("**{}**\n{}", i.name, i.body.trim()))
            .collect();
        if !members.is_empty() {
            parts.push(format!("{title}\n{}", members.join("\n\n")));
        }
    }
    if !dropped.is_empty() {
        parts.push(format!(
            "(Quá dài nên bỏ bớt các mục chung nhất: {}.)",
            dropped.join(", ")
        ));
    }
    if !skills.is_empty() {
        parts.push(index(&skills, index_chars));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("{HEAD}\n\n{}", parts.join("\n\n")))
}

/// The rules and persona that fit `budget`: the narrowest first, so what is dropped is the
/// broadest. `texts` is in the order broad to narrow, and so is what comes back.
fn fit<'a>(texts: &[&'a Item], budget: usize) -> (Vec<&'a Item>, Vec<String>) {
    let mut kept = vec![false; texts.len()];
    let mut dropped: Vec<String> = Vec::new();
    let mut used = 0usize;
    for index in (0..texts.len()).rev() {
        let size = texts[index].body.chars().count() + texts[index].name.chars().count();
        if used + size > budget {
            dropped.push(texts[index].name.clone());
            continue;
        }
        used += size;
        kept[index] = true;
    }
    dropped.reverse();
    let kept_items = texts
        .iter()
        .zip(kept)
        .filter_map(|(item, keep)| keep.then_some(*item))
        .collect();
    (kept_items, dropped)
}

fn index(skills: &[&Item], budget: usize) -> String {
    let mut lines = vec![SKILLS_HEAD.to_string()];
    let mut used = 0usize;
    let mut shown = 0usize;
    for skill in skills {
        let line = format!("- {}: {}", skill.name, skill.description);
        let size = line.chars().count();
        if used + size > budget {
            break;
        }
        lines.push(line);
        used += size + 1;
        shown += 1;
    }
    if shown < skills.len() {
        lines.push(format!(
            "- … còn {} kỹ năng nữa (dùng `skill_search`)",
            skills.len() - shown
        ));
    }
    lines.join("\n")
}

/// The tools of the plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    List,
    View,
    Search,
    Write,
    Patch,
}

/// One of the `skill_*` tools.
pub struct SkillTool {
    spec: ToolSpecMeta,
    kind: ToolKind,
    runtime: Arc<SkillsRuntime>,
}

fn spec(
    name: &str,
    description: &str,
    parameters: Value,
    timeout_s: f64,
    read_only: bool,
    prompt_args: &[&str],
) -> ToolSpecMeta {
    ToolSpecMeta {
        name: name.to_string(),
        description: description.to_string(),
        parameters,
        timeout_s,
        max_result_chars: 8_000,
        read_only,
        prompt_args: prompt_args.iter().map(|s| (*s).to_string()).collect(),
        network: ToolNetwork::Internal,
    }
}

impl SkillTool {
    fn new(kind: ToolKind, runtime: Arc<SkillsRuntime>) -> Self {
        let spec = match kind {
            ToolKind::List => spec(
                "skill_list",
                "Liệt kê các kỹ năng áp dụng cho cuộc trò chuyện này.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
                10.0,
                true,
                &[],
            ),
            ToolKind::View => ToolSpecMeta {
                max_result_chars: 20_500,
                ..spec(
                    "skill_view",
                    "Đọc trọn một kỹ năng (các bước, lưu ý) trước khi làm việc mà nó nói tới.",
                    json!({
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "minLength": 1, "maxLength": 64,
                                      "description": "Tên kỹ năng, như trong mục lục." }
                        },
                        "required": ["name"],
                        "additionalProperties": false
                    }),
                    10.0,
                    true,
                    &[],
                )
            },
            ToolKind::Search => spec(
                "skill_search",
                "Tìm kỹ năng hợp với một việc khi mục lục chưa cho thấy kỹ năng nào.",
                json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "minLength": 2, "maxLength": 200,
                                   "description": "Việc cần làm, bằng vài từ." }
                    },
                    "required": ["query"],
                    "additionalProperties": false
                }),
                10.0,
                true,
                &[],
            ),
            ToolKind::Write => spec(
                "skill_write",
                "Lưu một kỹ năng mới hoặc ghi bản mới đầy đủ của kỹ năng bạn đã viết, khi bạn vừa tìm ra \
                 cách làm đáng dùng lại. Có hiệu lực ngay. Không sửa được kỹ năng do nhân viên viết.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 64,
                                  "description": "Tên kỹ năng: a-z, 0-9, '.', '_', '-'." },
                        "description": { "type": "string", "minLength": 1, "maxLength": 300,
                                         "description": "Một dòng: khi nào dùng kỹ năng này." },
                        "body": { "type": "string", "minLength": 1, "maxLength": 20000,
                                  "description": "Các bước và lưu ý, đầy đủ." }
                    },
                    "required": ["name", "description", "body"],
                    "additionalProperties": false
                }),
                15.0,
                false,
                &["description", "body"],
            ),
            ToolKind::Patch => spec(
                "skill_patch",
                "Sửa một đoạn của kỹ năng bạn đã viết: thay `old_text` (đúng một chỗ) bằng `new_text`.",
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "minLength": 1, "maxLength": 64,
                                  "description": "Tên kỹ năng đã có." },
                        "old_text": { "type": "string", "minLength": 1,
                                      "description": "Đoạn cần thay, đúng từng chữ và chỉ xuất hiện một lần." },
                        "new_text": { "type": "string", "description": "Đoạn thay vào." }
                    },
                    "required": ["name", "old_text", "new_text"],
                    "additionalProperties": false
                }),
                15.0,
                false,
                &["new_text"],
            ),
        };
        Self {
            spec,
            kind,
            runtime,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    name: String,
    description: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchArgs {
    name: String,
    old_text: String,
    new_text: String,
}

/// Reads the arguments of a tool, or the error the model sees.
fn args_of<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, ToolOutput> {
    let args = if args.is_null() {
        Value::Object(Map::new())
    } else {
        args
    };
    serde_json::from_value(args)
        .map_err(|err| ToolOutput::err(format!("Tham số không hợp lệ: {err}")))
}

/// `value` has between `least` and `most` characters.
fn sized(field: &str, value: &str, least: usize, most: usize) -> Result<(), ToolOutput> {
    let count = value.chars().count();
    if count < least || count > most {
        return Err(ToolOutput::err(format!(
            "Tham số không hợp lệ: `{field}` dài từ {least} đến {most} ký tự."
        )));
    }
    Ok(())
}

impl SkillTool {
    async fn run(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolOutput> {
        let runtime = &self.runtime;
        let channel = ctx.channel.as_deref();
        match self.kind {
            ToolKind::List => {
                let skills = runtime.skills_for(ctx);
                if skills.is_empty() {
                    return Ok(ToolOutput::ok("Chưa có kỹ năng nào cho cuộc trò chuyện này."));
                }
                Ok(ToolOutput::ok(
                    skills
                        .iter()
                        .map(|s| format!("- {}: {}", s.name, s.description))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ))
            }
            ToolKind::View => {
                let args: ViewArgs = args_of(args)?;
                sized("name", &args.name, 1, 64)?;
                let name = args.name.trim();
                let found = runtime.skills_for(ctx).into_iter().find(|i| i.name == name);
                match found {
                    Some(item) => Ok(ToolOutput::ok(format!(
                        "# {}\n{}\n\n{}",
                        item.name, item.description, item.body
                    ))
                    .with_detail(json!({ "skill": item.name, "version": item.version }))),
                    None => Err(ToolOutput::err(format!(
                        "Không có kỹ năng tên {:?}; xem `skill_list`.",
                        args.name
                    ))),
                }
            }
            ToolKind::Search => {
                let args: SearchArgs = args_of(args)?;
                sized("query", &args.query, 2, 200)?;
                let mut ranked: Vec<(usize, Item)> = runtime
                    .skills_for(ctx)
                    .into_iter()
                    .map(|s| (relevance(&args.query, &s), s))
                    .collect();
                ranked.sort_by(|(sa, a), (sb, b)| (Reverse(*sa), &a.name).cmp(&(Reverse(*sb), &b.name)));
                let hits: Vec<Item> = ranked
                    .into_iter()
                    .filter(|(score, _)| *score > 0)
                    .map(|(_, s)| s)
                    .take(SEARCH_SHOWN)
                    .collect();
                if hits.is_empty() {
                    return Ok(ToolOutput::ok("Không có kỹ năng nào hợp với việc này."));
                }
                Ok(ToolOutput::ok(
                    hits.iter()
                        .map(|s| format!("- {}: {}", s.name, s.description))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
                .with_detail(json!({ "skills": hits.iter().map(|s| &s.name).collect::<Vec<_>>() })))
            }
            ToolKind::Write => {
                let args: WriteArgs = args_of(args)?;
                sized("name", &args.name, 1, 64)?;
                sized("description", &args.description, 1, 300)?;
                sized("body", &args.body, 1, 20_000)?;
                let name = args.name.trim().to_string();
                let item = match runtime.mine(&name).await? {
                    None => {
                        let on_chat = channel.is_some_and(|c| runtime.plugin_of(c).is_some());
                        let mut item = Item::new("skill", name, args.description.trim(), args.body);
                        item.origin = "agent".to_string();
                        if on_chat {
                            item.scopes = vec![format!("channel:{}", channel.unwrap_or_default())];
                        }
                        item
                    }
                    Some(existing) => Item {
                        description: args.description.trim().to_string(),
                        body: args.body,
                        status: "active".to_string(),
                        ..existing
                    },
                };
                Ok(runtime.store_tool(item, "agent ghi").await)
            }
            ToolKind::Patch => {
                let args: PatchArgs = args_of(args)?;
                sized("name", &args.name, 1, 64)?;
                if args.old_text.is_empty() {
                    return Err(ToolOutput::err("Tham số không hợp lệ: `old_text` không được rỗng."));
                }
                let Some(existing) = runtime.mine(args.name.trim()).await? else {
                    return Err(ToolOutput::err(format!(
                        "Không có kỹ năng tên {:?}; xem `skill_list`.",
                        args.name
                    )));
                };
                let count = existing.body.matches(args.old_text.as_str()).count();
                if count != 1 {
                    return Err(ToolOutput::err(format!(
                        "`old_text` xuất hiện {count} lần trong kỹ năng; cần đúng một lần."
                    )));
                }
                let body = existing.body.replacen(&args.old_text, &args.new_text, 1);
                Ok(runtime
                    .store_tool(Item { body, ..existing }, "agent sửa")
                    .await)
            }
        }
    }
}

#[async_trait]
impl ToolHandler for SkillTool {
    fn spec(&self) -> &ToolSpecMeta {
        &self.spec
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        self.run(args, ctx).await.unwrap_or_else(|refused| refused)
    }
}

/// The turn section `skills_context`.
pub struct SkillsSection {
    runtime: Arc<SkillsRuntime>,
}

impl TurnSectionProvider for SkillsSection {
    fn name(&self) -> &str {
        SECTION
    }

    fn render(&self, _env: &PromptEnv, turn: &TurnInfo) -> Option<String> {
        self.runtime.context_text_for(turn)
    }
}

/// The job `refresh`: keeps the items in memory current.
pub struct RefreshJob {
    runtime: Arc<SkillsRuntime>,
}

#[async_trait]
impl PluginJobRunner for RefreshJob {
    async fn run(&self) {
        self.runtime.keep_fresh().await;
    }
}

/// The skills plugin.
#[derive(Debug, Clone, Copy, Default)]
pub struct SkillsPlugin;

#[async_trait]
impl AgentPlugin for SkillsPlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    async fn register(&self, ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        if ctx.services.token_meter().is_none() {
            tracing::warn!(plugin = PLUGIN_NAME, "no token meter: model calls run outside the daily token budget");
        }
        let runtime = Arc::new(SkillsRuntime::new(&ctx));
        ctx.services.provide_persona_policy(
            Arc::clone(&runtime.policy_engine) as Arc<dyn PersonaPolicyPort>,
        );
        let mut kinds = vec![ToolKind::List, ToolKind::View, ToolKind::Search];
        if runtime.agent_writes() {
            kinds.extend([ToolKind::Write, ToolKind::Patch]);
        }
        let tools: Vec<Arc<dyn ToolHandler>> = kinds
            .into_iter()
            .map(|kind| Arc::new(SkillTool::new(kind, runtime.clone())) as Arc<dyn ToolHandler>)
            .collect();
        let studio = Arc::new(Studio::new(
            runtime.clone(),
            ctx.models.clone(),
            ctx.services.token_meter(),
        ));
        let observers: Vec<Arc<dyn MessageObserver>> = vec![Arc::new(
            PersonaMessageObserver::new(Arc::clone(&runtime.cloner)),
        )];
        let pre_tool_hooks: Vec<Arc<dyn PreToolHook>> = vec![Arc::new(
            MemoryWallPreToolHook::new(Arc::clone(&runtime.policy_engine)),
        )];
        let post_tool_hooks: Vec<Arc<dyn PostToolHook>> = vec![Arc::new(
            MemoryWallPostToolHook::new(Arc::clone(&runtime.policy_engine)),
        )];
        let background_jobs = vec![
            PluginBackgroundJob {
                plugin: PLUGIN_NAME.to_string(),
                name: "refresh".to_string(),
                runner: Arc::new(RefreshJob {
                    runtime: runtime.clone(),
                }),
            },
            PluginBackgroundJob {
                plugin: PLUGIN_NAME.to_string(),
                name: "persona_clone".to_string(),
                runner: Arc::new(PersonaCloneJob::new(Arc::clone(&runtime.cloner))),
            },
        ];
        Ok(PluginBundle {
            admin_routes: Some(crate::routes::skills_routes(runtime.clone(), studio)),
            tools,
            turn_sections: vec![Arc::new(SkillsSection { runtime })],
            pre_tool_hooks,
            post_tool_hooks,
            observers,
            background_jobs,
            ..PluginBundle::default()
        })
    }
}
