// Fake agent service for `bun run dev:mock` (plan C): `scripts/dev-mock.mjs` points `CONTETE_AGENT_INTERNAL_URL` at this
// server, so the dashboard's `/agent/...` proxy reaches it with a token from `POST /api/v1/auth/agent-token`. It
// answers only what the plugin pages read when they open: the list of plugin scripts and the agent's own admin
// routes. Zalo is a connector now: `CONTETE_CONNECTOR_URLS` points `zalo` at `<this server>/connectors/zalo`, answered
// by `connector-zalo.ts` with the same token check. Not part of the host API contract (`openapi.json`), so its routes
// live in their own table, not in `handlers/`.
import { randomUUID } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import type { IncomingMessage, ServerResponse } from "node:http";
import { fileURLToPath } from "node:url";

import { registerAgentCases } from "./agent-cases";
import { registerAgentSettings } from "./agent-settings";
import { ZALO_BASE } from "./connector-zalo";
import { registerKnowledge } from "./knowledge";
import {
  DAY,
  HOUR,
  MIN,
  Router,
  bodyOf,
  isoFromNow,
  parseJson,
  readBody,
  type Ctx,
  type Reply,
} from "./core";

const PLUGINS_DIR = fileURLToPath(new URL("../../backend/apps/agent/plugins/", import.meta.url));
/** Plugins with a browser script, as `GET /v1/admin/ui` lists them. */
const UI_PLUGINS = ["knowledge"] as const;
const TOKEN_TTL_MS = 12 * HOUR;
const AGENT_PATHS = ["/v1/", "/ui/", `${ZALO_BASE}/`];

const tokens = new Map<string, number>();

export function isAgentPath(pathname: string): boolean {
  return AGENT_PATHS.some((prefix) => pathname.startsWith(prefix));
}

/** A dashboard login of the plugin `web` (`POST /v1/hooks/web/login`): any email and password sign in here. */
function issueAgentToken(): { token: string; expires_at: string } {
  const token = `mock-agent-${randomUUID()}`;
  tokens.set(token, Date.now() + TOKEN_TTL_MS);
  return { token, expires_at: isoFromNow(TOKEN_TTL_MS) };
}

const MOCK_EMAIL = "admin@agent.test";

/** The plugin `web`'s open routes (no token): the frontend server signs in through them. */
function answerWebHooks(method: string, path: string): Reply | null {
  if (method === "GET" && path === "/v1/hooks/web/state") return { body: { needs_setup: false } };
  if (method === "POST" && (path === "/v1/hooks/web/login" || path === "/v1/hooks/web/setup")) {
    return { body: { ...issueAgentToken(), email: MOCK_EMAIL } };
  }
  return null;
}

/** The plugin `web`'s routes for a signed-in admin. */
function answerWebAdmin(method: string, path: string): Reply | null {
  if (method === "GET" && path === "/v1/plugins/web/me") {
    return { body: { email: MOCK_EMAIL, created_at: isoFromNow(-30 * 24 * HOUR) } };
  }
  if (method === "POST" && path === "/v1/plugins/web/password") {
    return { body: { ...issueAgentToken(), email: MOCK_EMAIL } };
  }
  return null;
}

function tokenValid(authorization: string | undefined): boolean {
  const token = authorization?.startsWith("Bearer ") ? authorization.slice(7) : "";
  const expiresAt = tokens.get(token);
  return expiresAt !== undefined && expiresAt > Date.now();
}

/** The gateway's error shape: `{error: {kind, message}}`; plugin routes say `{detail}`. */
function gatewayError(status: number, kind: string, message: string): Reply {
  return { status, body: { error: { kind, message } } };
}

function numberOr(raw: string | null, fallback: number): number {
  const n = raw === null ? Number.NaN : Number.parseInt(raw, 10);
  return Number.isNaN(n) || n < 0 ? fallback : n;
}

type ModelShown = {
  provider: string;
  model: string;
  base_url: string | null;
  reasoning: string | null;
  dialect: string | null;
  window_tokens: number | null;
  api_key: string;
  api_key_broken: boolean;
  sources: Record<string, "db" | "profile" | "unset">;
  stored: boolean;
  entry_id: string | null;
};

const MODEL_FROM_PROFILE: ModelShown = {
  provider: "openai-compatible",
  model: "deepseek-chat",
  base_url: "https://api.deepseek.com/v1",
  reasoning: null,
  dialect: "deepseek",
  window_tokens: 128000,
  api_key: "",
  api_key_broken: false,
  sources: {
    provider: "profile",
    model: "profile",
    base_url: "profile",
    reasoning: "profile",
    dialect: "profile",
    window_tokens: "profile",
    api_key: "unset",
  },
  stored: false,
  entry_id: null,
};

