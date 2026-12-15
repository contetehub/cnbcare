/** The role returned by the agent dashboard session. */
export type Role = "owner";

/** Permissions used by the agent dashboard navigation and session. */
export type Permission =
  | "admin.agents"
  | "kb.read"
  | "kb.manage"
  | "admin.model"
  | "admin.tools"
  | "admin.usage";

/** Error codes returned by the dashboard session and agent routes. */
export type ErrorCode =
  | "unauthenticated"
  | "forbidden"
  | "not_found"
  | "validation_failed"
  | "rate_limited"
  | "not_implemented"
  | "ai_unavailable"
  | "tool_unavailable"
  | "internal"
  | "refused";

/** Error body returned by a failed dashboard request. */
export type ErrorResponse = {
  error: {
    code: ErrorCode;
    message: string;
    request_id?: string | null;
  };
};

/** Signed-in user summary returned by `GET /api/v1/me`. */
export type UserSummary = {
  id: string;
  clinic_id: string;
  clinic_name: string;
  display_name: string;
  role: Role;
};

/** Session payload returned by `GET /api/v1/me`. */
export type MeResponse = {
  user: UserSummary;
  permissions: Permission[];
};
