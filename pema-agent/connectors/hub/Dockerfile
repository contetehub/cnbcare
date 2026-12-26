# syntax=docker/dockerfile:1
# The hub connector (connectors/hub): a standalone Rust service (`hub-server`) for the Pancake/Facebook and TikTok
# channels. It talks to the agent over the connector protocol (docs/CONNECTOR-PROTOCOL.md), shares no code with backend/
# and serves its own admin pages. No keys in the image: compose passes every secret at run time.
# Build context: connectors/hub/ (see infra/docker-compose.yml). Ignore rules: Dockerfile.dockerignore.
#
# Stages: ui (Bun builds the admin pages' script), builder (Rust release binary `hub-server`)
# -> runtime (Debian slim, non-root; runs read-only, only /tmp is writable).

FROM oven/bun:1-slim AS ui
WORKDIR /build/ui
# bun.lock is optional (`*`) until it is committed; then add --frozen-lockfile, as in connectors/zalo/Dockerfile.
COPY ui/package.json ui/bun.lock* ./
RUN --mount=type=cache,target=/root/.bun/install/cache \
    bun install
COPY ui ./
# vite alone, not the `build` script: that one runs tsc first, and a type error must not stop the image.
RUN bun run vite build


FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app/rust

COPY rust/ ./

# target/ is a cache mount, gone after this RUN: the binary is copied out in the same command.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/rust/target,id=hub-connectors-target \
    cargo build --release -p hub-server --bin hub-server \
    && cp /app/rust/target/release/hub-server /usr/local/bin/hub-server \
    && strip /usr/local/bin/hub-server


FROM debian:bookworm-slim AS runtime

ENV HUB_UI_DIR=/app/ui/dist

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 hub \
    && useradd --system --uid 10001 --gid hub --home-dir /home/hub --create-home --shell /usr/sbin/nologin hub

COPY --from=builder /usr/local/bin/hub-server /usr/local/bin/hub-server
COPY --from=ui /build/ui/dist /app/ui/dist

USER hub
WORKDIR /app
EXPOSE 8090

CMD ["hub-server"]