let model: ModelShown = structuredClone(MODEL_FROM_PROFILE);

function patchModel(changes: Record<string, string | null>): ModelShown {
  const next = structuredClone(model);
  Object.entries(changes).forEach(([key, value]) => {
    if (key === "api_key") {
      next.api_key = value === null ? "" : "sk-…mẫu";
      next.sources.api_key = value === null ? "unset" : "db";
      return;
    }
    Object.assign(next, { [key]: value });
    next.sources[key] = "db";
  });
  next.stored = true;
  next.entry_id = null;
  model = next;
  return model;
}

type EntryFields = {
  label: string;
  provider: string;
  model: string;
  base_url: string | null;
  reasoning: string | null;
  dialect: string | null;
  window_tokens: number | null;
};
type EntryRow = EntryFields & { id: string; has_key: boolean };

const sampleEntry = (id: string, fields: EntryFields, hasKey = true): EntryRow => ({
  id: id.repeat(32).slice(0, 32),
  has_key: hasKey,
  ...fields,
});

let entries: EntryRow[] = [
  sampleEntry("a", {
    label: "DeepSeek công ty",
    provider: "openai-compatible",
    model: "deepseek-v4-pro",
    base_url: "https://api.deepseek.com",
    reasoning: null,
    dialect: "deepseek",
    window_tokens: 128000,
  }),
  sampleEntry("b", {
    label: "DeepSeek dự phòng",
    provider: "openai-compatible",
    model: "deepseek-v4-flash",
    base_url: "https://api.deepseek.com",
    reasoning: null,
    dialect: "deepseek",
    window_tokens: null,
  }),
  sampleEntry("c", {
    label: "OpenAI trợ lý nhanh",
    provider: "openai-compatible",
    model: "gpt-5-mini",
    base_url: "https://api.openai.com/v1",
    reasoning: null,
    dialect: "openai",
    window_tokens: 400000,
  }),
  sampleEntry(
    "d",
    {
      label: "Claude thử",
      provider: "anthropic",
      model: "claude-sonnet-5-5",
      base_url: null,
      reasoning: null,
      dialect: null,
      window_tokens: 200000,
    },
    false,
  ),
];

const entryShown = (entry: EntryRow) => ({
  ...entry,
  api_key: entry.has_key ? "sk-…mẫu" : "",
  api_key_broken: false,
  active: model.entry_id === entry.id,
});

function changeEntry(ctx: Ctx): Reply {
  const found = entries.find((e) => e.id === ctx.params.entry_id);
  if (!found) return gatewayError(404, "not_found", "no such model in the list");
  const { api_key: key, ...fields } = bodyOf<Record<string, string | null>>(ctx);
  // A key not sent or sent empty is kept, null removes it, a value replaces it.
  const hasKey = key === undefined || key === "" ? found.has_key : key !== null;
  const next: EntryRow = { ...found, ...fields, has_key: hasKey };
  entries = entries.map((e) => (e.id === next.id ? next : e));
  if (model.entry_id === next.id) applyEntry(next);
  return { body: entryShown(next) };
}

function applyEntry(entry: EntryRow): void {
  model = {
    ...model,
    provider: entry.provider,
    model: entry.model,
    base_url: entry.base_url,
    reasoning: entry.reasoning,
    dialect: entry.dialect,
    window_tokens: entry.window_tokens ?? MODEL_FROM_PROFILE.window_tokens,
    api_key: entry.has_key ? "sk-…mẫu" : "",
    sources: { ...model.sources, api_key: entry.has_key ? "db" : "unset" },
    stored: true,
    entry_id: entry.id,
  };
}

type PluginShown = {
  name: string;
  version: string;
  description: string;
  origin: string;
  enabled: boolean;
  error: string | null;
  tools: string[];
  channels: string[];
  jobs: string[];
  settings: {
    key: string;
    type: "string" | "number" | "integer" | "boolean";
    title: string;
    description: string;
    required: boolean;
    sensitive: boolean;
    default: unknown;
    value: unknown;
    source: "admin" | "profile" | "default" | null;
  }[];
  secrets_unreadable: boolean;
};

const pluginList: PluginShown[] = [
  {
    name: "web",
    version: "0.1.0",
    description: "Bảng điều khiển và đăng nhập của dịch vụ agent.",
    origin: "bundled",
    enabled: true,
    error: null,
    tools: [],
    channels: [],
    jobs: [],
    settings: [],
    secrets_unreadable: false,
  },
  {
    name: "knowledge",
    version: "0.1.0",
    description:
      "Kho tri thức: các tài liệu agent tra cứu. Thêm, duyệt nguồn, dạy tên dịch vụ, thử tìm.",
    origin: "bundled",
    enabled: true,
    error: null,
    tools: [],
    channels: [],
    jobs: [],
    settings: [],
    secrets_unreadable: false,
  },
];

