// Client API and wire types for Quick Connect (`/v1/plugins/web/quick-connect/*`, proxied via `/agent/...`).
import { agentApi } from "@/lib/agent/api";

export const QUICK_CONNECT_BASE = "/v1/plugins/web/quick-connect";

export type QuickConnectMode = "zalo_only" | "chat_and_zalo" | "chat_only";

export interface QuickConnectGroup {
  thread_id: string;
  account_id: string;
  name: string;
  description: string;
  report_enabled: boolean;
  running: boolean;
}

export interface QuickConnectTicketSummary {
  id: string;
  name: string;
  mode: QuickConnectMode;
  all_report_groups: boolean;
  allowed_group_ids: string[];
  allow_tag_all: boolean;
  created_at: string;
  expires_at: string;
  channel_ttl_hours: number;
  rate_per_minute: number;
  daily_quota: number;
}

export interface CreatedQuickConnectTicket extends QuickConnectTicketSummary {
  code: string;
  pair_uri: string;
  qr_svg: string;
}

export interface QuickConnectChannel {
  id: string;
  name: string;
  key_preview: string;
  mode: QuickConnectMode;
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
  /** Read is always allowed; write/send are opt-in per key. Missing in old data → false. */
  allow_write: boolean;
  allow_send: boolean;
}

export interface QuickConnectEvent {
  id: string;
  at: string;
  kind: string;
  channel_id: string | null;
  label: string;
  ip: string | null;
  detail: string;
}

export interface QuickConnectState {
  paused: boolean;
  zalo_online: boolean;
  zalo_error: string | null;
  groups: QuickConnectGroup[];
  tickets: QuickConnectTicketSummary[];
  channels: QuickConnectChannel[];
  events: QuickConnectEvent[];
}

export interface QuickConnectGroupsResult {
  groups: QuickConnectGroup[];
  zalo_online: boolean;
  zalo_error: string | null;
}

export interface CreateQuickConnectTicketInput {
  name: string;
  mode: QuickConnectMode;
  all_report_groups: boolean;
  allowed_group_ids: string[];
  allow_tag_all: boolean;
  channel_ttl_hours: number;
  daily_quota: number;
  rate_per_minute?: number;
  ticket_ttl_seconds: number;
  base_url: string;
}

export interface QuickConnectPauseResult {
  paused: boolean;
}

export const QUICK_CONNECT_MODE_OPTIONS: readonly {
  value: QuickConnectMode;
  label: string;
  description: string;
}[] = [
  {
    value: "zalo_only",
    label: "Chỉ gửi báo cáo Zalo",
    description: "Kênh ngoài chỉ được gửi tin nhắn vào các nhóm Zalo cho phép.",
  },
  {
    value: "chat_and_zalo",
    label: "Hỏi đáp AI + Gửi báo cáo Zalo",
    description: "Cho phép hỏi đáp CNB Agent và gửi báo cáo vào nhóm Zalo đã chọn.",
  },
  {
    value: "chat_only",
    label: "Chỉ hỏi đáp AI (không chạm Zalo)",
    description: "Chỉ gọi API hỏi đáp AI; mọi thao tác gửi Zalo bị chặn tuyệt đối.",
  },
];

export const QUICK_CONNECT_MODE_LABELS: Record<QuickConnectMode, string> = {
  zalo_only: "Chỉ gửi báo cáo Zalo",
  chat_and_zalo: "Hỏi đáp AI + Gửi báo cáo Zalo",
  chat_only: "Chỉ hỏi đáp AI (không chạm Zalo)",
};

export const QUICK_CONNECT_TTL_OPTIONS: readonly { value: number; label: string }[] = [
  { value: 24, label: "24 giờ" },
  { value: 168, label: "7 ngày" },
  { value: 720, label: "30 ngày" },
  { value: 0, label: "Tới khi thu hồi" },
];

export const QUICK_CONNECT_EVENT_LABELS: Record<string, string> = {
  ticket_created: "Tạo vé ghép nối",
  ticket_claimed: "Ghép nối thành công",
  ticket_cancelled: "Hủy vé",
  ticket_expired: "Vé hết hạn",
  ticket_reuse_blocked: "Chặn dùng lại vé",
  channel_revoked: "Thu hồi kênh",
  channel_deleted: "Xóa kênh",
  zalo_send_ok: "Gửi Zalo thành công",
  zalo_send_denied: "Chặn gửi Zalo",
  chat_ok: "Gọi AI thành công",
  chat_denied: "Chặn gọi AI",
  pause_enabled: "Bật tạm dừng khẩn cấp",
  pause_disabled: "Mở lại kênh ngoài",
  zalo_call: "Gọi hàm Zalo",
  zalo_call_denied: "Từ chối gọi hàm Zalo",
  zalo_call_failed: "Gọi hàm Zalo lỗi",
  channel_kinds_changed: "Đổi quyền khóa",
};

/** Events highlighted as high-visibility security alerts in the audit log. */
export function isSecurityAlertEvent(kind: string): boolean {
  return (
    kind === "ticket_reuse_blocked" || kind === "zalo_send_denied" || kind === "zalo_call_denied"
  );
}

