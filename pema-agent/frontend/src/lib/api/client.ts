import createClient from "openapi-fetch";

import type { ErrorCode, ErrorResponse } from "./index";
import type { paths } from "./schema";

/** Typed client over the generated OpenAPI paths. `/api/*` is proxied to the BE (see next.config.ts). */
export const api = createClient<paths>({ baseUrl: "" });

/** Error raised for any non-2xx response. `message` is Vietnamese text from the BE, safe to show. */
export class ApiError extends Error {
  readonly status: number;
  readonly code: ErrorCode | "network";
  readonly requestId: string | null;

  constructor(status: number, code: ErrorCode | "network", message: string, requestId?: string | null) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.requestId = requestId ?? null;
  }
}

function isErrorResponse(value: unknown): value is ErrorResponse {
  if (typeof value !== "object" || value === null || !("error" in value)) return false;
  const body = (value as { error: unknown }).error;
  return typeof body === "object" && body !== null && "message" in body && "code" in body;
}

interface FetchResult<T> {
  data?: T;
  error?: unknown;
  response: Response;
}

function toApiError(result: { error?: unknown; response: Response }): ApiError {
  if (isErrorResponse(result.error)) {
    const { code, message, request_id } = result.error.error;
    return new ApiError(result.response.status, code, message, request_id);
  }
  return new ApiError(result.response.status, "internal", "Có lỗi xảy ra. Vui lòng thử lại.");
}

/** Resolve with the response body or throw `ApiError`. */
export async function unwrap<T>(request: Promise<FetchResult<T>>): Promise<T> {
  let result: FetchResult<T>;
  try {
    result = await request;
  } catch {
    throw new ApiError(0, "network", "Không kết nối được máy chủ. Kiểm tra mạng rồi thử lại.");
  }
  if (!result.response.ok) throw toApiError(result);
  return result.data as T;
}

/** For endpoints that answer 204 / empty body. */
export async function unwrapEmpty(request: Promise<FetchResult<unknown>>): Promise<void> {
  await unwrap(request);
}

/** Fresh key for one user action; retries of the same action must reuse it. */
export function newIdempotencyKey(): string {
  return crypto.randomUUID();
}
