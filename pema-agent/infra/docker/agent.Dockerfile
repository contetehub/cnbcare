# syntax=docker/dockerfile:1
# The general agent (apps/agent): Rust binary, dashboard (plugin web) and bundled plugins. No Bun in the
# runtime image: chat platforms (Zalo ...) are separate connector services that plug in through the `connectors` plugin.
# Build context: pema-agent/ (see docker-compose.yml). Ignore rules: agent.Dockerfile.dockerignore.
#
# Stages: ui (Bun builds the plugins' browser halves) -> builder (Rust release binary) -> runtime (Debian slim, non-root).

FROM oven/bun:1-slim AS ui
WORKDIR /build/plugins
COPY backend/apps/agent/plugins/web/ui/package.json backend/apps/agent/plugins/web/ui/bun.lock web/ui/
COPY backend/apps/agent/plugins/knowledge/ui/package.json backend/apps/agent/plugins/knowledge/ui/bun.lock knowledge/ui/
COPY backend/apps/agent/plugins/skills/ui/package.json backend/apps/agent/plugins/skills/ui/bun.lock skills/ui/
COPY backend/apps/agent/plugins/conversations/ui/package.json backend/apps/agent/plugins/conversations/ui/bun.lock conversations/ui/
COPY backend/apps/agent/plugins/jev/ui/package.json backend/apps/agent/plugins/jev/ui/bun.lock jev/ui/
COPY backend/apps/agent/plugins/connectors/ui/package.json backend/apps/agent/plugins/connectors/ui/bun.lock connectors/ui/
RUN --mount=type=cache,target=/root/.bun/install/cache \
    cd web/ui && bun install --frozen-lockfile \
    && cd ../../knowledge/ui && bun install --frozen-lockfile \
    && cd ../../skills/ui && bun install --frozen-lockfile \
    && cd ../../conversations/ui && bun install --frozen-lockfile \
    && cd ../../jev/ui && bun install --frozen-lockfile \
    && cd ../../connectors/ui && bun install --frozen-lockfile
COPY backend/apps/agent/plugins/web/ui web/ui
COPY backend/apps/agent/plugins/knowledge/ui knowledge/ui
COPY backend/apps/agent/plugins/skills/ui skills/ui
COPY backend/apps/agent/plugins/conversations/ui conversations/ui
COPY backend/apps/agent/plugins/jev/ui jev/ui
COPY backend/apps/agent/plugins/connectors/ui connectors/ui
# plugins first: the dashboard's stylesheet scans the other plugins' sources, their builds read the SDK types.
RUN cd knowledge/ui && bun run build && cd ../../skills/ui && bun run build \
    && cd ../../conversations/ui && bun run build \
    && cd ../../jev/ui && bun run build \
    && cd ../../connectors/ui && bun run build \
    && cd ../../web/ui && bun run build


FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app/backend/agent-rust

COPY backend/agent-rust/Cargo.toml backend/agent-rust/Cargo.lock ./
COPY backend/agent-rust/crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/backend/agent-rust/target \
    cargo build --release -p agent-server --bin agent \
    && cp /app/backend/agent-rust/target/release/agent /usr/local/bin/agent \
    && strip /usr/local/bin/agent


FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 git curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 agent \
    && useradd --system --uid 10001 --gid agent --home-dir /home/agent --create-home --shell /usr/sbin/nologin agent \
    && mkdir -p /data \
    && chown agent:agent /data

COPY --from=builder /usr/local/bin/agent /usr/local/bin/agent
COPY backend/apps/agent/agents /app/backend/apps/agent/agents

COPY backend/apps/agent/plugins/web/plugin.toml /app/backend/apps/agent/plugins/web/plugin.toml
COPY backend/apps/agent/plugins/knowledge/plugin.toml /app/backend/apps/agent/plugins/knowledge/plugin.toml
COPY backend/apps/agent/plugins/skills/plugin.toml /app/backend/apps/agent/plugins/skills/plugin.toml
COPY backend/apps/agent/plugins/conversations/plugin.toml /app/backend/apps/agent/plugins/conversations/plugin.toml
COPY backend/apps/agent/plugins/jev/plugin.toml /app/backend/apps/agent/plugins/jev/plugin.toml
COPY backend/apps/agent/plugins/follow_up/plugin.toml /app/backend/apps/agent/plugins/follow_up/plugin.toml
COPY backend/apps/agent/plugins/connectors/plugin.toml /app/backend/apps/agent/plugins/connectors/plugin.toml
COPY backend/apps/agent/plugins/zalo_tools/plugin.toml /app/backend/apps/agent/plugins/zalo_tools/plugin.toml
COPY backend/apps/agent/plugins/social_tools/plugin.toml /app/backend/apps/agent/plugins/social_tools/plugin.toml
COPY backend/apps/agent/plugins/platform_tools/plugin.toml /app/backend/apps/agent/plugins/platform_tools/plugin.toml
COPY backend/apps/agent/plugins/le_tan/plugin.toml /app/backend/apps/agent/plugins/le_tan/plugin.toml
COPY backend/apps/agent/plugins/dieu_hanh/plugin.toml /app/backend/apps/agent/plugins/dieu_hanh/plugin.toml
COPY backend/apps/agent/plugins/delegation/plugin.toml /app/backend/apps/agent/plugins/delegation/plugin.toml
COPY backend/apps/agent/plugins/truong_nhom/plugin.toml /app/backend/apps/agent/plugins/truong_nhom/plugin.toml

COPY backend/apps/agent/plugins/knowledge/migrations /app/backend/apps/agent/plugins/knowledge/migrations
COPY backend/apps/agent/plugins/skills/migrations /app/backend/apps/agent/plugins/skills/migrations
COPY backend/apps/agent/plugins/conversations/migrations /app/backend/apps/agent/plugins/conversations/migrations

COPY --from=ui /build/plugins/web/ui/dist /app/backend/apps/agent/plugins/web/ui/dist
COPY --from=ui /build/plugins/knowledge/ui/dist /app/backend/apps/agent/plugins/knowledge/ui/dist
COPY --from=ui /build/plugins/skills/ui/dist /app/backend/apps/agent/plugins/skills/ui/dist
COPY --from=ui /build/plugins/conversations/ui/dist /app/backend/apps/agent/plugins/conversations/ui/dist
COPY --from=ui /build/plugins/jev/ui/dist /app/backend/apps/agent/plugins/jev/ui/dist
COPY --from=ui /build/plugins/connectors/ui/dist /app/backend/apps/agent/plugins/connectors/ui/dist

USER agent
WORKDIR /app/backend/apps/agent
EXPOSE 8088
VOLUME ["/data"]

CMD ["agent", "serve", "--profile", "agents/dev", "--home", "/data", "--host", "0.0.0.0", "--port", "8088"]
