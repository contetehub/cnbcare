//! Role-based memory wall, reply autonomy policy engine, and tool hooks for multi-scope personas.
//!
//! This module deliberately does not depend on `SkillsRuntime` to avoid circular dependencies:
//! runtime state is read through [`PolicySnapshotFn`], while draft persistence uses
//! [`PostgresPersonaStore`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use agent_proto::{
    AutonomyMode, Block, HookContext, OutboundCheckInput, OutboundDecision, PersonaFacetDecision,
    PersonaPolicyPort, PostToolHook, PreToolHook, ToolDecision, ToolSpecMeta, GROUP, THREAD_TYPE,
};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;

use crate::persona_store::{
    builtin_role_policies, new_draft_id, ContactPersona, PersonaDraft, PostgresPersonaStore,
    RolePolicy,
};

/// Default financial and commitment keywords that trigger draft mode under
/// [`AutonomyMode::DraftSensitive`] (matched case-insensitively).
const DEFAULT_SENSITIVE_KEYWORDS: &[&str] = &[
    "chuyển khoản",
    "stk",
    "đặt cọc",
    "chốt tiền",
    "vay mượn",
    "hợp đồng",
];

/// Snapshot provider returning the latest in-memory contact personas and role policies.
pub type PolicySnapshotFn = Arc<
    dyn Fn() -> (
            HashMap<(String, String), ContactPersona>,
            HashMap<String, RolePolicy>,
        ) + Send
        + Sync,
>;

/// Whether a channel belongs to the owner's side, where no contact persona ever applies:
/// dashboard chat (`http`, `http-*`), `cli`, `cli-*`, and the owner channels `ops-*`, a family
/// no outside connector may claim.
pub(crate) fn is_internal_channel(channel: Option<&str>) -> bool {
    let ch = channel.map(str::trim).unwrap_or("").to_ascii_lowercase();
    matches!(ch.as_str(), "" | "http" | "cli" | "internal" | "admin")
        || ["http-", "cli-", "ops-"].iter().any(|family| ch.starts_with(family))
}

/// Whether a person set this contact up. What the cloner learned by itself (pronouns, summary,
/// guessed role) does not count: it is shown to the admin but not applied.
fn set_by_person(contact: &ContactPersona) -> bool {
    let overridden = |v: &str| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("inherit");
    contact.role_locked
        || contact.persona_mode != "auto"
        || overridden(&contact.autonomy)
        || overridden(&contact.memory_access)
}

/// Whether an admin changed this policy from the seeded one (or added a role of their own).
fn policy_edited(policy: &RolePolicy) -> bool {
    let content = RolePolicy {
        updated_at: None,
        ..policy.clone()
    };
    !builtin_role_policies().contains(&content)
}

fn fallback_stranger_policy() -> RolePolicy {
    RolePolicy {
        group_role: "stranger".to_string(),
        label: "Người lạ".to_string(),
        default_persona: "Giao tiếp lịch sự, chuyên nghiệp, xưng hô tôn trọng và thận trọng khi trả lời người liên hệ mới.".to_string(),
        memory_access: "kb_only".to_string(),
        allow_agent_memory: false,
        allow_user_memory: true,
        allow_kb: true,
        kb_doc_prefixes: Vec::new(),
        allow_scenarios: true,
        autonomy: "draft_sensitive".to_string(),
        sensitive_keywords: Vec::new(),
        updated_at: None,
    }
}

fn lookup_policy(role_key: &str, policies: &HashMap<String, RolePolicy>) -> RolePolicy {
    let lower = role_key.to_ascii_lowercase();
    if let Some(found) = policies.get(role_key).or_else(|| policies.get(&lower)) {
        return found.clone();
    }
    if let Some(stranger) = policies.get("stranger") {
        return stranger.clone();
    }
    let builtins = builtin_role_policies();
    builtins
        .iter()
        .find(|p| p.group_role.eq_ignore_ascii_case(role_key))
        .or_else(|| builtins.iter().find(|p| p.group_role == "stranger"))
        .cloned()
        .unwrap_or_else(fallback_stranger_policy)
}

