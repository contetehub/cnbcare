/**
 * Dynamic zca-js action catalog, guarded execution, and buffered realtime events routes.
 *
 * Exposes `GET /actions/catalog`, `POST /accounts/:id/actions`, and `GET /accounts/:id/events`.
 * Actions classified as `send` pass the exact same KillSwitch + AccountSafety gates as
 * `routes-messaging.ts`; actions classified as `write` are blocked when KillSwitch is on with
 * scope `all`.
 */
import { Hono } from "hono";
import { z } from "zod";
import type { AppDeps } from "./deps.js";
import { fail, failFromThrown, ok, parseJsonBody, parseQuery, type AppEnv } from "./http.js";
import { createLogger, errorInfo } from "./logger.js";
import { accountIdSchema } from "./schemas.js";
import { laLoiMayChuTuChoi } from "./zalo-send.js";
import {
  FORBIDDEN_ZCA_METHODS,
  ZCA_ACTION_BY_NAME,
  ZCA_ACTION_CATALOG,
  hydrateZcaArgs,
  normalizeZcaResult,
} from "./zca-catalog.js";

const log = createLogger("routes-actions");

const executeActionBodySchema = z.object({
  action: z.string().min(1).max(80),
  args: z.array(z.unknown()).max(20).optional().default([]),
  proactive: z.boolean().optional().default(false),
});

const eventsQuerySchema = z.object({
  kind: z.string().max(64).optional(),
  limit: z.coerce.number().int().min(1).max(200).default(50),
});

export function actionRoutes(deps: AppDeps): Hono<AppEnv> {
  const { accounts, killSwitch } = deps;
  const app = new Hono<AppEnv>();

  const idOf = (raw: string | undefined): string | null => {
    const parsed = accountIdSchema.safeParse(raw);
    return parsed.success ? parsed.data : null;
  };
  const badId = (): Response => fail("bad_request", "invalid account id");

  app.get("/actions/catalog", () => {
    const categories = Array.from(new Set(ZCA_ACTION_CATALOG.map((item) => item.category)));
    return ok({
      total: ZCA_ACTION_CATALOG.length,
      categories,
      actions: ZCA_ACTION_CATALOG,
    });
  });

  app.post("/accounts/:id/actions", async (c) => {
    const id = idOf(c.req.param("id"));
    if (!id) return badId();

    const body = parseJsonBody(c, executeActionBodySchema);
    if (!body.ok) return body.response;

    const { action, args, proactive } = body.data;
    if (FORBIDDEN_ZCA_METHODS.has(action) || !ZCA_ACTION_BY_NAME.has(action)) {
      return fail("bad_request", `Unknown or forbidden Zalo API action: ${action}`);
    }
    const spec = ZCA_ACTION_BY_NAME.get(action);
    if (!spec) {
      return fail("bad_request", `Unknown or forbidden Zalo API action: ${action}`);
    }

    const account = accounts.get(id);
    const api = account?.canSend ? account.api : null;
    if (!account || !api) {
      return fail("not_running", "Account is not running");
    }

    if (spec.kind === "send") {
      const kill = killSwitch.get();
      if (killSwitch.blocks(proactive)) {
        return fail("kill_switch", `Kill switch is on (scope ${kill.scope})`);
      }

      const admission = account.safety.admit(proactive);
      if (!admission.ok) return fail(admission.kind, admission.message);

      const fn = (api as unknown as Record<string, (...params: unknown[]) => unknown>)[spec.action];
      if (typeof fn !== "function") {
        account.safety.failed(admission.reservation, false);
        return fail("bad_request", `Zalo API action is not available: ${spec.action}`);
      }

      try {
        const raw = await Promise.resolve(fn.apply(api, hydrateZcaArgs(args)));
        account.safety.succeeded();
        return ok({
          action: spec.action,
          category: spec.category,
          kind: spec.kind,
          data: normalizeZcaResult(raw),
        });
      } catch (err) {
        const outcome = account.safety.failed(admission.reservation, laLoiMayChuTuChoi(err));
        log.warn(
          { accountId: id, action: spec.action, proactive, ...errorInfo(err) },
          "Action send failed",
        );
        if (outcome.blockedNow) {
          log.error(
            { accountId: id, action: spec.action },
            "Account blocked after repeated rejected sends",
          );
          accounts.reportBlocked(account);
        }
        return failFromThrown(err);
      }
    }

    if (spec.kind === "write") {
      const kill = killSwitch.get();
      if (kill.on && kill.scope === "all") {
        return fail("kill_switch", "Kill switch is on (scope all)");
      }
    }

    const fn = (api as unknown as Record<string, (...params: unknown[]) => unknown>)[spec.action];
    if (typeof fn !== "function") {
      return fail("bad_request", `Zalo API action is not available: ${spec.action}`);
    }

    try {
      const raw = await Promise.resolve(fn.apply(api, hydrateZcaArgs(args)));
      return ok({
        action: spec.action,
        category: spec.category,
        kind: spec.kind,
        data: normalizeZcaResult(raw),
      });
    } catch (err) {
      log.warn(
        { accountId: id, action: spec.action, kind: spec.kind, ...errorInfo(err) },
        "Action failed",
      );
      return failFromThrown(err);
    }
  });

  app.get("/accounts/:id/events", (c) => {
    const id = idOf(c.req.param("id"));
    if (!id) return badId();

    const query = parseQuery(c, eventsQuerySchema);
    if (!query.ok) return query.response;

    return ok({
      account_id: id,
      events: accounts.getBufferedEvents(id, query.data.kind, query.data.limit),
    });
  });

  return app;
}
