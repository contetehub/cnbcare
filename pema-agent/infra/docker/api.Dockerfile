# syntax=docker/dockerfile:1
# One image for the CRM API, the one-shot migrate job, demo seeder, and retention CLI (different subcommand each).
# Build context: pema-agent/ (see docker-compose.yml). Ignore rules: api.Dockerfile.dockerignore.
#
# Stages: builder (Rust release binary) -> runtime (Debian bookworm-slim, non-root, no compiler, no Python).

FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app/backend/rust

COPY backend/rust/Cargo.toml backend/rust/Cargo.lock* ./
COPY backend/rust/crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/backend/rust/target \
    cargo build --release -p crm-server --bin pema-crm \
    && cp /app/backend/rust/target/release/pema-crm /usr/local/bin/pema-crm \
    && strip /usr/local/bin/pema-crm


FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 pema \
    && useradd --system --uid 10001 --gid pema --home-dir /app --shell /usr/sbin/nologin pema \
    && mkdir -p /var/lib/pema \
    && chown -R pema:pema /var/lib/pema

COPY --from=builder /usr/local/bin/pema-crm /usr/local/bin/pema-crm

ENV PEMA_DATA_DIR=/var/lib/pema

USER pema
EXPOSE 8000
VOLUME ["/var/lib/pema"]

CMD ["pema-crm", "serve", "--host", "0.0.0.0", "--port", "8000"]
