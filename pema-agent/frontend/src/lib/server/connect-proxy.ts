// Isolated external proxy for `/connect/v1/**` (Quick Connect channels).
//
// Only eight exact `(method, pathname)` pairs are forwarded to the agent service; every other path or method
// answers 404. Dashboard session cookies (`pema_session`, `contete_session`) are never read or forwarded,
// upstream `Set-Cookie` headers are stripped, and every response carries `Cache-Control: no-store`.

import { agentBaseUrl } from "@/lib/server/agent-proxy";
import {
  type Env,
  errorResponse,
  parseHttpUrl,
  responseHeadersFromUpstream,
} from "@/lib/server/http-proxy";

const BODYLESS_METHODS = new Set(["GET", "HEAD"]);

/** Strict allowlist mapping `"METHOD /connect/v1/..."` to its exact upstream path on the agent service. */
const ALLOWED_ROUTES: ReadonlyMap<string, string> = new Map([
  ["POST /connect/v1/pair/claim", "/v1/hooks/web/connect/pair/claim"],
  ["GET /connect/v1/info", "/v1/hooks/web/connect/info"],
  ["GET /connect/v1/zalo/groups", "/v1/hooks/web/connect/zalo/groups"],
  ["GET /connect/v1/zalo/messages", "/v1/hooks/web/connect/zalo/messages"],
  ["POST /connect/v1/zalo/send", "/v1/hooks/web/connect/zalo/send"],
  ["GET /connect/v1/zalo/capabilities", "/v1/hooks/web/connect/zalo/capabilities"],
  ["POST /connect/v1/zalo/call", "/v1/hooks/web/connect/zalo/call"],
  ["POST /connect/v1/chat", "/v1/chat"],
]);

/** Only these request headers pass through to the agent; cookies, Host, Forwarded and hop-by-hop headers never do. */
const FORWARDED_REQUEST_HEADERS = [
  "authorization",
  "idempotency-key",
  "content-type",
  "accept",
  "x-forwarded-for",
  "x-real-ip",
] as const;

export type ConnectUpstream =
  | { ok: true; url: URL }
  | { ok: false; status: 404 | 502; message: string };

/** Resolve one whitelisted `(method, pathname)` pair to `<agentBaseUrl><target><search>`. */
export function resolveConnectUpstream(
  method: string,
  pathname: string,
  search: string,
  base: string,
): ConnectUpstream {
  const targetPath = ALLOWED_ROUTES.get(`${method.toUpperCase()} ${pathname}`);
  if (!targetPath) {
    return { ok: false, status: 404, message: "Không tìm thấy đường dẫn." };
  }
  const baseUrl = parseHttpUrl(base);
  if (!baseUrl) {
    return {
      ok: false,
      status: 502,
      message: "Địa chỉ dịch vụ agent chưa được cấu hình đúng.",
    };
  }
  const prefix = baseUrl.pathname.replace(/\/+$/, "");
  const url = new URL(`${prefix}${targetPath}${search}`, baseUrl.origin);
  return { ok: true, url };
}

function buildUpstreamHeaders(incoming: Headers): Headers {
  const out = new Headers();
  for (const name of FORWARDED_REQUEST_HEADERS) {
    const value = incoming.get(name);
    if (value !== null && value !== "") {
      out.set(name, value);
    }
  }
  out.delete("cookie");
  return out;
}

export interface ConnectForwardOptions {
  env?: Env;
  fetchImpl?: typeof fetch;
}

/** Forward a single external Quick Connect request strictly within the 8-endpoint allowlist. */
export async function forwardToConnect(
  request: Request,
  options: ConnectForwardOptions = {},
): Promise<Response> {
  const env = options.env ?? process.env;
  const fetchImpl = options.fetchImpl ?? fetch;
  const base = agentBaseUrl(env);
  const incoming = new URL(request.url);
  const method = request.method.toUpperCase();
  const resolved = resolveConnectUpstream(method, incoming.pathname, incoming.search, base);

  if (!resolved.ok) {
    const code = resolved.status === 404 ? "not_found" : "internal";
    return errorResponse(resolved.status, code, resolved.message);
  }

  const headers = buildUpstreamHeaders(request.headers);
  const init: RequestInit & { duplex?: "half" } = {
    method,
    headers,
    redirect: "manual",
    cache: "no-store",
    signal: request.signal,
  };
  if (!BODYLESS_METHODS.has(method) && request.body) {
    init.body = request.body;
    init.duplex = "half";
  }

  let upstream: Response;
  try {
    upstream = await fetchImpl(resolved.url, init);
  } catch {
    return errorResponse(502, "internal", "Không kết nối được dịch vụ agent.");
  }

  const out = responseHeadersFromUpstream(upstream, new URL(base));
  out.delete("set-cookie");
  out.set("cache-control", "no-store");
  return new Response(upstream.body, {
    status: upstream.status,
    statusText: upstream.statusText,
    headers: out,
  });
}
