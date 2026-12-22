//! Postgres store for multi-scope contact personas, observed style samples, role-based
//! memory/autonomy policies, and pending reply drafts (`agent_rt.sk_contact_persona`,
//! `agent_rt.sk_persona_sample`, `agent_rt.sk_role_policy`, `agent_rt.sk_persona_draft`).
//!
//! All queries are built at runtime with `sqlx::query(...)` so the crate compiles cleanly without
//! a live database or pre-migrated schema.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{PgPool, Row};

use crate::store::StoreError;

const MAX_SAMPLES_PER_PEER: i64 = 50;
const FALLBACK_SAMPLE_THRESHOLD: usize = 6;

const SQL_TABLES: &str = "SELECT \
    to_regclass('agent_rt.sk_contact_persona')::text, \
    to_regclass('agent_rt.sk_persona_sample')::text, \
    to_regclass('agent_rt.sk_role_policy')::text, \
    to_regclass('agent_rt.sk_persona_draft')::text";

const SQL_CV_TABLES: &str = "SELECT \
    to_regclass('agent_rt.cv_message')::text, \
    to_regclass('agent_rt.cv_conversation')::text";

const SQL_LIST_PERSONAS: &str = "SELECT channel, peer_id, user_id, is_group, display_name, \
    group_role, role_locked, persona_mode, self_pronoun, peer_pronoun, persona_summary, \
    autonomy, memory_access, own_msg_count, inbound_msg_count, last_cloned_own_count, dirty, \
    last_own_at, last_inbound_at, updated_at \
    FROM agent_rt.sk_contact_persona \
    WHERE tenant_id = $1 AND agent = $2 \
      AND (CAST($3 AS text) IS NULL OR channel = $3) \
      AND (CAST($4 AS text) IS NULL OR group_role = $4) \
      AND (CAST($5 AS text) IS NULL \
           OR display_name ILIKE $5 ESCAPE '\\' \
           OR peer_id ILIKE $5 ESCAPE '\\' \
           OR user_id ILIKE $5 ESCAPE '\\' \
           OR persona_summary ILIKE $5 ESCAPE '\\') \
    ORDER BY updated_at DESC, channel, peer_id";

const SQL_GET_PERSONA: &str = "SELECT channel, peer_id, user_id, is_group, display_name, \
    group_role, role_locked, persona_mode, self_pronoun, peer_pronoun, persona_summary, \
    autonomy, memory_access, own_msg_count, inbound_msg_count, last_cloned_own_count, dirty, \
    last_own_at, last_inbound_at, updated_at \
    FROM agent_rt.sk_contact_persona \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4";

const SQL_UPSERT_PERSONA_PATCH: &str = "INSERT INTO agent_rt.sk_contact_persona ( \
        tenant_id, agent, channel, peer_id, \
        user_id, is_group, display_name, group_role, role_locked, \
        persona_mode, self_pronoun, peer_pronoun, persona_summary, \
        autonomy, memory_access, updated_at \
    ) VALUES ( \
        $1, $2, $3, $4, \
        COALESCE(CAST($5 AS text), ''), \
        COALESCE(CAST($6 AS boolean), false), \
        COALESCE(CAST($7 AS text), ''), \
        COALESCE(CAST($8 AS text), 'stranger'), \
        COALESCE(CAST($9 AS boolean), false), \
        COALESCE(CAST($10 AS text), 'auto'), \
        COALESCE(CAST($11 AS text), ''), \
        COALESCE(CAST($12 AS text), ''), \
        COALESCE(CAST($13 AS text), ''), \
        COALESCE(CAST($14 AS text), 'inherit'), \
        COALESCE(CAST($15 AS text), 'inherit'), \
        now() \
    ) ON CONFLICT (tenant_id, agent, channel, peer_id) DO UPDATE SET \
        user_id = COALESCE(CAST($5 AS text), agent_rt.sk_contact_persona.user_id), \
        is_group = COALESCE(CAST($6 AS boolean), agent_rt.sk_contact_persona.is_group), \
        display_name = COALESCE(CAST($7 AS text), agent_rt.sk_contact_persona.display_name), \
        group_role = COALESCE(CAST($8 AS text), agent_rt.sk_contact_persona.group_role), \
        role_locked = COALESCE(CAST($9 AS boolean), agent_rt.sk_contact_persona.role_locked), \
        persona_mode = COALESCE(CAST($10 AS text), agent_rt.sk_contact_persona.persona_mode), \
        self_pronoun = COALESCE(CAST($11 AS text), agent_rt.sk_contact_persona.self_pronoun), \
        peer_pronoun = COALESCE(CAST($12 AS text), agent_rt.sk_contact_persona.peer_pronoun), \
        persona_summary = COALESCE(CAST($13 AS text), agent_rt.sk_contact_persona.persona_summary), \
        autonomy = COALESCE(CAST($14 AS text), agent_rt.sk_contact_persona.autonomy), \
        memory_access = COALESCE(CAST($15 AS text), agent_rt.sk_contact_persona.memory_access), \
        updated_at = now() \
    RETURNING channel, peer_id, user_id, is_group, display_name, group_role, role_locked, \
        persona_mode, self_pronoun, peer_pronoun, persona_summary, autonomy, memory_access, \
        own_msg_count, inbound_msg_count, last_cloned_own_count, dirty, \
        last_own_at, last_inbound_at, updated_at";

const SQL_DELETE_PERSONA_SAMPLES: &str = "DELETE FROM agent_rt.sk_persona_sample \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4";

const SQL_DELETE_PERSONA: &str = "DELETE FROM agent_rt.sk_contact_persona \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4";

const SQL_INSERT_SAMPLE: &str = "INSERT INTO agent_rt.sk_persona_sample ( \
        tenant_id, agent, channel, peer_id, message_id, origin, sender_name, text, at \
    ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
    ON CONFLICT (tenant_id, agent, channel, peer_id, message_id) DO NOTHING";

const SQL_TRIM_SAMPLES: &str = "DELETE FROM agent_rt.sk_persona_sample \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4 \
      AND seq NOT IN ( \
          SELECT seq FROM agent_rt.sk_persona_sample \
          WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4 \
          ORDER BY at DESC, seq DESC \
          LIMIT $5 \
      )";