fn apply_memory_access_override(decision: &mut PersonaFacetDecision, memory_access: &str) {
    match memory_access.trim().to_ascii_lowercase().as_str() {
        "" | "inherit" => {}
        "full" => {
            decision.allow_agent_memory = true;
            decision.allow_user_memory = true;
            decision.allow_kb = true;
            decision.allow_scenarios = true;
        }
        "kb_only" => {
            decision.allow_agent_memory = false;
            decision.allow_user_memory = true;
            decision.allow_kb = true;
            decision.allow_scenarios = true;
        }
        "social_only" => {
            decision.allow_agent_memory = false;
            decision.allow_user_memory = true;
            decision.allow_kb = false;
            decision.allow_scenarios = false;
        }
        "none" => {
            decision.allow_agent_memory = false;
            decision.allow_user_memory = false;
            decision.allow_kb = false;
            decision.allow_scenarios = false;
        }
        _ => {}
    }
}

/// Resolves the active [`PersonaFacetDecision`], matched [`ContactPersona`], and applied
/// [`RolePolicy`] from in-memory snapshots.
///
/// Internal channels (see [`is_internal_channel`]) always resolve to
/// `(PersonaFacetDecision::default(), None, None)`. External channels look up
/// `(channel, conversation_id)` first, then `(channel, user_id)`, resolve the role policy
/// (falling back to `"stranger"`), and apply any non-`"inherit"` contact overrides for
/// `memory_access` and `autonomy`.
///
/// Nothing is restricted until a person configures it: when neither the contact nor its role
/// policy was changed by an admin, the policy is `None` and the decision allows everything,
/// so the staff roles answer as if this feature were absent.
pub fn resolve_facet_from_maps(
    channel: Option<&str>,
    conversation_id: Option<&str>,
    user_id: Option<&str>,
    _is_group: bool,
    personas: &HashMap<(String, String), ContactPersona>,
    policies: &HashMap<String, RolePolicy>,
) -> (
    PersonaFacetDecision,
    Option<ContactPersona>,
    Option<RolePolicy>,
) {
    if is_internal_channel(channel) {
        return (PersonaFacetDecision::default(), None, None);
    }

    let ch = channel.map(str::trim).unwrap_or("");
    let conv_id = conversation_id.map(str::trim).filter(|s| !s.is_empty());
    let uid = user_id.map(str::trim).filter(|s| !s.is_empty());

    let contact = conv_id
        .and_then(|cid| personas.get(&(ch.to_string(), cid.to_string())))
        .or_else(|| uid.and_then(|u| personas.get(&(ch.to_string(), u.to_string()))))
        .cloned();

    let role_key = contact
        .as_ref()
        .map(|c| c.group_role.trim())
        .filter(|r| !r.is_empty())
        .unwrap_or("stranger");
    let policy = lookup_policy(role_key, policies);

    if !contact.as_ref().is_some_and(set_by_person) && !policy_edited(&policy) {
        let decision = PersonaFacetDecision {
            group_role: role_key.to_ascii_lowercase(),
            ..PersonaFacetDecision::default()
        };
        return (decision, contact, None);
    }

    let mut decision = PersonaFacetDecision {
        group_role: role_key.to_ascii_lowercase(),
        allow_agent_memory: policy.allow_agent_memory,
        allow_user_memory: policy.allow_user_memory,
        allow_kb: policy.allow_kb,
        kb_doc_prefixes: policy.kb_doc_prefixes.clone(),
        allow_scenarios: policy.allow_scenarios,
        autonomy: AutonomyMode::from_str_lossy(&policy.autonomy),
        sensitive_keywords: policy.sensitive_keywords.clone(),
        blocked_tools: Vec::new(),
    };

    if let Some(ref c) = contact {
        let mem = c.memory_access.trim();
        if !mem.is_empty() && !mem.eq_ignore_ascii_case("inherit") {
            apply_memory_access_override(&mut decision, mem);
        }
        let aut = c.autonomy.trim();
        if !aut.is_empty() && !aut.eq_ignore_ascii_case("inherit") {
            decision.autonomy = AutonomyMode::from_str_lossy(aut);
        }
    }
    decision.blocked_tools = blocked_tools(decision.allow_kb, decision.allow_scenarios);

    (decision, contact, Some(policy))
}