function pluginNamed(ctx: Ctx): PluginShown | undefined {
  return pluginList.find((p) => p.name === ctx.params.name);
}

/** `PATCH .../settings`: the values given replace the stored ones (`null` goes back to the default). */
function saveSettings(ctx: Ctx): Reply {
  const plugin = pluginNamed(ctx);
  if (!plugin) return { status: 404, body: { detail: "Không có plugin này." } };
  const given = bodyOf<{ settings?: Record<string, unknown> }>(ctx).settings ?? {};
  plugin.settings = plugin.settings.map((setting) =>
    setting.key in given
      ? {
          ...setting,
          value: given[setting.key] ?? setting.default,
          source: given[setting.key] === null ? "default" : "admin",
        }
      : setting,
  );
  return { body: plugin };
}

function switchPlugin(ctx: Ctx, enabled: boolean): Reply {
  const plugin = pluginNamed(ctx);
  if (!plugin) return { status: 404, body: { detail: "Không có plugin này." } };
  plugin.enabled = enabled;
  return { body: plugin };
}

// Fictional activity of the agent: two chats on the Zalo channel and one over HTTP, their turns and a fortnight of usage.
type MockMessage = { role: string; text: string; tools: string[]; at: string };
type MockSession = {
  session_id: string;
  channel: string;
  user_id: string;
  created_at: string;
  updated_at: string;
  summary: string | null;
  messages: MockMessage[];
};

let sessions: MockSession[] = [
  {
    session_id: "cnb:zalo-support-mau:u-mau-1001:0",
    channel: "zalo-support-mau",
    user_id: "u-mau-1001",
    created_at: isoFromNow(-3 * HOUR),
    updated_at: isoFromNow(-20 * MIN),
    summary: null,
    messages: [
      {
        role: "user",
        text: "Cho mình hỏi bảng giá gói triển khai CNB Agent?",
        tools: [],
        at: isoFromNow(-3 * HOUR),
      },
      {
        role: "assistant",
        text: "Dạ, bên em có gói triển khai CNB Agent từ 1.500.000đ/tháng. Anh/chị muốn em đặt lịch tư vấn cấu hình không ạ?",
        tools: ["kb_search"],
        at: isoFromNow(-3 * HOUR + MIN),
      },
    ],
  },
  {
    session_id: "cnb:zalo-support-mau:u-mau-1002:0",
    channel: "zalo-support-mau",
    user_id: "u-mau-1002",
    created_at: isoFromNow(-2 * DAY),
    updated_at: isoFromNow(-26 * HOUR),
    summary: "Khách hỏi về lịch hỗ trợ kỹ thuật sau khi kích hoạt hệ thống; đã hẹn thứ Sáu.",
    messages: [
      {
        role: "user",
        text: "Mai mình đặt lịch hỗ trợ kỹ thuật được không?",
        tools: [],
        at: isoFromNow(-26 * HOUR),
      },
    ],
  },
  {
    session_id: "cnb:http:u-mau-03:0",
    channel: "http",
    user_id: "u-mau-03",
    created_at: isoFromNow(-5 * HOUR),
    updated_at: isoFromNow(-5 * HOUR),
    summary: null,
    messages: [],
  },
];

const TURN_IDS = [
  "00000000-0000-4000-8a00-000000000001",
  "00000000-0000-4000-8a00-000000000002",
  "00000000-0000-4000-8a00-000000000003",
];

const turns = [
  {
    turn_id: TURN_IDS[0],
    session_id: "cnb:zalo-support-mau:u-mau-1001:0",
    channel: "zalo-support-mau",
    user_id: "u-mau-1001",
    model: "deepseek-v4-pro",
    started_at: isoFromNow(-3 * HOUR),
    duration_ms: 4200,
    stop: "completed",
    steps: 2,
    error_kind: null as string | null,
    input_tokens: 1820,
    output_tokens: 96,
  },
  {
    turn_id: TURN_IDS[1],
    session_id: "cnb:zalo-support-mau:u-mau-1002:0",
    channel: "zalo-support-mau",
    user_id: "u-mau-1002",
    model: "deepseek-v4-pro",
    started_at: isoFromNow(-26 * HOUR),
    duration_ms: 1500,
    stop: "completed",
    steps: 1,
    error_kind: null as string | null,
    input_tokens: 940,
    output_tokens: 40,
  },
  {
    turn_id: TURN_IDS[2],
    session_id: "cnb:http:u-mau-03:0",
    channel: "http",
    user_id: "u-mau-03",
    model: "deepseek-v4-pro",
    started_at: isoFromNow(-5 * HOUR),
    duration_ms: 800,
    stop: "error",
    steps: 1,
    error_kind: "auth" as string | null,
    input_tokens: 0,
    output_tokens: 0,
  },
];