const SQL_GET_PERSONA_DIRTY: &str = "SELECT dirty FROM agent_rt.sk_contact_persona \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4";

const SQL_UPSERT_OBSERVED_PERSONA: &str = "INSERT INTO agent_rt.sk_contact_persona ( \
        tenant_id, agent, channel, peer_id, \
        user_id, is_group, display_name, \
        self_pronoun, peer_pronoun, \
        own_msg_count, inbound_msg_count, \
        dirty, last_own_at, last_inbound_at, updated_at \
    ) VALUES ( \
        $1, $2, $3, $4, \
        $5, $6, $7, \
        $8, $9, \
        $10, $11, \
        ($12 AND $10 >= $13), $14, $15, now() \
    ) ON CONFLICT (tenant_id, agent, channel, peer_id) DO UPDATE SET \
        user_id = CASE \
            WHEN agent_rt.sk_contact_persona.user_id = '' AND EXCLUDED.user_id <> '' \
            THEN EXCLUDED.user_id \
            ELSE agent_rt.sk_contact_persona.user_id \
        END, \
        is_group = agent_rt.sk_contact_persona.is_group OR EXCLUDED.is_group, \
        display_name = CASE \
            WHEN agent_rt.sk_contact_persona.display_name = '' AND EXCLUDED.display_name <> '' \
            THEN EXCLUDED.display_name \
            ELSE agent_rt.sk_contact_persona.display_name \
        END, \
        self_pronoun = CASE \
            WHEN agent_rt.sk_contact_persona.persona_mode = 'auto' \
                 AND agent_rt.sk_contact_persona.self_pronoun = '' \
                 AND EXCLUDED.self_pronoun <> '' \
            THEN EXCLUDED.self_pronoun \
            ELSE agent_rt.sk_contact_persona.self_pronoun \
        END, \
        peer_pronoun = CASE \
            WHEN agent_rt.sk_contact_persona.persona_mode = 'auto' \
                 AND agent_rt.sk_contact_persona.peer_pronoun = '' \
                 AND EXCLUDED.peer_pronoun <> '' \
            THEN EXCLUDED.peer_pronoun \
            ELSE agent_rt.sk_contact_persona.peer_pronoun \
        END, \
        own_msg_count = agent_rt.sk_contact_persona.own_msg_count + $10, \
        inbound_msg_count = agent_rt.sk_contact_persona.inbound_msg_count + $11, \
        dirty = CASE \
            WHEN agent_rt.sk_contact_persona.dirty THEN true \
            WHEN $12 \
                 AND agent_rt.sk_contact_persona.persona_mode = 'auto' \
                 AND (agent_rt.sk_contact_persona.own_msg_count + $10 \
                      - agent_rt.sk_contact_persona.last_cloned_own_count) >= $13 \
            THEN true \
            ELSE false \
        END, \
        last_own_at = GREATEST(agent_rt.sk_contact_persona.last_own_at, EXCLUDED.last_own_at), \
        last_inbound_at = GREATEST(agent_rt.sk_contact_persona.last_inbound_at, EXCLUDED.last_inbound_at), \
        updated_at = now() \
    RETURNING dirty";

const SQL_DIRTY_PERSONAS: &str = "SELECT channel, peer_id, user_id, is_group, display_name, \
    group_role, role_locked, persona_mode, self_pronoun, peer_pronoun, persona_summary, \
    autonomy, memory_access, own_msg_count, inbound_msg_count, last_cloned_own_count, dirty, \
    last_own_at, last_inbound_at, updated_at \
    FROM agent_rt.sk_contact_persona \
    WHERE tenant_id = $1 AND agent = $2 \
      AND dirty = true \
      AND persona_mode = 'auto' \
      AND own_msg_count >= $3 \
    ORDER BY updated_at ASC, channel, peer_id \
    LIMIT $4";

const SQL_RECENT_SAMPLES: &str = "SELECT channel, peer_id, message_id, origin, sender_name, \
    text, at \
    FROM agent_rt.sk_persona_sample \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4 \
    ORDER BY at DESC, seq DESC \
    LIMIT $5";

const SQL_FALLBACK_CV_SAMPLES: &str = "SELECT c.channel, m.external_id, m.origin, m.sender_name, \
    m.text, m.at \
    FROM agent_rt.cv_message m \
    JOIN agent_rt.cv_conversation c \
      ON c.tenant_id = m.tenant_id \
     AND c.agent = m.agent \
     AND c.id = m.conversation_id \
    WHERE m.tenant_id = $1 \
      AND m.agent = $2 \
      AND c.channel = $3 \
      AND (c.external_id = $4 OR c.id = $4) \
      AND m.origin IN ('own', 'inbound') \
      AND m.text <> '' \
    ORDER BY m.at DESC, m.seq DESC \
    LIMIT $5";

const SQL_SAVE_CLONED_PERSONA: &str = "UPDATE agent_rt.sk_contact_persona \
    SET group_role = CASE \
            WHEN role_locked THEN group_role \
            WHEN $5 <> '' THEN $5 \
            ELSE group_role \
        END, \
        self_pronoun = CASE \
            WHEN $6 <> '' THEN $6 \
            ELSE self_pronoun \
        END, \
        peer_pronoun = CASE \
            WHEN $7 <> '' THEN $7 \
            ELSE peer_pronoun \
        END, \
        persona_summary = $8, \
        last_cloned_own_count = $9, \
        dirty = false, \
        updated_at = now() \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4 \
    RETURNING channel, peer_id, user_id, is_group, display_name, group_role, role_locked, \
        persona_mode, self_pronoun, peer_pronoun, persona_summary, autonomy, memory_access, \
        own_msg_count, inbound_msg_count, last_cloned_own_count, dirty, \
        last_own_at, last_inbound_at, updated_at";

const SQL_CLONE_FAILED: &str = "UPDATE agent_rt.sk_contact_persona \
    SET dirty = false, last_cloned_own_count = $5 \
    WHERE tenant_id = $1 AND agent = $2 AND channel = $3 AND peer_id = $4";

