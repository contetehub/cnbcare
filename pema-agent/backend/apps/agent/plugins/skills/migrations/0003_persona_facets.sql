-- Multi-scope persona facets, per-contact style samples, role-based memory/autonomy policies,
-- and pending reply drafts. Runs in schema agent_rt (agent db migrate-plugins); every row is
-- scoped by tenant and agent.

CREATE TABLE IF NOT EXISTS sk_contact_persona (
    tenant_id text NOT NULL,
    agent text NOT NULL,
    channel text NOT NULL,
    peer_id text NOT NULL,
    user_id text NOT NULL DEFAULT '',
    is_group boolean NOT NULL DEFAULT false,
    display_name text NOT NULL DEFAULT '',
    group_role text NOT NULL DEFAULT 'stranger' CHECK (group_role ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    role_locked boolean NOT NULL DEFAULT false,
    persona_mode text NOT NULL DEFAULT 'auto' CHECK (persona_mode IN ('auto', 'manual', 'default', 'off')),
    self_pronoun text NOT NULL DEFAULT '',
    peer_pronoun text NOT NULL DEFAULT '',
    persona_summary text NOT NULL DEFAULT '',
    autonomy text NOT NULL DEFAULT 'inherit' CHECK (autonomy IN ('inherit', 'auto', 'draft_sensitive', 'draft_all')),
    memory_access text NOT NULL DEFAULT 'inherit' CHECK (memory_access IN ('inherit', 'full', 'kb_only', 'social_only', 'none')),
    own_msg_count integer NOT NULL DEFAULT 0 CHECK (own_msg_count >= 0),
    inbound_msg_count integer NOT NULL DEFAULT 0 CHECK (inbound_msg_count >= 0),
    last_cloned_own_count integer NOT NULL DEFAULT 0 CHECK (last_cloned_own_count >= 0),
    dirty boolean NOT NULL DEFAULT false,
    last_own_at timestamptz,
    last_inbound_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, agent, channel, peer_id)
);

CREATE INDEX IF NOT EXISTS sk_contact_persona_dirty
    ON sk_contact_persona (tenant_id, agent, updated_at)
    WHERE dirty;

CREATE TABLE IF NOT EXISTS sk_persona_sample (
    tenant_id text NOT NULL,
    agent text NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    channel text NOT NULL,
    peer_id text NOT NULL,
    message_id text NOT NULL,
    origin text NOT NULL CHECK (origin IN ('own', 'inbound')),
    sender_name text NOT NULL DEFAULT '',
    text text NOT NULL,
    at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, agent, seq),
    UNIQUE (tenant_id, agent, channel, peer_id, message_id)
);

CREATE INDEX IF NOT EXISTS sk_persona_sample_peer
    ON sk_persona_sample (tenant_id, agent, channel, peer_id, at DESC, seq DESC);

CREATE TABLE IF NOT EXISTS sk_role_policy (
    tenant_id text NOT NULL,
    agent text NOT NULL,
    group_role text NOT NULL CHECK (group_role ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    label text NOT NULL DEFAULT '',
    default_persona text NOT NULL DEFAULT '',
    memory_access text NOT NULL DEFAULT 'kb_only' CHECK (memory_access IN ('full', 'kb_only', 'social_only', 'none')),
    allow_agent_memory boolean NOT NULL DEFAULT false,
    allow_user_memory boolean NOT NULL DEFAULT true,
    allow_kb boolean NOT NULL DEFAULT true,
    kb_doc_prefixes text[] NOT NULL DEFAULT '{}',
    allow_scenarios boolean NOT NULL DEFAULT false,
    autonomy text NOT NULL DEFAULT 'draft_sensitive' CHECK (autonomy IN ('auto', 'draft_sensitive', 'draft_all')),
    sensitive_keywords text[] NOT NULL DEFAULT '{}',
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, agent, group_role)
);

CREATE TABLE IF NOT EXISTS sk_persona_draft (
    tenant_id text NOT NULL,
    agent text NOT NULL,
    id text NOT NULL,
    ingress_id bigint,
    channel text NOT NULL,
    conversation_id text NOT NULL,
    user_id text NOT NULL DEFAULT '',
    sender_name text NOT NULL DEFAULT '',
    group_role text NOT NULL DEFAULT 'stranger',
    inbound_text text NOT NULL,
    draft_reply text NOT NULL,
    reason text NOT NULL DEFAULT '',
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'dismissed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    resolved_at timestamptz,
    PRIMARY KEY (tenant_id, agent, id)
);

CREATE INDEX IF NOT EXISTS sk_persona_draft_status
    ON sk_persona_draft (tenant_id, agent, status, created_at DESC);

-- Seed 6 default contact roles for both rag and dev agents (idempotent).
INSERT INTO sk_role_policy (
    tenant_id,
    agent,
    group_role,
    label,
    default_persona,
    memory_access,
    allow_agent_memory,
    allow_user_memory,
    allow_kb,
    kb_doc_prefixes,
    allow_scenarios,
    autonomy,
    sensitive_keywords
)
SELECT
    'default',
    a.agent,
    r.group_role,
    r.label,
    r.default_persona,
    r.memory_access,
    r.allow_agent_memory,
    r.allow_user_memory,
    r.allow_kb,
    '{}'::text[],
    r.allow_scenarios,
    r.autonomy,
    '{}'::text[]
FROM (VALUES ('rag'), ('dev')) AS a(agent)
CROSS JOIN (
    VALUES
        (
            'stranger',
            'Người lạ',
            'Giao tiếp lịch sự, chuyên nghiệp, xưng hô tôn trọng và thận trọng khi trả lời người liên hệ mới.',
            'kb_only',
            false,
            true,
            true,
            true,
            'draft_sensitive'
        ),
        (
            'customer',
            'Khách hàng',
            'Thân thiện, rõ ràng, tập trung hỗ trợ nhu cầu của khách hàng dựa trên tri thức và quy trình đã có.',
            'kb_only',
            false,
            true,
            true,
            true,
            'auto'
        ),
        (
            'partner',
            'Đối tác',
            'Chuyên nghiệp, súc tích, tôn trọng cam kết hợp tác và chuyển nháp để duyệt với nội dung nhạy cảm.',
            'kb_only',
            false,
            true,
            true,
            false,
            'draft_sensitive'
        ),
        (
            'staff',
            'Nội bộ',
            'Cởi mở, trực diện, hỗ trợ trao đổi công việc nội bộ nhanh gọn và khai thác đầy đủ tri thức cùng bộ nhớ chung.',
            'full',
            true,
            true,
            true,
            true,
            'auto'
        ),
        (
            'friend',
            'Bạn bè',
            'Tự nhiên, gần gũi như bạn bè, chỉ trò chuyện xã giao và không chia sẻ tài liệu hay thông tin công việc nội bộ.',
            'social_only',
            false,
            true,
            false,
            false,
            'auto'
        ),
        (
            'family',
            'Gia đình',
            'Ấm áp, gần gũi, giữ nếp xưng hô gia đình và luôn tạo bản nháp để chủ tài khoản xem lại trước khi gửi.',
            'social_only',
            false,
            true,
            false,
            false,
            'draft_all'
        )
) AS r(
    group_role,
    label,
    default_persona,
    memory_access,
    allow_agent_memory,
    allow_user_memory,
    allow_kb,
    allow_scenarios,
    autonomy
)
ON CONFLICT (tenant_id, agent, group_role) DO NOTHING;
