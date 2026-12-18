# syntax=docker/dockerfile:1
# Pure-Rust Agent Harness Core image: zero frontend/UI build stages, zero JavaScript runtime,
# zero plugin UI assets, zero connectors, and zero external plugin manifests.
# Build context: repository root.
#
# Stages:
#   1. builder — compiles the `agent` binary from `agent-server` with configurable Cargo features.
#   2. runtime — minimal Debian slim image running as non-root user `agent` (10001:10001).

FROM rust:1-bookworm AS builder

ARG CARGO_FEATURES="--no-default-features"

RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app/backend/rust

COPY backend/rust/Cargo.toml backend/rust/Cargo.lock ./
COPY backend/rust/crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/backend/rust/target \
    cargo build --release -p agent-server --bin agent ${CARGO_FEATURES} \
    && cp /app/backend/rust/target/release/agent /usr/local/bin/agent \
    && strip /usr/local/bin/agent


FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 agent \
    && useradd --system --uid 10001 --gid agent --home-dir /home/agent --create-home --shell /usr/sbin/nologin agent \
    && mkdir -p /data /app \
    && chown agent:agent /data

COPY --from=builder /usr/local/bin/agent /usr/local/bin/agent
COPY backend/apps/agent/agents/core /app/agents/core

USER agent
WORKDIR /app
EXPOSE 8088
VOLUME ["/data"]

CMD ["agent", "serve", "--profile", "/app/agents/core", "--home", "/data", "--host", "0.0.0.0", "--port", "8088"]