const SQL_LIST_POLICIES: &str = "SELECT group_role, label, default_persona, memory_access, \
    allow_agent_memory, allow_user_memory, allow_kb, kb_doc_prefixes, allow_scenarios, \
    autonomy, sensitive_keywords, updated_at \
    FROM agent_rt.sk_role_policy \
    WHERE tenant_id = $1 AND agent = $2 \
    ORDER BY group_role";

const SQL_SAVE_POLICY: &str = "INSERT INTO agent_rt.sk_role_policy ( \
        tenant_id, agent, group_role, label, default_persona, memory_access, \
        allow_agent_memory, allow_user_memory, allow_kb, kb_doc_prefixes, \
        allow_scenarios, autonomy, sensitive_keywords, updated_at \
    ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, now()) \
    ON CONFLICT (tenant_id, agent, group_role) DO UPDATE SET \
        label = EXCLUDED.label, \
        default_persona = EXCLUDED.default_persona, \
        memory_access = EXCLUDED.memory_access, \
        allow_agent_memory = EXCLUDED.allow_agent_memory, \
        allow_user_memory = EXCLUDED.allow_user_memory, \
        allow_kb = EXCLUDED.allow_kb, \
        kb_doc_prefixes = EXCLUDED.kb_doc_prefixes, \
        allow_scenarios = EXCLUDED.allow_scenarios, \
        autonomy = EXCLUDED.autonomy, \
        sensitive_keywords = EXCLUDED.sensitive_keywords, \
        updated_at = now() \
    RETURNING group_role, label, default_persona, memory_access, \
        allow_agent_memory, allow_user_memory, allow_kb, kb_doc_prefixes, \
        allow_scenarios, autonomy, sensitive_keywords, updated_at";

const SQL_LIST_DRAFTS: &str = "SELECT id, ingress_id, channel, conversation_id, user_id, \
    sender_name, group_role, inbound_text, draft_reply, reason, status, created_at, resolved_at, \
    metadata, reply_to \
    FROM agent_rt.sk_persona_draft \
    WHERE tenant_id = $1 AND agent = $2 \
      AND (CAST($3 AS text) IS NULL OR status = $3) \
    ORDER BY created_at DESC, id DESC \
    LIMIT $4";

// The metadata and external id of the held message come from its ingress row, so an approved
// reply goes out exactly as the hub would have sent it.
const SQL_CREATE_DRAFT: &str = "INSERT INTO agent_rt.sk_persona_draft ( \
        tenant_id, agent, id, ingress_id, channel, conversation_id, \
        user_id, sender_name, group_role, inbound_text, draft_reply, \
        reason, status, created_at, resolved_at, metadata, reply_to \
    ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, \
        $16 || COALESCE((SELECT i.metadata FROM agent_rt.agent_ingress i \
            WHERE i.id = $4 AND i.tenant_id = $1 AND i.agent = $2), '{}'::jsonb), \
        COALESCE($17, (SELECT i.external_id FROM agent_rt.agent_ingress i \
            WHERE i.id = $4 AND i.tenant_id = $1 AND i.agent = $2))) \
    ON CONFLICT (tenant_id, agent, id) DO UPDATE SET \
        ingress_id = EXCLUDED.ingress_id, \
        channel = EXCLUDED.channel, \
        conversation_id = EXCLUDED.conversation_id, \
        user_id = EXCLUDED.user_id, \
        sender_name = EXCLUDED.sender_name, \
        group_role = EXCLUDED.group_role, \
        inbound_text = EXCLUDED.inbound_text, \
        draft_reply = EXCLUDED.draft_reply, \
        reason = EXCLUDED.reason, \
        status = EXCLUDED.status, \
        resolved_at = EXCLUDED.resolved_at, \
        metadata = EXCLUDED.metadata, \
        reply_to = EXCLUDED.reply_to";

const SQL_GET_DRAFT: &str = "SELECT id, ingress_id, channel, conversation_id, user_id, \
    sender_name, group_role, inbound_text, draft_reply, reason, status, created_at, resolved_at, \
    metadata, reply_to \
    FROM agent_rt.sk_persona_draft \
    WHERE tenant_id = $1 AND agent = $2 AND id = $3";

const SQL_RESOLVE_DRAFT: &str = "UPDATE agent_rt.sk_persona_draft \
    SET status = $4, \
        draft_reply = COALESCE(CAST($5 AS text), draft_reply), \
        resolved_at = now() \
    WHERE tenant_id = $1 AND agent = $2 AND id = $3 AND status = 'pending' \
    RETURNING id, ingress_id, channel, conversation_id, user_id, \
        sender_name, group_role, inbound_text, draft_reply, reason, status, \
        created_at, resolved_at, metadata, reply_to";

const SQL_REOPEN_DRAFT: &str = "UPDATE agent_rt.sk_persona_draft \
    SET status = 'pending', resolved_at = NULL \
    WHERE tenant_id = $1 AND agent = $2 AND id = $3 AND status = 'approved'";

/// A new persona draft id, `drf-` and 12 hex digits.
pub fn new_draft_id() -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("drf-{}", &hex[..12])
}

/// Per-contact persona, pronouns, role assignment, autonomy/memory overrides, and style counters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactPersona {
    /// Channel identifier (e.g. `zalo-cnb`).
    pub channel: String,
    /// Peer key (conversation or user identifier on the channel).
    pub peer_id: String,
    /// Optional user identifier associated with this peer.
    pub user_id: String,
    /// Whether this peer is a group conversation.
    pub is_group: bool,
    /// Human-readable display name.
    pub display_name: String,
    /// Relationship group role (e.g. `stranger`, `customer`, `partner`, `staff`, `friend`, `family`).
    pub group_role: String,
    /// When `true`, automatic cloning preserves `group_role`.
    pub role_locked: bool,
    /// Persona adaptation mode: `auto`, `manual`, `default`, or `off`.
    pub persona_mode: String,
    /// How the owner refers to themselves with this peer.
    pub self_pronoun: String,
    /// How the owner addresses this peer.
    pub peer_pronoun: String,
    /// Cloned or manually written style summary for this peer.
    pub persona_summary: String,
    /// Reply autonomy override: `inherit`, `auto`, `draft_sensitive`, or `draft_all`.
    pub autonomy: String,
    /// Memory access override: `inherit`, `full`, `kb_only`, `social_only`, or `none`.
    pub memory_access: String,
    /// Number of observed `own` messages sent to this peer.
    pub own_msg_count: i32,
    /// Number of observed `inbound` messages received from this peer.
    pub inbound_msg_count: i32,
    /// Value of `own_msg_count` when the persona was last cloned.
    pub last_cloned_own_count: i32,
    /// Whether this persona has enough new `own` messages to re-clone.
    pub dirty: bool,
    /// Timestamp of the latest observed `own` message.
    pub last_own_at: Option<DateTime<Utc>>,
    /// Timestamp of the latest observed `inbound` message.
    pub last_inbound_at: Option<DateTime<Utc>>,
    /// Timestamp when this row was last updated.
    pub updated_at: Option<DateTime<Utc>>,
}

