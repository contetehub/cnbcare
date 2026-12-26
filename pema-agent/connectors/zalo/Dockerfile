# syntax=docker/dockerfile:1
# The Zalo connector (connectors/zalo): a standalone Rust service (`zalo-connector`) that talks to the agent over the
# connector protocol (docs/CONNECTOR-PROTOCOL.md) and shares no code with backend/. It runs the Zalo clients (bot, OA,
# personal), serves its own admin pages to the CNB Agent dashboard, and starts the Bun bridge (zca-js) as a child process while
# a personal account needs it: the bridge's packages are installed here, so nobody installs it from the admin pages.
# Build context: connectors/zalo/ (see docker-compose.yml). Ignore rules: Dockerfile.dockerignore.
#
# Stages: bun -> ui (builds the admin pages' script), bridge (the bridge's production packages);
# builder (Rust release binary `zalo-connector`) -> runtime (Debian slim, non-root + Bun binary).

FROM oven/bun:1-slim AS bun


FROM bun AS ui
WORKDIR /build/ui
COPY ui/package.json ui/bun.lock ./
RUN --mount=type=cache,target=/root/.bun/install/cache \
    bun install --frozen-lockfile
COPY ui ./
RUN bun run build


FROM bun AS bridge
WORKDIR /build/bridge
COPY bridge/package.json bridge/bun.lock ./
RUN --mount=type=cache,target=/root/.bun/install/cache \
    bun install --frozen-lockfile --production
COPY bridge/tsconfig.json ./
COPY bridge/src src
COPY bridge/scripts scripts


FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app/rust

COPY rust/ ./

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/rust/target \
    cargo build --release -p zalo-server --bin zalo-connector \
    && cp /app/rust/target/release/zalo-connector /usr/local/bin/zalo-connector \
    && strip /usr/local/bin/zalo-connector


FROM debian:bookworm-slim AS runtime

ENV ZALO_BRIDGE_DIR=/app/bridge \
    ZALO_UI_DIR=/app/ui/dist \
    ZALO_DATA_DIR=/data \
    ZALO_SHARED_MEDIA_DIR=/data/shared_media

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 zalo \
    && useradd --system --uid 10001 --gid zalo --home-dir /home/zalo --create-home --shell /usr/sbin/nologin zalo \
    && mkdir -p /data /data/shared_media \
    && chown -R zalo:zalo /data

COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
COPY --from=builder /usr/local/bin/zalo-connector /usr/local/bin/zalo-connector
COPY --from=bridge /build/bridge /app/bridge
COPY --from=ui /build/ui/dist /app/ui/dist

USER zalo
WORKDIR /app
EXPOSE 8089
VOLUME ["/data"]

CMD ["zalo-connector"]
