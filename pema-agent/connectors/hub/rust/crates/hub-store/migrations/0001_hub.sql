CREATE TABLE IF NOT EXISTS hub_provider_config (
    provider    TEXT PRIMARY KEY CHECK (provider IN ('facebook', 'pancake', 'tiktok', 'zalo')),
    app_id      TEXT NOT NULL DEFAULT '',
    origin      TEXT NOT NULL DEFAULT '',
    auth_url    TEXT NOT NULL DEFAULT '',
    secret_box  TEXT,
    verify_box  TEXT,
    extra       JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS hub_account (
    account_key   TEXT PRIMARY KEY,
    provider      TEXT NOT NULL CHECK (provider IN ('facebook', 'pancake', 'tiktok', 'zalo')),
    external_id   TEXT NOT NULL,
    connector     TEXT NOT NULL CHECK (connector IN ('pancake', 'tiktok')),
    channel_name  TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    alias         TEXT,
    token_box     TEXT,
    refresh_box   TEXT,
    expires_at    BIGINT,
    enabled       BOOLEAN NOT NULL DEFAULT TRUE,
    require_role  BOOLEAN NOT NULL DEFAULT TRUE,
    connected_at  BIGINT NOT NULL,
    meta          JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS hub_thread (
    account_key  TEXT NOT NULL REFERENCES hub_account (account_key) ON DELETE CASCADE,
    thread_id    TEXT NOT NULL,
    name         TEXT NOT NULL,
    peer         TEXT,
    at           BIGINT NOT NULL,
    snippet      TEXT,
    unread       BOOLEAN NOT NULL DEFAULT FALSE,
    comment      BOOLEAN NOT NULL DEFAULT FALSE,
    livestream   BOOLEAN NOT NULL DEFAULT FALSE,
    post         TEXT,
    tags         JSONB NOT NULL DEFAULT '[]'::jsonb,
    remote       TEXT,
    PRIMARY KEY (account_key, thread_id)
);
CREATE INDEX IF NOT EXISTS hub_thread_recent ON hub_thread (account_key, at DESC);

CREATE TABLE IF NOT EXISTS hub_message (
    account_key   TEXT NOT NULL,
    thread_id     TEXT NOT NULL,
    message_id    TEXT NOT NULL,
    seq           BIGSERIAL NOT NULL,
    client_id     TEXT,
    direction     TEXT NOT NULL CHECK (direction IN ('in', 'out')),
    at            BIGINT NOT NULL,
    text          TEXT,
    images        JSONB NOT NULL DEFAULT '[]'::jsonb,
    can_reply     BOOLEAN NOT NULL DEFAULT FALSE,
    can_private   BOOLEAN NOT NULL DEFAULT FALSE,
    private_sent  BOOLEAN NOT NULL DEFAULT FALSE,
    removed       BOOLEAN NOT NULL DEFAULT FALSE,
    comment_id    TEXT,
    sender        TEXT,
    sender_name   TEXT,
    parent        TEXT,
    PRIMARY KEY (account_key, thread_id, message_id),
    FOREIGN KEY (account_key, thread_id) REFERENCES hub_thread (account_key, thread_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS hub_message_recent ON hub_message (account_key, thread_id, at DESC, seq DESC);

CREATE TABLE IF NOT EXISTS hub_send_attempt (
    request_id   TEXT PRIMARY KEY,
    account_key  TEXT NOT NULL REFERENCES hub_account (account_key) ON DELETE CASCADE,
    thread_id    TEXT NOT NULL,
    text         TEXT NOT NULL,
    at           BIGINT NOT NULL,
    state        TEXT NOT NULL DEFAULT 'pending'
                 CHECK (state IN ('pending', 'unknown', 'sent', 'rejected', 'resolved')),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX IF NOT EXISTS hub_send_attempt_open
    ON hub_send_attempt (account_key, thread_id) WHERE state IN ('pending', 'unknown');

CREATE TABLE IF NOT EXISTS hub_inbound_queue (
    id               BIGSERIAL PRIMARY KEY,
    connector        TEXT NOT NULL CHECK (connector IN ('pancake', 'tiktok')),
    channel          TEXT NOT NULL REFERENCES hub_account (channel_name) ON UPDATE CASCADE ON DELETE CASCADE,
    kind             TEXT NOT NULL CHECK (kind IN ('inbound', 'observed')),
    message_id       TEXT NOT NULL,
    conversation_id  TEXT NOT NULL,
    event            JSONB NOT NULL,
    status           TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'sending', 'done', 'expired')),
    attempts         INTEGER NOT NULL DEFAULT 0,
    error            TEXT,
    available_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    lease_until      TIMESTAMPTZ,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (channel, kind, message_id)
);
CREATE INDEX IF NOT EXISTS hub_inbound_queue_open
    ON hub_inbound_queue (channel, conversation_id, id) WHERE status IN ('queued', 'sending');

CREATE TABLE IF NOT EXISTS hub_outbox (
    id                   BIGSERIAL PRIMARY KEY,
    connector            TEXT NOT NULL CHECK (connector IN ('pancake', 'tiktok')),
    channel              TEXT NOT NULL,
    account_key          TEXT NOT NULL REFERENCES hub_account (account_key) ON DELETE CASCADE,
    conversation_id      TEXT NOT NULL,
    delivery_id          TEXT NOT NULL,
    part_index           INTEGER NOT NULL,
    parts                INTEGER NOT NULL,
    text                 TEXT,
    media_ref            TEXT,
    user_id              TEXT,
    reply_to             TEXT,
    metadata             JSONB NOT NULL DEFAULT '{}'::jsonb,
    status               TEXT NOT NULL DEFAULT 'queued'
                         CHECK (status IN ('queued', 'sending', 'sent', 'failed', 'unknown')),
    attempts             INTEGER NOT NULL DEFAULT 0,
    error                TEXT,
    platform_message_id  TEXT,
    available_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (delivery_id, part_index)
);
CREATE INDEX IF NOT EXISTS hub_outbox_open
    ON hub_outbox (account_key, conversation_id, id) WHERE status IN ('queued', 'sending');

CREATE TABLE IF NOT EXISTS hub_media_blob (
    id           UUID PRIMARY KEY,
    account_key  TEXT NOT NULL REFERENCES hub_account (account_key) ON DELETE CASCADE,
    mime         TEXT NOT NULL,
    bytes        BYTEA NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS hub_media_blob_account ON hub_media_blob (account_key);

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO hub_conn_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON
    hub_provider_config, hub_account, hub_thread, hub_message, hub_send_attempt,
    hub_inbound_queue, hub_outbox, hub_media_blob
    TO hub_conn_app;
GRANT USAGE, SELECT ON SEQUENCE
    hub_message_seq_seq, hub_inbound_queue_id_seq, hub_outbox_id_seq
    TO hub_conn_app;