impl ContactPersona {
    /// The contact persona as the admin API shows it.
    pub fn shown(&self) -> Value {
        json!({
            "channel": self.channel,
            "peer_id": self.peer_id,
            "user_id": self.user_id,
            "is_group": self.is_group,
            "display_name": self.display_name,
            "group_role": self.group_role,
            "role_locked": self.role_locked,
            "persona_mode": self.persona_mode,
            "self_pronoun": self.self_pronoun,
            "peer_pronoun": self.peer_pronoun,
            "persona_summary": self.persona_summary,
            "autonomy": self.autonomy,
            "memory_access": self.memory_access,
            "own_msg_count": self.own_msg_count,
            "inbound_msg_count": self.inbound_msg_count,
            "last_cloned_own_count": self.last_cloned_own_count,
            "dirty": self.dirty,
            "last_own_at": iso(self.last_own_at),
            "last_inbound_at": iso(self.last_inbound_at),
            "updated_at": iso(self.updated_at),
        })
    }
}

/// Partial update payload for [`PostgresPersonaStore::upsert_persona_patch`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactPersonaPatch {
    /// User identifier associated with this peer.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Whether this peer is a group conversation.
    #[serde(default)]
    pub is_group: Option<bool>,
    /// Human-readable display name.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Relationship group role.
    #[serde(default)]
    pub group_role: Option<String>,
    /// Lock `group_role` against automatic cloning changes.
    #[serde(default)]
    pub role_locked: Option<bool>,
    /// Persona adaptation mode (`auto`, `manual`, `default`, `off`).
    #[serde(default)]
    pub persona_mode: Option<String>,
    /// Self pronoun.
    #[serde(default)]
    pub self_pronoun: Option<String>,
    /// Peer pronoun.
    #[serde(default)]
    pub peer_pronoun: Option<String>,
    /// Style summary.
    #[serde(default)]
    pub persona_summary: Option<String>,
    /// Autonomy override (`inherit`, `auto`, `draft_sensitive`, `draft_all`).
    #[serde(default)]
    pub autonomy: Option<String>,
    /// Memory access override (`inherit`, `full`, `kb_only`, `social_only`, `none`).
    #[serde(default)]
    pub memory_access: Option<String>,
}

/// One observed message kept for per-contact style and pronoun cloning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonaSample {
    /// Channel identifier.
    pub channel: String,
    /// Peer identifier.
    pub peer_id: String,
    /// Unique message identifier within `(channel, peer_id)`.
    pub message_id: String,
    /// Message origin: `own` or `inbound`.
    pub origin: String,
    /// Sender display name at the time of the message.
    pub sender_name: String,
    /// Message text.
    pub text: String,
    /// Message timestamp.
    pub at: DateTime<Utc>,
}

/// Memory access, default persona, and autonomy policy for a relationship `group_role`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RolePolicy {
    /// Role key (e.g. `stranger`, `customer`, `partner`, `staff`, `friend`, `family`).
    pub group_role: String,
    /// Human-readable Vietnamese label.
    pub label: String,
    /// Default persona guidance when no contact-specific persona overrides it.
    pub default_persona: String,
    /// Memory access level: `full`, `kb_only`, `social_only`, or `none`.
    pub memory_access: String,
    /// Whether the agent's shared memory is visible.
    pub allow_agent_memory: bool,
    /// Whether per-user memory is visible.
    pub allow_user_memory: bool,
    /// Whether knowledge-base documents are visible.
    pub allow_kb: bool,
    /// Optional KB document prefix allow-list.
    pub kb_doc_prefixes: Vec<String>,
    /// Whether learned conversation scenarios are visible.
    pub allow_scenarios: bool,
    /// Reply autonomy policy: `auto`, `draft_sensitive`, or `draft_all`.
    pub autonomy: String,
    /// Extra sensitive keywords that trigger draft mode when `autonomy == "draft_sensitive"`.
    pub sensitive_keywords: Vec<String>,
    /// Last updated timestamp in DB (`None` for unsaved built-in defaults).
    pub updated_at: Option<DateTime<Utc>>,
}

impl RolePolicy {
    /// The role policy as the admin API shows it.
    pub fn shown(&self) -> Value {
        json!({
            "group_role": self.group_role,
            "label": self.label,
            "default_persona": self.default_persona,
            "memory_access": self.memory_access,
            "allow_agent_memory": self.allow_agent_memory,
            "allow_user_memory": self.allow_user_memory,
            "allow_kb": self.allow_kb,
            "kb_doc_prefixes": self.kb_doc_prefixes,
            "allow_scenarios": self.allow_scenarios,
            "autonomy": self.autonomy,
            "sensitive_keywords": self.sensitive_keywords,
            "updated_at": iso(self.updated_at),
        })
    }
}

