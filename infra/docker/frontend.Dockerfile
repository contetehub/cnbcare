# syntax=docker/dockerfile:1
# TanStack Start dashboard (package E), built by Vite and run by bun. Build context: the repo root. Ignore rules:
# frontend.Dockerfile.dockerignore.
#
# `bun run build` writes a self-contained Nitro server to .output/ (vite.config.ts, preset bun), which the runtime stage
# copies. The browser talks only to this server; its server routes (src/routes/api/$.ts, src/routes/agent/$.ts,
# src/routes/healthz.ts) forward /api/v1, /agent and /healthz to the API and the agent. The API address is NOT part of
# the image: the handlers read the environment variable CONTETE_API_INTERNAL_URL on every request (compose passes
# http://api:8000), so the same image runs against any address, set with `docker run -e` or `environment:`. Unset, it
# falls back to CONTETE_API_URL, then 127.0.0.1:8000.
#
# The build keeps the repo layout (frontend/ next to backend/ and connectors/): globals.css scans the page sources of
# the agent plugins (backend/apps/agent/plugins/*/ui/src) and of the connectors (connectors/*/ui/src), the only parts
# of backend/ and connectors/ the ignore file lets in. A new connector with pages needs its own COPY line below.
FROM oven/bun:1-alpine AS deps
WORKDIR /app/frontend
COPY frontend/package.json frontend/bun.lock ./
RUN --mount=type=cache,target=/root/.bun/install/cache \
    bun install --frozen-lockfile

FROM oven/bun:1-alpine AS builder
WORKDIR /app/frontend
COPY --from=deps /app/frontend/node_modules ./node_modules
COPY backend/apps/agent/plugins /app/backend/apps/agent/plugins
COPY connectors/zalo/ui/src /app/connectors/zalo/ui/src
# the OpenAPI file is the input of `bun run gen:types` (kept committed, so a build does not regenerate it)
COPY frontend/ ./
RUN mkdir -p public && bun run build

FROM oven/bun:1-alpine AS runtime
WORKDIR /app
ENV NODE_ENV=production PORT=3000 HOST=0.0.0.0
RUN addgroup --system --gid 10001 contete && adduser --system --uid 10001 --ingroup contete contete
COPY --from=builder --chown=contete:contete /app/frontend/.output ./.output
USER contete
EXPOSE 3000
CMD ["bun", ".output/server/index.mjs"]