const turnEvents = [
  {
    kind: "model_call",
    step: 1,
    name: "",
    duration_ms: 2100,
    is_error: false,
    detail: { stop: "tool_use" },
  },
  {
    kind: "tool_call",
    step: 1,
    name: "kb_search",
    duration_ms: 350,
    is_error: false,
    detail: { size: 812 },
  },
  {
    kind: "model_call",
    step: 2,
    name: "",
    duration_ms: 1700,
    is_error: false,
    detail: { stop: "end" },
  },
];

const PAGE = 30;

function pageOf<T>(items: T[], ctx: Ctx): { items: T[]; has_more: boolean } {
  const start = numberOr(ctx.query.get("page"), 0) * PAGE;
  return { items: items.slice(start, start + PAGE), has_more: items.length > start + PAGE };
}

function sessionRow(session: MockSession) {
  const { messages, summary, ...row } = session;
  const sessionTurns = turns.filter((turn) => turn.session_id === session.session_id);
  return {
    ...row,
    message_count: messages.length,
    compacted: summary !== null,
    turns: sessionTurns.length,
    input_tokens: sessionTurns.reduce((sum, turn) => sum + turn.input_tokens, 0),
    output_tokens: sessionTurns.reduce((sum, turn) => sum + turn.output_tokens, 0),
  };
}

function usageDays(days: number) {
  return Array.from({ length: days }, (_, index) => {
    const back = days - 1 - index;
    const turnsThatDay = back === 0 ? 2 : (index * 5) % 9;
    return {
      day: new Date(Date.now() - back * DAY).toISOString().slice(0, 10),
      turns: turnsThatDay,
      failed: back === 0 ? 1 : 0,
      input_tokens: turnsThatDay * 900,
      output_tokens: turnsThatDay * 60,
    };
  });
}

type MockQuickConnectMode = "zalo_only" | "chat_and_zalo" | "chat_only";

type MockQuickConnectGroup = {
  thread_id: string;
  account_id: string;
  name: string;
  description: string;
  report_enabled: boolean;
  running: boolean;
};

type MockQuickConnectTicket = {
  id: string;
  name: string;
  mode: MockQuickConnectMode;
  all_report_groups: boolean;
  allowed_group_ids: string[];
  allow_tag_all: boolean;
  created_at: string;
  expires_at: string;
  channel_ttl_hours: number;
  rate_per_minute: number;
  daily_quota: number;
};

type MockQuickConnectChannel = {
  id: string;
  name: string;
  key_preview: string;
  mode: MockQuickConnectMode;
  all_report_groups: boolean;
  allowed_group_ids: string[];
  allow_tag_all: boolean;
  rate_per_minute: number;
  daily_quota: number;
  daily_sends: number;
  total_sends: number;
  created_at: string;
  expires_at: string | null;
  revoked_at: string | null;
  last_used_at: string | null;
  last_ip: string | null;
  /** Read is always allowed; write/send are opt-in per key (new keys start read-only). */
  allow_write: boolean;
  allow_send: boolean;
};

type MockQuickConnectEvent = {
  id: string;
  at: string;
  kind: string;
  channel_id: string | null;
  label: string;
  ip: string | null;
  detail: string;
};

let quickConnectPaused = false;

const quickConnectGroups: MockQuickConnectGroup[] = [
  {
    thread_id: "g-mau-01",
    account_id: "zalo-support-mau",
    name: "Nhóm Báo cáo Điều hành (mẫu)",
    description: "Nhận báo cáo doanh thu và tổng hợp cuối ngày",
    report_enabled: true,
    running: true,
  },
  {
    thread_id: "g-mau-02",
    account_id: "zalo-support-mau",
    name: "Nhóm Kế toán & Thu chi (mẫu)",
    description: "Thông báo đối soát hóa đơn và công nợ",
    report_enabled: true,
    running: true,
  },
  {
    thread_id: "g-mau-03",
    account_id: "zalo-support-mau",
    name: "Nhóm CSKH Lễ tân (mẫu)",
    description: "Trao đổi lịch hẹn và hỗ trợ khách hàng",
    report_enabled: false,
    running: true,
  },
];

let quickConnectTickets: MockQuickConnectTicket[] = [];

let quickConnectChannels: MockQuickConnectChannel[] = [
  {
    id: "ch-mau-01",
    name: "Bot công ty (mẫu)",
    key_preview: "cnb_ch_9f2a…7e1c",
    mode: "chat_and_zalo",
    all_report_groups: false,
    allowed_group_ids: ["g-mau-01"],
    allow_tag_all: false,
    rate_per_minute: 10,
    daily_quota: 100,
    daily_sends: 7,
    total_sends: 142,
    created_at: isoFromNow(-5 * DAY),
    expires_at: isoFromNow(25 * DAY),
    revoked_at: null,
    last_used_at: isoFromNow(-18 * MIN),
    last_ip: "10.0.0.24",
    allow_write: false,
    allow_send: true,
  },
];