/// The 6 built-in role policies matching the seed in `0003_persona_facets.sql`.
pub fn builtin_role_policies() -> Vec<RolePolicy> {
    vec![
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
        },
        RolePolicy {
            group_role: "customer".to_string(),
            label: "Khách hàng".to_string(),
            default_persona: "Thân thiện, rõ ràng, tập trung hỗ trợ nhu cầu của khách hàng dựa trên tri thức và quy trình đã có.".to_string(),
            memory_access: "kb_only".to_string(),
            allow_agent_memory: false,
            allow_user_memory: true,
            allow_kb: true,
            kb_doc_prefixes: Vec::new(),
            allow_scenarios: true,
            autonomy: "auto".to_string(),
            sensitive_keywords: Vec::new(),
            updated_at: None,
        },
        RolePolicy {
            group_role: "partner".to_string(),
            label: "Đối tác".to_string(),
            default_persona: "Chuyên nghiệp, súc tích, tôn trọng cam kết hợp tác và chuyển nháp để duyệt với nội dung nhạy cảm.".to_string(),
            memory_access: "kb_only".to_string(),
            allow_agent_memory: false,
            allow_user_memory: true,
            allow_kb: true,
            kb_doc_prefixes: Vec::new(),
            allow_scenarios: false,
            autonomy: "draft_sensitive".to_string(),
            sensitive_keywords: Vec::new(),
            updated_at: None,
        },
        RolePolicy {
            group_role: "staff".to_string(),
            label: "Nội bộ".to_string(),
            default_persona: "Cởi mở, trực diện, hỗ trợ trao đổi công việc nội bộ nhanh gọn và khai thác đầy đủ tri thức cùng bộ nhớ chung.".to_string(),
            memory_access: "full".to_string(),
            allow_agent_memory: true,
            allow_user_memory: true,
            allow_kb: true,
            kb_doc_prefixes: Vec::new(),
            allow_scenarios: true,
            autonomy: "auto".to_string(),
            sensitive_keywords: Vec::new(),
            updated_at: None,
        },
        RolePolicy {
            group_role: "friend".to_string(),
            label: "Bạn bè".to_string(),
            default_persona: "Tự nhiên, gần gũi như bạn bè, chỉ trò chuyện xã giao và không chia sẻ tài liệu hay thông tin công việc nội bộ.".to_string(),
            memory_access: "social_only".to_string(),
            allow_agent_memory: false,
            allow_user_memory: true,
            allow_kb: false,
            kb_doc_prefixes: Vec::new(),
            allow_scenarios: false,
            autonomy: "auto".to_string(),
            sensitive_keywords: Vec::new(),
            updated_at: None,
        },
        RolePolicy {
            group_role: "family".to_string(),
            label: "Gia đình".to_string(),
            default_persona: "Ấm áp, gần gũi, giữ nếp xưng hô gia đình và luôn tạo bản nháp để chủ tài khoản xem lại trước khi gửi.".to_string(),
            memory_access: "social_only".to_string(),
            allow_agent_memory: false,
            allow_user_memory: true,
            allow_kb: false,
            kb_doc_prefixes: Vec::new(),
            allow_scenarios: false,
            autonomy: "draft_all".to_string(),
            sensitive_keywords: Vec::new(),
            updated_at: None,
        },
    ]
}

/// A reply held for human approval before sending to a contact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonaDraft {
    /// Draft id (`drf-…`).
    pub id: String,
    /// Optional ingress event id that triggered this draft.
    pub ingress_id: Option<i64>,
    /// Channel identifier.
    pub channel: String,
    /// Target conversation identifier.
    pub conversation_id: String,
    /// Target user identifier (empty for group messages without a single recipient).
    pub user_id: String,
    /// Inbound sender display name.
    pub sender_name: String,
    /// Resolved relationship group role at draft creation time.
    pub group_role: String,
    /// Inbound message text that prompted the draft.
    pub inbound_text: String,
    /// Proposed or approved reply text.
    pub draft_reply: String,
    /// Why the reply was held as a draft.
    pub reason: String,
    /// Status: `pending`, `approved`, or `dismissed`.
    pub status: String,
    /// When the draft was created.
    pub created_at: DateTime<Utc>,
    /// When the draft was approved or dismissed.
    pub resolved_at: Option<DateTime<Utc>>,
    /// Outbound metadata (`thread_type`, quote...) the reply is sent with; not shown by the API.
    pub metadata: BTreeMap<String, String>,
    /// External id of the message being answered; not shown by the API.
    pub reply_to: Option<String>,
}

impl PersonaDraft {
    /// The persona draft as the admin API shows it.
    pub fn shown(&self) -> Value {
        json!({
            "id": self.id,
            "ingress_id": self.ingress_id,
            "channel": self.channel,
            "conversation_id": self.conversation_id,
            "user_id": self.user_id,
            "sender_name": self.sender_name,
            "group_role": self.group_role,
            "inbound_text": self.inbound_text,
            "draft_reply": self.draft_reply,
            "reason": self.reason,
            "status": self.status,
            "created_at": self.created_at.to_rfc3339(),
            "resolved_at": iso(self.resolved_at),
        })
    }
}

/// Postgres-backed store for contact personas, samples, role policies, and reply drafts
/// scoped by `(tenant_id, agent)`.
pub struct PostgresPersonaStore {
    pool: PgPool,
    tenant_id: String,
    agent: String,
    ready: AtomicBool,
}

impl PostgresPersonaStore {
    /// Creates a store scoped to `tenant_id` and `agent` using `pool`.
    pub fn new(pool: PgPool, tenant_id: impl Into<String>, agent: impl Into<String>) -> Self {
        Self {
            pool,
            tenant_id: tenant_id.into(),
            agent: agent.into(),
            ready: AtomicBool::new(false),
        }
    }

    /// Returns whether all 4 persona tables exist in `agent_rt`.
    pub async fn tables_ready(&self) -> bool {
        self.require_ready().await.is_ok()
    }