/** Build an inline SVG data URI directly from backend-generated `qr_svg` without external QR services. */
export function qrSvgDataUri(qrSvg: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(qrSvg)}`;
}

type RawStateResponse = {
  paused?: unknown;
  zalo_online?: unknown;
  zalo_connected?: unknown;
  zalo_error?: unknown;
  groups?: unknown;
  tickets?: unknown;
  channels?: unknown;
  events?: unknown;
};

type RawGroupsResponse =
  | QuickConnectGroup[]
  | {
      groups?: unknown;
      zalo_online?: unknown;
      zalo_connected?: unknown;
      zalo_error?: unknown;
    };

// Old stored keys lack the kind fields: treat anything but `true` as off (read-only).
function normalizeChannel(channel: QuickConnectChannel): QuickConnectChannel {
  return {
    ...channel,
    allow_write: channel.allow_write === true,
    allow_send: channel.allow_send === true,
  };
}

function normalizeState(raw: RawStateResponse): QuickConnectState {
  const groups = Array.isArray(raw.groups) ? (raw.groups as QuickConnectGroup[]) : [];
  const tickets = Array.isArray(raw.tickets) ? (raw.tickets as QuickConnectTicketSummary[]) : [];
  const channels = Array.isArray(raw.channels)
    ? (raw.channels as QuickConnectChannel[]).map(normalizeChannel)
    : [];
  const events = Array.isArray(raw.events) ? (raw.events as QuickConnectEvent[]) : [];
  const zaloOnline =
    typeof raw.zalo_online === "boolean"
      ? raw.zalo_online
      : typeof raw.zalo_connected === "boolean"
        ? raw.zalo_connected
        : groups.some((group) => group.running);
  return {
    paused: Boolean(raw.paused),
    zalo_online: zaloOnline,
    zalo_error: typeof raw.zalo_error === "string" ? raw.zalo_error : null,
    groups,
    tickets,
    channels,
    events,
  };
}

function normalizeGroups(raw: RawGroupsResponse): QuickConnectGroupsResult {
  if (Array.isArray(raw)) {
    return {
      groups: raw,
      zalo_online: raw.some((group) => group.running),
      zalo_error: null,
    };
  }
  const groups = Array.isArray(raw.groups) ? (raw.groups as QuickConnectGroup[]) : [];
  const zaloOnline =
    typeof raw.zalo_online === "boolean"
      ? raw.zalo_online
      : typeof raw.zalo_connected === "boolean"
        ? raw.zalo_connected
        : groups.some((group) => group.running);
  return {
    groups,
    zalo_online: zaloOnline,
    zalo_error: typeof raw.zalo_error === "string" ? raw.zalo_error : null,
  };
}

export async function getQuickConnectState(refreshGroups = false): Promise<QuickConnectState> {
  const flag = refreshGroups ? "true" : "false";
  const raw = await agentApi.get<RawStateResponse>(
    `${QUICK_CONNECT_BASE}/state?refresh_groups=${flag}`,
  );
  return normalizeState(raw);
}

export async function refreshQuickConnectGroups(): Promise<QuickConnectGroupsResult> {
  const raw = await agentApi.get<RawGroupsResponse>(`${QUICK_CONNECT_BASE}/groups?refresh=true`);
  return normalizeGroups(raw);
}

export async function createQuickConnectTicket(
  input: CreateQuickConnectTicketInput,
): Promise<CreatedQuickConnectTicket> {
  return agentApi.post<CreatedQuickConnectTicket>(`${QUICK_CONNECT_BASE}/tickets`, input);
}

export async function cancelQuickConnectTicket(ticketId: string): Promise<void> {
  await agentApi.del<void>(`${QUICK_CONNECT_BASE}/tickets/${encodeURIComponent(ticketId)}`);
}

export async function revokeQuickConnectChannel(channelId: string): Promise<void> {
  await agentApi.post<void>(
    `${QUICK_CONNECT_BASE}/channels/${encodeURIComponent(channelId)}/revoke`,
  );
}

export async function deleteQuickConnectChannel(channelId: string): Promise<void> {
  await agentApi.del<void>(`${QUICK_CONNECT_BASE}/channels/${encodeURIComponent(channelId)}`);
}

export async function setQuickConnectPause(paused: boolean): Promise<QuickConnectPauseResult> {
  return agentApi.post<QuickConnectPauseResult>(`${QUICK_CONNECT_BASE}/pause`, { paused });
}

export async function setQuickConnectChannelKinds(
  channelId: string,
  kinds: { allow_write: boolean; allow_send: boolean },
): Promise<QuickConnectChannel> {
  const res = await agentApi.post<{ channel: QuickConnectChannel }>(
    `${QUICK_CONNECT_BASE}/channels/${encodeURIComponent(channelId)}/kinds`,
    { allow_write: kinds.allow_write, allow_send: kinds.allow_send },
  );
  return normalizeChannel(res.channel);
}