let quickConnectEvents: MockQuickConnectEvent[] = [
  {
    id: "ev-mau-01",
    at: isoFromNow(-18 * MIN),
    kind: "zalo_send_ok",
    channel_id: "ch-mau-01",
    label: "Bot công ty (mẫu)",
    ip: "10.0.0.24",
    detail: "Đã gửi báo cáo tới nhóm g-mau-01.",
  },
  {
    id: "ev-mau-02",
    at: isoFromNow(-2 * HOUR),
    kind: "zalo_send_denied",
    channel_id: "ch-mau-01",
    label: "Bot công ty (mẫu)",
    ip: "10.0.0.24",
    detail: "Từ chối gửi vào nhóm g-mau-03 (ngoài phạm vi cho phép).",
  },
];

function mockQrSvg(label: string): string {
  const safe = label.replace(/[<>&"']/g, "");
  return [
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120" width="120" height="120">',
    '<rect width="120" height="120" fill="#ffffff"/>',
    '<rect x="10" y="10" width="30" height="30" fill="#083a6e"/>',
    '<rect x="16" y="16" width="18" height="18" fill="#ffffff"/>',
    '<rect x="20" y="20" width="10" height="10" fill="#083a6e"/>',
    '<rect x="80" y="10" width="30" height="30" fill="#083a6e"/>',
    '<rect x="86" y="16" width="18" height="18" fill="#ffffff"/>',
    '<rect x="90" y="20" width="10" height="10" fill="#083a6e"/>',
    '<rect x="10" y="80" width="30" height="30" fill="#083a6e"/>',
    '<rect x="16" y="86" width="18" height="18" fill="#ffffff"/>',
    '<rect x="20" y="90" width="10" height="10" fill="#083a6e"/>',
    '<rect x="52" y="52" width="16" height="16" fill="#0b4f94"/>',
    `<title>QR ${safe}</title>`,
    "</svg>",
  ].join("");
}

function pushQuickConnectEvent(event: Omit<MockQuickConnectEvent, "id" | "at">): void {
  quickConnectEvents = [
    { id: `ev-${randomUUID().slice(0, 8)}`, at: isoFromNow(0), ...event },
    ...quickConnectEvents,
  ].slice(0, 50);
}

function registerQuickConnect(r: Router): void {
  r.get("/v1/plugins/web/quick-connect/state", null, (): Reply => ({
    body: {
      paused: quickConnectPaused,
      zalo_online: quickConnectGroups.some((g) => g.running),
      zalo_error: null,
      groups: quickConnectGroups,
      tickets: quickConnectTickets,
      channels: quickConnectChannels,
      events: quickConnectEvents,
    },
  }));
  r.get("/v1/plugins/web/quick-connect/groups", null, (): Reply => ({
    body: {
      groups: quickConnectGroups,
      zalo_online: quickConnectGroups.some((g) => g.running),
      zalo_error: null,
    },
  }));
  r.post("/v1/plugins/web/quick-connect/tickets", null, (ctx): Reply => {
    const input = bodyOf<{
      name?: string;
      mode?: MockQuickConnectMode;
      all_report_groups?: boolean;
      allowed_group_ids?: string[];
      allow_tag_all?: boolean;
      channel_ttl_hours?: number;
      daily_quota?: number;
      rate_per_minute?: number;
      ticket_ttl_seconds?: number;
      base_url?: string;
    }>(ctx);
    const name = (input.name ?? "").trim();
    if (!name) return { status: 422, body: { detail: "Tên kênh không được để trống." } };
    const ttlSeconds = Math.max(60, input.ticket_ttl_seconds ?? 300);
    const id = `tk-${randomUUID().slice(0, 8)}`;
    const code = `cnb_pair_${randomUUID().replaceAll("-", "").slice(0, 16)}`;
    const baseUrl = (input.base_url ?? "http://127.0.0.1:3000").replace(/\/+$/, "");
    const ticket: MockQuickConnectTicket = {
      id,
      name,
      mode: input.mode ?? "zalo_only",
      all_report_groups: Boolean(input.all_report_groups),
      allowed_group_ids: Array.isArray(input.allowed_group_ids) ? input.allowed_group_ids : [],
      allow_tag_all: Boolean(input.allow_tag_all),
      created_at: isoFromNow(0),
      expires_at: isoFromNow(ttlSeconds * 1000),
      channel_ttl_hours: input.channel_ttl_hours ?? 720,
      rate_per_minute: input.rate_per_minute ?? 10,
      daily_quota: input.daily_quota ?? 100,
    };
    quickConnectTickets = [ticket, ...quickConnectTickets];
    pushQuickConnectEvent({
      kind: "ticket_created",
      channel_id: null,
      label: name,
      ip: "127.0.0.1",
      detail: `Tạo vé ghép nối 1 lần (${ticket.mode}).`,
    });
    return {
      status: 201,
      body: {
        ...ticket,
        code,
        pair_uri: `${baseUrl}/connect/v1/pair/claim?code=${code}`,
        qr_svg: mockQrSvg(code),
      },
    };
  });
  r.delete("/v1/plugins/web/quick-connect/tickets/{ticket_id}", null, (ctx): Reply => {
    const found = quickConnectTickets.find((t) => t.id === ctx.params.ticket_id);
    if (!found) return { status: 404, body: { detail: "Không tìm thấy vé ghép nối." } };
    quickConnectTickets = quickConnectTickets.filter((t) => t.id !== found.id);
    pushQuickConnectEvent({
      kind: "ticket_cancelled",
      channel_id: null,
      label: found.name,
      ip: "127.0.0.1",
      detail: "Quản trị viên đã hủy vé ghép nối.",
    });
    return { status: 204 };
  });
  r.post("/v1/plugins/web/quick-connect/channels/{channel_id}/revoke", null, (ctx): Reply => {
    const found = quickConnectChannels.find((c) => c.id === ctx.params.channel_id);
    if (!found) return { status: 404, body: { detail: "Không tìm thấy kênh." } };
    const updated: MockQuickConnectChannel = { ...found, revoked_at: isoFromNow(0) };
    quickConnectChannels = quickConnectChannels.map((c) => (c.id === found.id ? updated : c));
    pushQuickConnectEvent({
      kind: "channel_revoked",
      channel_id: found.id,
      label: found.name,
      ip: "127.0.0.1",
      detail: "Đã thu hồi khóa kênh.",
    });
    return { body: updated };
  });
  // Mirrors `handle_qc_set_channel_kinds`: 404 unknown key, 410 revoked key, 422 bad body, else `{ channel }`.
  r.post("/v1/plugins/web/quick-connect/channels/{channel_id}/kinds", null, (ctx): Reply => {
    const found = quickConnectChannels.find((c) => c.id === ctx.params.channel_id);
    if (!found) return { status: 404, body: { detail: "Không tìm thấy kênh Quick Connect" } };
    if (found.revoked_at) {
      return { status: 410, body: { detail: "Kênh Quick Connect đã bị thu hồi" } };
    }
    const input = bodyOf<{ allow_write?: unknown; allow_send?: unknown }>(ctx);
    if (typeof input.allow_write !== "boolean" || typeof input.allow_send !== "boolean") {
      return { status: 422, body: { detail: "Dữ liệu không hợp lệ" } };
    }
    const updated: MockQuickConnectChannel = {
      ...found,
      allow_write: input.allow_write,
      allow_send: input.allow_send,
    };
    quickConnectChannels = quickConnectChannels.map((c) => (c.id === found.id ? updated : c));
    const onOff = (b: boolean) => (b ? "on" : "off");
    pushQuickConnectEvent({
      kind: "channel_kinds_changed",
      channel_id: found.id,
      label: found.name,
      ip: null,
      detail: `write=${onOff(updated.allow_write)} send=${onOff(updated.allow_send)}`,
    });
    return { body: { channel: updated } };
  });
  r.delete("/v1/plugins/web/quick-connect/channels/{channel_id}", null, (ctx): Reply => {
    const found = quickConnectChannels.find((c) => c.id === ctx.params.channel_id);
    if (!found) return { status: 404, body: { detail: "Không tìm thấy kênh." } };
    quickConnectChannels = quickConnectChannels.filter((c) => c.id !== found.id);
    pushQuickConnectEvent({
      kind: "channel_deleted",
      channel_id: found.id,
      label: found.name,
      ip: "127.0.0.1",
      detail: "Đã xóa bản ghi kênh.",
    });
    return { status: 204 };
  });
  r.post("/v1/plugins/web/quick-connect/pause", null, (ctx): Reply => {
    const { paused } = bodyOf<{ paused?: boolean }>(ctx);
    quickConnectPaused = Boolean(paused);
    pushQuickConnectEvent({
      kind: quickConnectPaused ? "pause_enabled" : "pause_disabled",
      channel_id: null,
      label: "Hệ thống",
      ip: "127.0.0.1",
      detail: quickConnectPaused
        ? "Đã tạm dừng toàn bộ kênh ngoài."
        : "Đã mở lại toàn bộ kênh ngoài.",
    });
    return { body: { paused: quickConnectPaused } };
  });
}

export function buildAgentRouter(): Router {
  const r = new Router();
  r.get("/v1/admin/sessions", null, (ctx): Reply => {
    const channel = ctx.query.get("channel") ?? "";
    const q = (ctx.query.get("q") ?? "").toLowerCase();
    const found = sessions
      .filter((s) => channel === "" || s.channel === channel)
      .filter((s) => q === "" || `${s.user_id} ${s.session_id}`.toLowerCase().includes(q))
      .map(sessionRow);
    return { body: pageOf(found, ctx) };
  });
  r.get("/v1/admin/sessions/{session_id}", null, (ctx): Reply => {
    const found = sessions.find((s) => s.session_id === ctx.params.session_id);
    if (!found) return gatewayError(404, "not_found", "no such session");
    return { body: { ...sessionRow(found), summary: found.summary, messages: found.messages } };
  });
  r.delete("/v1/admin/sessions/{session_id}", null, (ctx): Reply => {
    if (!sessions.some((s) => s.session_id === ctx.params.session_id)) {
      return gatewayError(404, "not_found", "no such session");
    }
    sessions = sessions.filter((s) => s.session_id !== ctx.params.session_id);
    return { body: { deleted: ctx.params.session_id } };
  });
  r.post("/v1/admin/sessions/delete", null, (ctx): Reply => {
    const ids = bodyOf<{ session_ids?: string[] }>(ctx).session_ids ?? [];
    if (ids.length === 0 || ids.length > 100) {
      return gatewayError(422, "invalid_request", "session_ids must hold 1 to 100 ids");
    }
    const before = sessions.length;
    sessions = sessions.filter((s) => !ids.includes(s.session_id));
    return { body: { deleted: before - sessions.length } };
  });
  r.get("/v1/admin/traces", null, (ctx): Reply => {
    const channel = ctx.query.get("channel") ?? "";
    const session = ctx.query.get("session_id") ?? "";
    const errorsOnly = ctx.query.get("errors_only") === "true";
    const found = turns
      .filter((t) => channel === "" || t.channel === channel)
      .filter((t) => session === "" || t.session_id === session)
      .filter((t) => !errorsOnly || t.stop !== "completed");
    return { body: pageOf(found, ctx) };
  });
  r.get("/v1/admin/traces/{turn_id}", null, (ctx): Reply => {
    const found = turns.find((t) => t.turn_id === ctx.params.turn_id);
    if (!found) return gatewayError(404, "not_found", "no such turn");
    return {
      body: {
        ...found,
        compactions: 0,
        cache_read_tokens: 640,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
        events: found.stop === "completed" ? turnEvents : [],
      },
    };
  });
  r.get("/v1/admin/usage", null, (ctx): Reply => {
    const days = Math.max(1, Math.min(numberOr(ctx.query.get("days"), 14), 90));
    const list = usageDays(days);
    const allTime = list.reduce(
      (sum, day) => ({
        turns: sum.turns + day.turns,
        failed: sum.failed + day.failed,
        input_tokens: sum.input_tokens + day.input_tokens,
        output_tokens: sum.output_tokens + day.output_tokens,
      }),
      { turns: 120, failed: 4, input_tokens: 108000, output_tokens: 7200 },
    );
    return {
      body: {
        today: new Date().toISOString().slice(0, 10),
        days: list,
        all_time: allTime,
      },
    };
  });
  r.get("/v1/admin/channels", null, (): Reply => ({
    body: { channels: [{ name: "zalo-support-mau", running: true, error: null }] },
  }));
  r.get("/v1/admin/jobs", null, (): Reply => ({
    body: {
      jobs: [
        { name: "zalo:accounts", running: true, error: null },
        { name: "zalo:bridge", running: true, error: null },
        { name: "zalo:friend_auto_accept", running: false, error: "Bridge chưa sẵn sàng" },
      ],
    },
  }));
  r.get("/v1/admin/model", null, (): Reply => ({ body: model }));
  r.patch("/v1/admin/model", null, (ctx): Reply => ({
    body: patchModel(bodyOf<Record<string, string | null>>(ctx)),
  }));
  r.delete("/v1/admin/model", null, (): Reply => {
    model = structuredClone(MODEL_FROM_PROFILE);
    return { body: model };
  });
  r.get("/v1/admin/model/entries", null, (): Reply => ({
    body: { entries: entries.map(entryShown) },
  }));
  r.post("/v1/admin/model/entries", null, (ctx): Reply => {
    const body = bodyOf<Partial<EntryFields> & { api_key?: string }>(ctx);
    const row: EntryRow = {
      id: randomUUID().replaceAll("-", ""),
      label: body.label ?? "",
      provider: body.provider ?? "openai-compatible",
      model: body.model ?? "",
      base_url: body.base_url ?? null,
      reasoning: body.reasoning ?? null,
      dialect: body.dialect ?? null,
      window_tokens: body.window_tokens ?? null,
      has_key: Boolean(body.api_key),
    };
    entries = [...entries, row];
    return { status: 201, body: entryShown(row) };
  });
  r.patch("/v1/admin/model/entries/{entry_id}", null, (ctx): Reply => changeEntry(ctx));
  r.delete("/v1/admin/model/entries/{entry_id}", null, (ctx): Reply => {
    const found = entries.find((e) => e.id === ctx.params.entry_id);
    if (!found) return gatewayError(404, "not_found", "no such model in the list");
    entries = entries.filter((e) => e !== found);
    if (model.entry_id === found.id) model = { ...model, entry_id: null };
    return { body: { deleted: found.id } };
  });
  r.post("/v1/admin/model/entries/{entry_id}/use", null, (ctx): Reply => {
    const found = entries.find((e) => e.id === ctx.params.entry_id);
    if (!found) return gatewayError(404, "not_found", "no such model in the list");
    applyEntry(found);
    return { body: model };
  });
  r.post("/v1/admin/model/entries/{entry_id}/test", null, (ctx): Reply => {
    const found = entries.find((e) => e.id === ctx.params.entry_id);
    if (!found) return gatewayError(404, "not_found", "no such model in the list");
    return found.has_key
      ? { body: { ok: true, model: found.model, latency_ms: 380 } }
      : { status: 502, body: { ok: false, model: found.model, error_kind: "config" } };
  });
  r.post("/v1/admin/model/list", null, (): Reply => ({
    body: { ok: true, models: ["deepseek-v4-flash", "deepseek-v4-pro"] },
  }));
  r.post("/v1/admin/model/test", null, (): Reply => ({
    body: { ok: true, model: model.model, latency_ms: 420 },
  }));
  r.get("/v1/admin/plugins", null, (): Reply => ({ body: { plugins: pluginList, broken: {} } }));
  r.post("/v1/admin/plugins/{name}/enable", null, (ctx): Reply => switchPlugin(ctx, true));
  r.post("/v1/admin/plugins/{name}/disable", null, (ctx): Reply => switchPlugin(ctx, false));
  r.patch("/v1/admin/plugins/{name}/settings", null, (ctx): Reply => saveSettings(ctx));
  r.get("/v1/admin/ui", null, (): Reply => ({
    body: {
      home: "/ui/web/index.html",
      plugins: UI_PLUGINS.map((name) => ({
        name,
        script: `/ui/${name}/client.js`,
        styles: [],
      })),
    },
  }));
  r.get("/ui/{plugin}/client.js", null, (ctx): Reply => {
    const plugin = UI_PLUGINS.find((name) => name === ctx.params.plugin);
    const file = plugin && `${PLUGINS_DIR}${plugin}/ui/dist/client.js`;
    if (!file || !existsSync(file)) {
      return {
        status: 404,
        body: {
          detail: "the browser files are not built (bun run build in the plugin's ui folder)",
        },
      };
    }
    return {
      raw: readFileSync(file),
      headers: { "content-type": "text/javascript; charset=utf-8", "cache-control": "no-cache" },
    };
  });
  registerAgentSettings(r);
  registerAgentCases(r);
  registerKnowledge(r);
  registerQuickConnect(r);
  return r;
}

/** One request to the fake agent, or to the fake Zalo connector (`/connectors/zalo/...`): the bearer token first. */
export async function answerAgent(
  routers: { agent: Router; zalo: Router },
  req: IncomingMessage,
  res: ServerResponse,
  url: URL,
): Promise<Reply> {
  const open = answerWebHooks(req.method ?? "GET", url.pathname);
  if (open) return open;
  if (!tokenValid(req.headers.authorization)) {
    return gatewayError(401, "unauthorized", "Thiếu hoặc sai mã truy cập agent.");
  }
  const web = answerWebAdmin(req.method ?? "GET", url.pathname);
  if (web) return web;
  const toZalo = url.pathname.startsWith(`${ZALO_BASE}/`);
  const router = toZalo ? routers.zalo : routers.agent;
  const path = toZalo ? url.pathname.slice(ZALO_BASE.length) : url.pathname;
  const found = router.match(req.method ?? "GET", path);
  if (!found) return gatewayError(404, "not_found", "Không có đường dẫn này ở agent.");
  const raw = await readBody(req);
  const isJson = (req.headers["content-type"] ?? "").includes("application/json");
  return found.route.handler({
    req,
    res,
    params: found.params,
    query: url.searchParams,
    session: null,
    body: isJson ? parseJson(raw) : {},
    raw,
  });
}