    /// Fails with [`StoreError::NotReady`] while any persona table is missing; once verified,
    /// subsequent calls return immediately.
    pub async fn require_ready(&self) -> Result<(), StoreError> {
        if self.ready.load(Ordering::Relaxed) {
            return Ok(());
        }
        let row = sqlx::query(SQL_TABLES).fetch_one(&self.pool).await?;
        let persona: Option<String> = row.try_get(0)?;
        let sample: Option<String> = row.try_get(1)?;
        let policy: Option<String> = row.try_get(2)?;
        let draft: Option<String> = row.try_get(3)?;
        if persona.is_none() || sample.is_none() || policy.is_none() || draft.is_none() {
            return Err(StoreError::NotReady);
        }
        self.ready.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Lists contact personas filtered by optional `channel`, `group_role`, and search `query`.
    /// Returns `Ok(vec![])` if the persona tables have not been migrated yet.
    pub async fn list_personas(
        &self,
        channel: Option<&str>,
        group_role: Option<&str>,
        query: Option<&str>,
    ) -> Result<Vec<ContactPersona>, StoreError> {
        if !self.tables_ready().await {
            return Ok(Vec::new());
        }
        let channel = channel.map(str::trim).filter(|s| !s.is_empty());
        let group_role = group_role.map(str::trim).filter(|s| !s.is_empty());
        let pattern = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|q| format!("%{}%", escape_like(q)));
        let rows = sqlx::query(SQL_LIST_PERSONAS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(group_role)
            .bind(pattern.as_deref())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(persona_of).collect()
    }

    /// Lists reply drafts filtered by optional `status`, newest first, up to `limit`.
    /// Returns `Ok(vec![])` if the persona tables have not been migrated yet.
    pub async fn list_drafts(
        &self,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<PersonaDraft>, StoreError> {
        if !self.tables_ready().await {
            return Ok(Vec::new());
        }
        let status = status.map(str::trim).filter(|s| !s.is_empty());
        let limit = if limit <= 0 { 50 } else { limit.min(500) };
        let rows = sqlx::query(SQL_LIST_DRAFTS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(status)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(draft_of).collect()
    }

    /// Lists role policies, merging rows saved in Postgres on top of [`builtin_role_policies`]
    /// by `group_role`. Returns the built-in defaults if the persona tables are not ready yet.
    pub async fn list_policies(&self) -> Result<Vec<RolePolicy>, StoreError> {
        let builtins = builtin_role_policies();
        if !self.tables_ready().await {
            return Ok(builtins);
        }
        let rows = sqlx::query(SQL_LIST_POLICIES)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .fetch_all(&self.pool)
            .await?;
        let mut by_role: HashMap<String, RolePolicy> = HashMap::with_capacity(rows.len());
        for row in &rows {
            let policy = policy_of(row)?;
            by_role.insert(policy.group_role.clone(), policy);
        }
        let mut out: Vec<RolePolicy> = Vec::with_capacity(builtins.len().max(by_role.len()));
        for builtin in builtins {
            if let Some(saved) = by_role.remove(&builtin.group_role) {
                out.push(saved);
            } else {
                out.push(builtin);
            }
        }
        let mut extras: Vec<RolePolicy> = by_role.into_values().collect();
        extras.sort_by(|a, b| a.group_role.cmp(&b.group_role));
        out.extend(extras);
        Ok(out)
    }

    /// Fetches one contact persona by `(channel, peer_id)`.
    pub async fn get_persona(
        &self,
        channel: &str,
        peer_id: &str,
    ) -> Result<Option<ContactPersona>, StoreError> {
        self.require_ready().await?;
        let row = sqlx::query(SQL_GET_PERSONA)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(persona_of).transpose()
    }

    /// Creates or patches a contact persona and returns the saved row.
    pub async fn upsert_persona_patch(
        &self,
        channel: &str,
        peer_id: &str,
        patch: &ContactPersonaPatch,
    ) -> Result<ContactPersona, StoreError> {
        self.require_ready().await?;
        let user_id = patch.user_id.as_deref().map(str::trim);
        let display_name = patch.display_name.as_deref().map(str::trim);
        let group_role = patch
            .group_role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let role_locked = patch.role_locked.or_else(|| group_role.map(|_| true));
        let persona_mode = patch
            .persona_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let self_pronoun = patch.self_pronoun.as_deref().map(str::trim);
        let peer_pronoun = patch.peer_pronoun.as_deref().map(str::trim);
        let persona_summary = patch.persona_summary.as_deref().map(str::trim);
        let autonomy = patch
            .autonomy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let memory_access = patch
            .memory_access
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let row = sqlx::query(SQL_UPSERT_PERSONA_PATCH)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(user_id)
            .bind(patch.is_group)
            .bind(display_name)
            .bind(group_role)
            .bind(role_locked)
            .bind(persona_mode)
            .bind(self_pronoun)
            .bind(peer_pronoun)
            .bind(persona_summary)
            .bind(autonomy)
            .bind(memory_access)
            .fetch_one(&self.pool)
            .await?;
        persona_of(&row)
    }

    /// Deletes a contact persona and its stored style samples; returns `true` if a persona row
    /// was removed.
    pub async fn delete_persona(
        &self,
        channel: &str,
        peer_id: &str,
    ) -> Result<bool, StoreError> {
        self.require_ready().await?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(SQL_DELETE_PERSONA_SAMPLES)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .execute(&mut *tx)
            .await?;
        let res = sqlx::query(SQL_DELETE_PERSONA)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    /// Records an observed `own` or `inbound` message sample (retaining at most 50 newest samples
    /// per peer), updates message counters and heuristic pronouns on `sk_contact_persona`, and
    /// marks `dirty = true` when `origin == "own"` reaches `min_own_for_dirty`. Returns the
    /// resulting `dirty` flag.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_observed_sample(
        &self,
        channel: &str,
        peer_id: &str,
        user_id: &str,
        is_group: bool,
        message_id: &str,
        origin: &str,
        sender_name: &str,
        text: &str,
        at: DateTime<Utc>,
        min_own_for_dirty: i32,
        heuristic_pronouns: Option<(&str, &str)>,
    ) -> Result<bool, StoreError> {
        if !self.tables_ready().await {
            return Ok(false);
        }
        if origin != "own" && origin != "inbound" {
            return Ok(false);
        }
        let channel = channel.trim();
        let peer_id = peer_id.trim();
        if channel.is_empty() || peer_id.is_empty() || text.trim().is_empty() {
            return Ok(false);
        }
        let generated_id;
        let msg_id = if message_id.trim().is_empty() {
            generated_id = format!("obs-{}", uuid::Uuid::new_v4().simple());
            generated_id.as_str()
        } else {
            message_id.trim()
        };

        let is_own = origin == "own";
        let own_inc: i32 = i32::from(is_own);
        let inbound_inc: i32 = i32::from(!is_own);
        let min_own = min_own_for_dirty.max(0);
        let display_name = if !is_group && !is_own {
            sender_name.trim()
        } else {
            ""
        };
        let (heur_self, heur_peer) = heuristic_pronouns
            .map(|(s, p)| (s.trim(), p.trim()))
            .unwrap_or(("", ""));
        let last_own_at = is_own.then_some(at);
        let last_inbound_at = (!is_own).then_some(at);

        let mut tx = self.pool.begin().await?;
        let inserted = sqlx::query(SQL_INSERT_SAMPLE)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(msg_id)
            .bind(origin)
            .bind(sender_name.trim())
            .bind(text)
            .bind(at)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;

        if !inserted {
            let row = sqlx::query(SQL_GET_PERSONA_DIRTY)
                .bind(&self.tenant_id)
                .bind(&self.agent)
                .bind(channel)
                .bind(peer_id)
                .fetch_optional(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(row
                .and_then(|r| r.try_get::<bool, _>("dirty").ok())
                .unwrap_or(false));
        }

        sqlx::query(SQL_TRIM_SAMPLES)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(MAX_SAMPLES_PER_PEER)
            .execute(&mut *tx)
            .await?;

        let row = sqlx::query(SQL_UPSERT_OBSERVED_PERSONA)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(user_id.trim())
            .bind(is_group)
            .bind(display_name)
            .bind(heur_self)
            .bind(heur_peer)
            .bind(own_inc)
            .bind(inbound_inc)
            .bind(is_own)
            .bind(min_own)
            .bind(last_own_at)
            .bind(last_inbound_at)
            .fetch_one(&mut *tx)
            .await?;

        let is_dirty: bool = row.try_get("dirty")?;
        tx.commit().await?;
        Ok(is_dirty)
    }

    /// Returns personas marked `dirty` (and in `auto` mode) with at least `min_own` observed
    /// `own` messages, oldest-updated first.
    pub async fn dirty_personas(
        &self,
        min_own: i32,
        limit: i64,
    ) -> Result<Vec<ContactPersona>, StoreError> {
        if !self.tables_ready().await {
            return Ok(Vec::new());
        }
        let min_own = min_own.max(0);
        let limit = if limit <= 0 { 20 } else { limit.min(200) };
        let rows = sqlx::query(SQL_DIRTY_PERSONAS)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(min_own)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(persona_of).collect()
    }

    /// Fetches up to `limit` most recent style samples for `(channel, peer_id)` in chronological
    /// order. When fewer than 6 samples exist in `sk_persona_sample` and `agent_rt.cv_message`
    /// is present, merges additional recent `own`/`inbound` messages from `cv_message`.
    pub async fn recent_samples(
        &self,
        channel: &str,
        peer_id: &str,
        limit: i64,
    ) -> Result<Vec<PersonaSample>, StoreError> {
        if !self.tables_ready().await {
            return Ok(Vec::new());
        }
        let limit = if limit <= 0 {
            MAX_SAMPLES_PER_PEER
        } else {
            limit.min(200)
        };
        let rows = sqlx::query(SQL_RECENT_SAMPLES)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;

        let mut samples: Vec<PersonaSample> = rows
            .iter()
            .map(sample_of)
            .collect::<Result<Vec<_>, _>>()?;

        if samples.len() < FALLBACK_SAMPLE_THRESHOLD && self.cv_tables_ready().await {
            let mut seen: HashSet<String> = samples
                .iter()
                .map(|s| s.message_id.clone())
                .collect();
            let cv_rows = sqlx::query(SQL_FALLBACK_CV_SAMPLES)
                .bind(&self.tenant_id)
                .bind(&self.agent)
                .bind(channel)
                .bind(peer_id)
                .bind(limit)
                .fetch_all(&self.pool)
                .await?;
            for row in &cv_rows {
                let message_id: String = row.try_get("external_id")?;
                if !seen.insert(message_id.clone()) {
                    continue;
                }
                samples.push(PersonaSample {
                    channel: row.try_get("channel")?,
                    peer_id: peer_id.to_string(),
                    message_id,
                    origin: row.try_get("origin")?,
                    sender_name: row.try_get("sender_name")?,
                    text: row.try_get("text")?,
                    at: row.try_get("at")?,
                });
            }
            samples.sort_by(|a, b| b.at.cmp(&a.at));
            samples.truncate(limit as usize);
        }

        samples.reverse();
        Ok(samples)
    }

    /// Saves the LLM-cloned persona summary, pronouns, and inferred role (preserving `group_role`
    /// when `role_locked == true`), updates `last_cloned_own_count`, and clears `dirty = false`.
    #[allow(clippy::too_many_arguments)]
    pub async fn save_cloned_persona(
        &self,
        channel: &str,
        peer_id: &str,
        inferred_role: &str,
        self_pronoun: &str,
        peer_pronoun: &str,
        summary: &str,
        cloned_own_count: i32,
    ) -> Result<Option<ContactPersona>, StoreError> {
        self.require_ready().await?;
        let row = sqlx::query(SQL_SAVE_CLONED_PERSONA)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(inferred_role.trim())
            .bind(self_pronoun.trim())
            .bind(peer_pronoun.trim())
            .bind(summary.trim())
            .bind(cloned_own_count.max(0))
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(persona_of).transpose()
    }

    /// After a failed clone, waits for new `own` messages before the next try, so a contact the
    /// model cannot handle does not cost a model call every poll.
    pub async fn mark_clone_failed(
        &self,
        channel: &str,
        peer_id: &str,
        own_count: i32,
    ) -> Result<(), StoreError> {
        sqlx::query(SQL_CLONE_FAILED)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(channel)
            .bind(peer_id)
            .bind(own_count.max(0))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Upserts a role policy and returns the saved row.
    pub async fn save_policy(&self, policy: &RolePolicy) -> Result<RolePolicy, StoreError> {
        self.require_ready().await?;
        let row = sqlx::query(SQL_SAVE_POLICY)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(policy.group_role.trim())
            .bind(policy.label.trim())
            .bind(policy.default_persona.trim())
            .bind(policy.memory_access.trim())
            .bind(policy.allow_agent_memory)
            .bind(policy.allow_user_memory)
            .bind(policy.allow_kb)
            .bind(&policy.kb_doc_prefixes)
            .bind(policy.allow_scenarios)
            .bind(policy.autonomy.trim())
            .bind(&policy.sensitive_keywords)
            .fetch_one(&self.pool)
            .await?;
        policy_of(&row)
    }

    /// Persists a new (or updated) reply draft.
    pub async fn create_draft(&self, draft: &PersonaDraft) -> Result<(), StoreError> {
        self.require_ready().await?;
        let group_role = if draft.group_role.trim().is_empty() {
            "stranger"
        } else {
            draft.group_role.trim()
        };
        let status = if draft.status.trim().is_empty() {
            "pending"
        } else {
            draft.status.trim()
        };
        sqlx::query(SQL_CREATE_DRAFT)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(&draft.id)
            .bind(draft.ingress_id)
            .bind(&draft.channel)
            .bind(&draft.conversation_id)
            .bind(&draft.user_id)
            .bind(&draft.sender_name)
            .bind(group_role)
            .bind(&draft.inbound_text)
            .bind(&draft.draft_reply)
            .bind(&draft.reason)
            .bind(status)
            .bind(draft.created_at)
            .bind(draft.resolved_at)
            .bind(Json(&draft.metadata))
            .bind(draft.reply_to.as_deref())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Fetches a single reply draft by `draft_id`.
    pub async fn get_draft(&self, draft_id: &str) -> Result<Option<PersonaDraft>, StoreError> {
        self.require_ready().await?;
        let row = sqlx::query(SQL_GET_DRAFT)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(draft_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(draft_of).transpose()
    }

    /// Resolves a pending draft (`approved` or `dismissed`) in one statement, so only one of
    /// several concurrent requests gets it back; `None` when it is missing or already resolved.
    /// `final_reply` replaces `draft_reply` when given.
    pub async fn resolve_draft(
        &self,
        draft_id: &str,
        status: &str,
        final_reply: Option<&str>,
    ) -> Result<Option<PersonaDraft>, StoreError> {
        self.require_ready().await?;
        let row = sqlx::query(SQL_RESOLVE_DRAFT)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(draft_id)
            .bind(status)
            .bind(final_reply)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(draft_of).transpose()
    }

    /// Puts an approved draft whose send failed back to `pending`.
    pub async fn reopen_draft(&self, draft_id: &str) -> Result<(), StoreError> {
        self.require_ready().await?;
        sqlx::query(SQL_REOPEN_DRAFT)
            .bind(&self.tenant_id)
            .bind(&self.agent)
            .bind(draft_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn cv_tables_ready(&self) -> bool {
        let Ok(row) = sqlx::query(SQL_CV_TABLES).fetch_one(&self.pool).await else {
            return false;
        };
        let msg = row.try_get::<Option<String>, _>(0).ok().flatten();
        let conv = row.try_get::<Option<String>, _>(1).ok().flatten();
        msg.is_some() && conv.is_some()
    }
}

fn persona_of(row: &PgRow) -> Result<ContactPersona, StoreError> {
    Ok(ContactPersona {
        channel: row.try_get("channel")?,
        peer_id: row.try_get("peer_id")?,
        user_id: row.try_get("user_id")?,
        is_group: row.try_get("is_group")?,
        display_name: row.try_get("display_name")?,
        group_role: row.try_get("group_role")?,
        role_locked: row.try_get("role_locked")?,
        persona_mode: row.try_get("persona_mode")?,
        self_pronoun: row.try_get("self_pronoun")?,
        peer_pronoun: row.try_get("peer_pronoun")?,
        persona_summary: row.try_get("persona_summary")?,
        autonomy: row.try_get("autonomy")?,
        memory_access: row.try_get("memory_access")?,
        own_msg_count: row.try_get("own_msg_count")?,
        inbound_msg_count: row.try_get("inbound_msg_count")?,
        last_cloned_own_count: row.try_get("last_cloned_own_count")?,
        dirty: row.try_get("dirty")?,
        last_own_at: row.try_get("last_own_at")?,
        last_inbound_at: row.try_get("last_inbound_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn sample_of(row: &PgRow) -> Result<PersonaSample, StoreError> {
    Ok(PersonaSample {
        channel: row.try_get("channel")?,
        peer_id: row.try_get("peer_id")?,
        message_id: row.try_get("message_id")?,
        origin: row.try_get("origin")?,
        sender_name: row.try_get("sender_name")?,
        text: row.try_get("text")?,
        at: row.try_get("at")?,
    })
}

fn policy_of(row: &PgRow) -> Result<RolePolicy, StoreError> {
    Ok(RolePolicy {
        group_role: row.try_get("group_role")?,
        label: row.try_get("label")?,
        default_persona: row.try_get("default_persona")?,
        memory_access: row.try_get("memory_access")?,
        allow_agent_memory: row.try_get("allow_agent_memory")?,
        allow_user_memory: row.try_get("allow_user_memory")?,
        allow_kb: row.try_get("allow_kb")?,
        kb_doc_prefixes: row.try_get("kb_doc_prefixes")?,
        allow_scenarios: row.try_get("allow_scenarios")?,
        autonomy: row.try_get("autonomy")?,
        sensitive_keywords: row.try_get("sensitive_keywords")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn draft_of(row: &PgRow) -> Result<PersonaDraft, StoreError> {
    let Json(metadata) = row.try_get::<Json<serde_json::Map<String, Value>>, _>("metadata")?;
    Ok(PersonaDraft {
        id: row.try_get("id")?,
        ingress_id: row.try_get("ingress_id")?,
        channel: row.try_get("channel")?,
        conversation_id: row.try_get("conversation_id")?,
        user_id: row.try_get("user_id")?,
        sender_name: row.try_get("sender_name")?,
        group_role: row.try_get("group_role")?,
        inbound_text: row.try_get("inbound_text")?,
        draft_reply: row.try_get("draft_reply")?,
        reason: row.try_get("reason")?,
        status: row.try_get("status")?,
        created_at: row.try_get("created_at")?,
        resolved_at: row.try_get("resolved_at")?,
        metadata: metadata
            .into_iter()
            .filter_map(|(key, value)| match value {
                Value::Null => None,
                Value::String(s) => Some((key, s)),
                other => Some((key, other.to_string())),
            })
            .collect(),
        reply_to: row.try_get("reply_to")?,
    })
}

fn iso(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |t| Value::String(t.to_rfc3339()))
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}
