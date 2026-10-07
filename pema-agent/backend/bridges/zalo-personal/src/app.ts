/**
 * The Hono application of the bridge.
 *
 * New module (no TS original: the original had no HTTP surface for zca-js). `GET /health` is the only
 * unsigned route; every route under `/v1` needs a valid HMAC (see `auth.ts`). There is no on/off flag
 * (package Z1).
 */
import { Hono, type MiddlewareHandler } from "hono";
import { bodyLimit } from "hono/body-limit";
import { SIGNATURE_HEADER, TIMESTAMP_HEADER, verifySignature } from "./auth.js";
import type { BridgeConfig } from "./config.js";
import type { AppDeps } from "./deps.js";
import { fail, jsonResponse, ok, type AppEnv } from "./http.js";
import { createLogger, errorInfo } from "./logger.js";
import { accountRoutes } from "./routes-accounts.js";
import { directoryRoutes } from "./routes-directory.js";
import { messagingRoutes } from "./routes-messaging.js";

const log = createLogger("app");

/** `GET /health` is the only unsigned route and returns nothing but `ok` and the account count. */
function createBaseApp(activeAccounts: () => number): Hono<AppEnv> {
  const app = new Hono<AppEnv>();
  app.get("/health", () => ok({ accounts: activeAccounts() }));
  app.notFound(() => fail("bad_request", "Unknown route", { status: 404 }));
  app.onError((err) => {
    log.error(errorInfo(err), "Unhandled error");
    return jsonResponse(500, {
      ok: false,
      error: { kind: "transport", message: "Internal bridge error" },
    });
  });
  return app;
}

/** Largest request body: a 10 MB attachment is ~13.4 MB as base64. */
export const MAX_BODY_BYTES = 16 * 1024 * 1024;

function hmacMiddleware(secret: string, clock: () => number): MiddlewareHandler<AppEnv> {
  return async (c, next) => {
    const rawBody = new Uint8Array(await c.req.arrayBuffer());
    const result = verifySignature({
      secret,
      timestamp: c.req.header(TIMESTAMP_HEADER),
      signature: c.req.header(SIGNATURE_HEADER),
      body: rawBody,
      nowSeconds: Math.floor(clock() / 1000),
    });
    if (!result.ok) {
      log.warn({ reason: result.reason }, "Request refused: bad signature");
      return fail("unauthorized", "Missing or invalid signature");
    }
    c.set("rawBody", rawBody);
    await next();
  };
}

export function createApp(
  config: BridgeConfig,
  deps: AppDeps,
  clock: () => number = () => Date.now(),
): Hono<AppEnv> {
  const app = createBaseApp(() => deps.accounts.activeCount());

  app.use(
    "/v1/*",
    bodyLimit({
      maxSize: MAX_BODY_BYTES,
      onError: () => fail("bad_request", "Body too large", { status: 413 }),
    }),
  );
  app.use("/v1/*", hmacMiddleware(config.secret, clock));
  app.route("/v1", accountRoutes(deps));
  app.route("/v1", messagingRoutes(deps));
  app.route("/v1", directoryRoutes(deps));
  return app;
}