/// Tools the turn must not offer; [`MemoryWallPreToolHook`] still refuses them when called.
pub(crate) fn blocked_tools(allow_kb: bool, allow_scenarios: bool) -> Vec<String> {
    let mut blocked = Vec::new();
    if !allow_kb {
        blocked.extend(["kb_search".to_string(), "kb_read".to_string()]);
    }
    if !allow_scenarios {
        blocked.push("scenario_search".to_string());
    }
    blocked
}

fn find_sensitive_keyword(
    policy_keywords: &[String],
    inbound_text: &str,
    reply_text: &str,
) -> Option<String> {
    let inbound_lower = inbound_text.to_lowercase();
    let reply_lower = reply_text.to_lowercase();

    for raw in policy_keywords {
        let kw = raw.trim();
        if kw.is_empty() {
            continue;
        }
        let kw_lower = kw.to_lowercase();
        if inbound_lower.contains(&kw_lower) || reply_lower.contains(&kw_lower) {
            return Some(kw.to_string());
        }
    }

    for kw in DEFAULT_SENSITIVE_KEYWORDS {
        if inbound_lower.contains(kw) || reply_lower.contains(kw) {
            return Some((*kw).to_string());
        }
    }

    None
}

fn normalized_prefixes(prefixes: &[String]) -> Vec<String> {
    prefixes
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

fn doc_matches_prefixes(doc_code: &str, prefixes: &[String]) -> bool {
    let code = doc_code.trim().to_ascii_lowercase();
    if code.is_empty() {
        return false;
    }
    prefixes
        .iter()
        .any(|prefix| code.starts_with(&prefix.to_ascii_lowercase()))
}

fn extract_kb_read_doc_code(args: &Value) -> Option<&str> {
    for key in ["doc_code", "code", "path", "doc_id", "id"] {
        if let Some(val) = args
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    None
}

fn extract_chunk_doc_code(block: &str) -> Option<&str> {
    let first_line = block.lines().next()?.trim();
    let after_index = if let Some(rest) = first_line.strip_prefix('[') {
        let end = rest.find(']')?;
        rest[end + 1..].trim_start()
    } else {
        first_line
    };
    let code = after_index
        .split('·')
        .next()
        .unwrap_or(after_index)
        .trim();
    if code.is_empty() {
        None
    } else {
        Some(code)
    }
}

fn filter_kb_search_content(content: &str, prefixes: &[String], group_role: &str) -> String {
    let (header, body) = match content.split_once("\n\n") {
        Some((h, b)) if h.starts_with("Tìm thấy ") => (Some(h), b),
        _ => (None, content),
    };

    if !body.trim_start().starts_with('[') {
        return content.to_string();
    }

    let blocks: Vec<&str> = body.split("\n\n---\n\n").collect();
    let total = blocks.len();
    let kept: Vec<&str> = blocks
        .into_iter()
        .filter(|block| {
            extract_chunk_doc_code(block)
                .is_some_and(|code| doc_matches_prefixes(code, prefixes))
        })
        .collect();

    if kept.len() == total {
        return content.to_string();
    }

    if kept.is_empty() {
        return format!(
            "Không có đoạn tài liệu nào trong phạm vi được phép (tiền tố: {}) cho nhóm {}.",
            prefixes.join(", "),
            group_role
        );
    }

    let joined = kept.join("\n\n---\n\n");
    if let Some(h) = header {
        if let Some(idx) = h.find(" đoạn") {
            let suffix = &h[idx..];
            return format!("Tìm thấy {}{suffix}\n\n{joined}", kept.len());
        }
        return format!("{h}\n\n{joined}");
    }
    joined
}

/// Role-based memory wall and outbound reply autonomy engine implementing [`PersonaPolicyPort`].
pub struct PersonaPolicyEngine {
    store: Arc<PostgresPersonaStore>,
    snapshot: PolicySnapshotFn,
}

impl PersonaPolicyEngine {
    /// Creates a policy engine backed by `store` for drafts and `snapshot` for live persona/policy maps.
    pub fn new(store: Arc<PostgresPersonaStore>, snapshot: PolicySnapshotFn) -> Self {
        Self { store, snapshot }
    }

    async fn hold_as_draft(
        &self,
        input: &OutboundCheckInput,
        group_role: &str,
        reason: String,
    ) -> OutboundDecision {
        let draft_id = new_draft_id();
        let draft = PersonaDraft {
            id: draft_id.clone(),
            ingress_id: input.ingress_id,
            channel: input.channel.clone(),
            conversation_id: input.conversation_id.clone(),
            user_id: input.user_id.clone(),
            sender_name: input.sender_name.clone(),
            group_role: group_role.to_string(),
            inbound_text: input.inbound_text.clone(),
            draft_reply: input.reply_text.clone(),
            reason: reason.clone(),
            status: "pending".to_string(),
            created_at: Utc::now(),
            resolved_at: None,
            metadata: BTreeMap::from([(
                THREAD_TYPE.to_string(),
                if input.is_group { GROUP } else { "user" }.to_string(),
            )]),
            reply_to: None,
        };
        // Saving again is safe: the insert is an upsert on the draft id.
        let saved = match self.store.create_draft(&draft).await {
            Ok(()) => Ok(()),
            Err(_) => self.store.create_draft(&draft).await,
        };
        if let Err(err) = saved {
            tracing::error!(
                error = %err,
                channel = %input.channel,
                conversation_id = %input.conversation_id,
                "draft_save_failed: reply held without a draft, nobody can approve it"
            );
            return OutboundDecision::Hold {
                draft_id: String::new(),
                reason: format!("draft_save_failed: {reason}"),
            };
        }
        OutboundDecision::Hold { draft_id, reason }
    }
}

#[async_trait]
impl PersonaPolicyPort for PersonaPolicyEngine {
    fn resolve_turn(
        &self,
        channel: Option<&str>,
        conversation_id: Option<&str>,
        user_id: Option<&str>,
        is_group: bool,
    ) -> PersonaFacetDecision {
        let (personas, policies) = (self.snapshot)();
        resolve_facet_from_maps(
            channel,
            conversation_id,
            user_id,
            is_group,
            &personas,
            &policies,
        )
        .0
    }

    async fn evaluate_outbound(&self, input: &OutboundCheckInput) -> OutboundDecision {
        let user_id = (!input.user_id.trim().is_empty()).then_some(input.user_id.as_str());
        let facet = self.resolve_turn(
            Some(input.channel.as_str()),
            Some(input.conversation_id.as_str()),
            user_id,
            input.is_group,
        );

        match facet.autonomy {
            AutonomyMode::Auto => OutboundDecision::Send,
            AutonomyMode::DraftAll => {
                let reason = format!(
                    "Nhóm {} đang bật chế độ tạo bản nháp toàn bộ (draft_all).",
                    facet.group_role
                );
                self.hold_as_draft(input, &facet.group_role, reason).await
            }
            AutonomyMode::DraftSensitive => {
                if let Some(matched) = find_sensitive_keyword(
                    &facet.sensitive_keywords,
                    &input.inbound_text,
                    &input.reply_text,
                ) {
                    let reason = format!(
                        "Phát hiện từ khóa nhạy cảm \"{matched}\" trong chế độ draft_sensitive (nhóm {}).",
                        facet.group_role
                    );
                    self.hold_as_draft(input, &facet.group_role, reason).await
                } else {
                    OutboundDecision::Send
                }
            }
        }
    }
}

/// Pre-tool memory wall hook (`"persona_memory_wall"`) blocking `memory`, `kb_search`, `kb_read`,
/// and `scenario_search` when disallowed by the active [`PersonaFacetDecision`].
pub struct MemoryWallPreToolHook {
    engine: Arc<PersonaPolicyEngine>,
}

impl MemoryWallPreToolHook {
    /// Creates a pre-tool memory wall hook driven by `engine`.
    pub fn new(engine: Arc<PersonaPolicyEngine>) -> Self {
        Self { engine }
    }
}

#[async_trait]
impl PreToolHook for MemoryWallPreToolHook {
    fn name(&self) -> &str {
        "persona_memory_wall"
    }

    async fn run(
        &self,
        _use_id: &str,
        tool_name: &str,
        args: &Value,
        _spec: &ToolSpecMeta,
        ctx: &HookContext,
    ) -> anyhow::Result<ToolDecision> {
        let facet = self.engine.resolve_turn(
            ctx.channel.as_deref(),
            ctx.conversation_id.as_deref(),
            ctx.user_id.as_deref(),
            ctx.is_group,
        );

        let deny = |reason: String| {
            Ok(ToolDecision::Deny {
                reason,
                hook: self.name().to_string(),
            })
        };

        match tool_name {
            "memory" => {
                let target = args
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if target.eq_ignore_ascii_case("agent") {
                    if !facet.allow_agent_memory {
                        return deny(format!(
                            "Chính sách nhóm {} chặn truy cập trí nhớ nội bộ của agent.",
                            facet.group_role
                        ));
                    }
                } else if target.eq_ignore_ascii_case("user") {
                    if !facet.allow_user_memory {
                        return deny(format!(
                            "Chính sách nhóm {} chặn truy cập trí nhớ người đối thoại.",
                            facet.group_role
                        ));
                    }
                } else if !facet.allow_agent_memory && !facet.allow_user_memory {
                    return deny(format!(
                        "Chính sách nhóm {} không cho phép sử dụng công cụ memory.",
                        facet.group_role
                    ));
                }
            }
            "kb_search" => {
                if !facet.allow_kb {
                    return deny(format!(
                        "Chính sách nhóm {} chặn tra cứu kho tri thức (KB).",
                        facet.group_role
                    ));
                }
            }
            "kb_read" => {
                if !facet.allow_kb {
                    return deny(format!(
                        "Chính sách nhóm {} chặn đọc tài liệu kho tri thức (KB).",
                        facet.group_role
                    ));
                }
                let prefixes = normalized_prefixes(&facet.kb_doc_prefixes);
                if !prefixes.is_empty() {
                    let allowed = extract_kb_read_doc_code(args)
                        .is_some_and(|code| doc_matches_prefixes(code, &prefixes));
                    if !allowed {
                        return deny(format!(
                            "Chính sách nhóm {} chỉ cho phép đọc tài liệu KB có tiền tố: {}.",
                            facet.group_role,
                            prefixes.join(", ")
                        ));
                    }
                }
            }
            "scenario_search" => {
                if !facet.allow_scenarios {
                    return deny(format!(
                        "Chính sách nhóm {} chặn tra cứu kịch bản mẫu (scenarios).",
                        facet.group_role
                    ));
                }
            }
            _ => {}
        }

        Ok(ToolDecision::Allow)
    }
}

/// Post-tool KB prefix filter hook (`"persona_kb_prefix_filter"`) filtering `kb_search` results
/// against the active facet's `kb_doc_prefixes`.
pub struct MemoryWallPostToolHook {
    engine: Arc<PersonaPolicyEngine>,
}

impl MemoryWallPostToolHook {
    /// Creates a post-tool KB prefix filter hook driven by `engine`.
    pub fn new(engine: Arc<PersonaPolicyEngine>) -> Self {
        Self { engine }
    }
}

#[async_trait]
impl PostToolHook for MemoryWallPostToolHook {
    fn name(&self) -> &str {
        "persona_kb_prefix_filter"
    }

    async fn run(
        &self,
        _use_id: &str,
        tool_name: &str,
        _args: &Value,
        _spec: Option<&ToolSpecMeta>,
        result: Block,
        ctx: &HookContext,
    ) -> anyhow::Result<Block> {
        if tool_name != "kb_search" {
            return Ok(result);
        }

        let facet = self.engine.resolve_turn(
            ctx.channel.as_deref(),
            ctx.conversation_id.as_deref(),
            ctx.user_id.as_deref(),
            ctx.is_group,
        );
        if !facet.allow_kb {
            return Ok(result);
        }
        let prefixes = normalized_prefixes(&facet.kb_doc_prefixes);
        if prefixes.is_empty() {
            return Ok(result);
        }

        let Block::ToolResult {
            tool_use_id,
            name,
            content,
            is_error,
        } = result
        else {
            return Ok(result);
        };
        if is_error {
            return Ok(Block::ToolResult {
                tool_use_id,
                name,
                content,
                is_error,
            });
        }

        let filtered = filter_kb_search_content(&content, &prefixes, &facet.group_role);
        Ok(Block::ToolResult {
            tool_use_id,
            name,
            content: filtered,
            is_error,
        })
    }
}
