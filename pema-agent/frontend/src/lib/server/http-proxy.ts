/** The environment values read by the server-side proxy modules. */
export type Env = Readonly<Record<string, string | undefined>>;

/** Hop-by-hop headers (RFC 9110 section 7.6.1) plus headers set from the upstream request. */
const HOP_BY_HOP = new Set([
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "proxy-connection",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);

/** Headers a browser client can send to forge its address or origin. */
const FORGEABLE = new Set([
  "host",
  "forwarded",
  "x-forwarded-for",
  "x-forwarded-host",
  "x-forwarded-proto",
  "x-forwarded-port",
  "x-real-ip",
]);

/** One percent-decoded path segment, or null when it is not valid percent-encoding. */
export function decodeSegment(segment: string): string | null {
  try {
    return decodeURIComponent(segment);
  } catch {
    return null;
  }
}

/** True when a decoded path segment could move a request outside its intended path. */
export function isUnsafeSegment(decoded: string): boolean {
  return (
    decoded === "." ||
    decoded === ".." ||
    decoded.includes("/") ||
    decoded.includes("\\") ||
    decoded.includes("\0")
  );
}

/** Parse an upstream address and allow only HTTP(S) URLs. */
export function parseHttpUrl(value: string): URL | null {
  try {
    const url = new URL(value);
    return url.protocol === "http:" || url.protocol === "https:" ? url : null;
  } catch {
    return null;
  }
}

/** Names listed in the `Connection` header are hop-by-hop for this connection too. */
function connectionTokens(headers: Headers): Set<string> {
  const names = (headers.get("connection") ?? "")
    .split(",")
    .map((token) => token.trim().toLowerCase())
    .filter((name) => name !== "");
  return new Set(names);
}

/** Headers dropped on the way to an upstream service. */
function isDroppedRequestHeader(key: string, perConnection: Set<string>): boolean {
  return (
    HOP_BY_HOP.has(key) || FORGEABLE.has(key) || perConnection.has(key) || key === "accept-encoding"
  );
}

/** Copy request headers while removing connection-specific and forgeable values. */
export function requestHeadersForUpstream(incoming: Headers): Headers {
  const perConnection = connectionTokens(incoming);
  const out = new Headers();
  incoming.forEach((value, name) => {
    if (isDroppedRequestHeader(name.toLowerCase(), perConnection)) return;
    out.append(name, value);
  });
  return out;
}

/** Turn an upstream redirect into a same-origin relative location when possible. */
function relativeLocation(location: string, base: URL): string {
  try {
    const target = new URL(location, base);
    if (target.origin === base.origin) return `${target.pathname}${target.search}${target.hash}`;
  } catch {
    // Keep a non-URL Location value unchanged.
  }
  return location;
}

/** Headers dropped from an upstream response after fetch has decoded its body. */
function isDroppedResponseHeader(
  key: string,
  perConnection: Set<string>,
  decoded: boolean,
): boolean {
  if (key === "set-cookie") return true;
  if (HOP_BY_HOP.has(key) || perConnection.has(key)) return true;
  return decoded && (key === "content-encoding" || key === "content-length");
}

/** Copy response headers and preserve each upstream cookie as its own header. */
export function responseHeadersFromUpstream(upstream: Response, base: URL): Headers {
  const perConnection = connectionTokens(upstream.headers);
  const decoded = upstream.headers.has("content-encoding");
  const out = new Headers();
  upstream.headers.forEach((value, name) => {
    const key = name.toLowerCase();
    if (isDroppedResponseHeader(key, perConnection, decoded)) return;
    out.append(name, key === "location" ? relativeLocation(value, base) : value);
  });
  upstream.headers.getSetCookie().forEach((cookie) => out.append("set-cookie", cookie));
  return out;
}

/** Build the JSON error response shared by the server-side proxy routes. */
export function errorResponse(status: number, code: string, message: string): Response {
  return Response.json(
    { error: { code, message, request_id: null } },
    { status, headers: { "cache-control": "no-store" } },
  );
}
