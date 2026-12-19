import type { ErrorCode, MeResponse } from "./index";

/** Error raised when a dashboard request fails. */
export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
    public code?: ErrorCode,
    public requestId?: string | null,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

type MaybeResult<T> = { data?: T; error?: unknown; response: Response };
type LoginBody = { email: string; password: string };
type LoginResponse = { email: string };
type LoginPath = "/api/v1/auth/login";
type LogoutPath = "/api/v1/auth/logout";
type MePath = "/api/v1/me";

async function request<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<MaybeResult<T>> {
  const response = await fetch(path, {
    method,
    credentials: "include",
    headers: body === undefined ? undefined : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    let error: unknown;
    try {
      error = await response.json();
    } catch {
      error = undefined;
    }
    return { error, response };
  }
  if (response.status === 204) return { response };
  return { data: (await response.json()) as T, response };
}

type HttpClient = {
  GET(path: MePath): Promise<MaybeResult<MeResponse>>;
  POST(path: LoginPath, options: { body: LoginBody }): Promise<MaybeResult<LoginResponse>>;
  POST(path: LogoutPath): Promise<MaybeResult<undefined>>;
};

function post(path: LoginPath, options: { body: LoginBody }): Promise<MaybeResult<LoginResponse>>;
function post(path: LogoutPath): Promise<MaybeResult<undefined>>;
function post(
  path: LoginPath | LogoutPath,
  options?: { body: LoginBody },
): Promise<MaybeResult<LoginResponse> | MaybeResult<undefined>> {
  return options === undefined
    ? request<undefined>("POST", path)
    : request<LoginResponse>("POST", path, options.body);
}

/** Same-origin session client used by the login form and signed-in shell. */
export const http: HttpClient = {
  GET: (path) => request<MeResponse>("GET", path),
  POST: post,
};

/** Redirect a browser with an expired session to the login screen. */
export function redirectToLogin(): void {
  if (typeof window === "undefined") return;
  if (window.location.pathname !== "/login") window.location.href = "/login";
}

/** Read a server error body into the message shown in the dashboard. */
function messageFromUnknown(error: unknown, status: number): string {
  if (error && typeof error === "object") {
    const body = error as { error?: { message?: string }; detail?: unknown };
    if (body.error?.message) return body.error.message;
    if (typeof body.detail === "string") return body.detail;
  }
  return `Lỗi ${status}`;
}

/** Await a request result and throw `ApiError` for network or HTTP failures. */
export async function unwrap<T>(promise: Promise<MaybeResult<T>>): Promise<T> {
  let result: MaybeResult<T>;
  try {
    result = await promise;
  } catch {
    throw new ApiError(0, "Không kết nối được server");
  }
  const { data, error, response } = result;
  if (response.status === 401 && !new URL(response.url, "http://x").pathname.includes("/auth/")) {
    redirectToLogin();
    throw new ApiError(401, "Chưa đăng nhập", "unauthenticated");
  }
  if (!response.ok || error !== undefined) {
    const body = error as { error?: { code?: ErrorCode; request_id?: string | null } } | undefined;
    throw new ApiError(
      response.status,
      messageFromUnknown(error, response.status),
      body?.error?.code,
      body?.error?.request_id,
    );
  }
  return data as T;
}

/** One key per user action. */
export function newIdempotencyKey(): string {
  // `randomUUID` only exists in secure contexts (https/localhost); over plain http
  // (e.g. a Tailscale IP) only `getRandomValues` is available, so build the v4 UUID from it.
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6]! & 0x0f) | 0x40; // version 4
  bytes[8] = (bytes[8]! & 0x3f) | 0x80; // RFC 4122 variant
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/** Readable message for a caught value in `catch (e)` blocks. */
export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : "Có lỗi xảy ra";
}
