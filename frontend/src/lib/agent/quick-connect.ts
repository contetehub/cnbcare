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

// ---------------------------------------------------------------------------------------------------------------
// Phanh gửi tin (`/quick-connect/send-guard/*`): sổ mọi lần gửi Zalo (Kết nối nhanh và agent), trần theo người
// nhận mỗi ngày (giờ Việt Nam), và nháp chờ chủ duyệt cho công cụ gửi của agent. Sổ không lưu nội dung tin.
// ---------------------------------------------------------------------------------------------------------------

export const SEND_GUARD_BASE = `${QUICK_CONNECT_BASE}/send-guard`;

export type SendGuardSource = "qc" | "agent";
export type SendGuardRecipientKind = "person" | "group" | "unknown";
export type SendGuardStatus = "sent" | "refused" | "failed" | "drafted";
export type SendGuardDraftStatus =
  | "pending"
  | "approving"
  | "sent"
  | "rejected"
  | "expired"
  | "failed";

/** Trần mỗi ngày nhận số nguyên trong khoảng này (máy chủ trả 422 nếu ngoài khoảng). */
export const SEND_GUARD_LIMIT_MIN = 1;
export const SEND_GUARD_LIMIT_MAX = 500;

export interface SendGuardSettings {
  per_person_daily: number;
  per_group_daily: number;
  agent_requires_approval: boolean;
}

export interface SendGuardLedgerEntry {
  id: string;
  at: string;
  source: SendGuardSource;
  /** Tên khóa Kết nối nhanh (nguồn `qc`); trống với agent. */
  source_name: string | null;
  account_id: string;
  action: string;
  recipient_id: string;
  recipient_kind: SendGuardRecipientKind;
  recipient_name: string | null;
  status: SendGuardStatus;
  reason: string | null;
  text_chars: number;
}

export interface SendGuardTotal {
  account_id: string;
  recipient_id: string;
  recipient_name: string | null;
  recipient_kind: SendGuardRecipientKind;
  sent: number;
  limit: number;
}

export interface SendGuardLedger {
  day: string;
  entries: SendGuardLedgerEntry[];
  totals: SendGuardTotal[];
  /** Số dòng không ghi được vì sổ của ngày đã đầy. */
  dropped: number;
}

export interface SendGuardDraft {
  id: string;
  created_at: string;
  expires_at: string;
  decided_at: string | null;
  session_id: string | null;
  source_name: string | null;
  account_id: string;
  action: string;
  recipient_id: string;
  recipient_kind: SendGuardRecipientKind;
  recipient_name: string | null;
  /** Chỉ còn khi nháp đang `pending`; nháp đã xử lý thì nội dung đã xóa khỏi kho. */
  text: string | null;
  text_chars: number;
  /** Số tệp đính kèm. */
  attachments: number;
  status: SendGuardDraftStatus;
  reason: string | null;
}

export interface SendGuardRejectResult {
  ok: boolean;
  draft: SendGuardDraft | null;
}

export interface SendGuardApproveResult {
  ok: boolean;
  draft: SendGuardDraft;
  result: unknown;
}

export const SEND_GUARD_SOURCE_LABELS: Record<SendGuardSource, string> = {
  qc: "Kết nối nhanh",
  agent: "Agent",
};

export const SEND_GUARD_KIND_LABELS: Record<SendGuardRecipientKind, string> = {
  person: "Người",
  group: "Nhóm",
  unknown: "Chưa rõ",
};

export const SEND_GUARD_STATUS_LABELS: Record<SendGuardStatus, string> = {
  sent: "Đã gửi",
  refused: "Bị chặn",
  failed: "Lỗi",
  drafted: "Thành nháp",
};

export const SEND_GUARD_DRAFT_STATUS_LABELS: Record<SendGuardDraftStatus, string> = {
  pending: "Chờ duyệt",
  approving: "Đang gửi",
  sent: "Đã gửi",
  rejected: "Đã hủy",
  expired: "Hết hạn",
  failed: "Gửi lỗi",
};

/** Hôm nay theo giờ Việt Nam, dạng `YYYY-MM-DD` (ngày của trần và của sổ). */
export function vietnamToday(now: Date = new Date()): string {
  return new Intl.DateTimeFormat("en-CA", {
    timeZone: "Asia/Ho_Chi_Minh",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(now);
}

function asString(value: unknown): string {
  return typeof value === "string" ? value : value === null || value === undefined ? "" : String(value);
}

function asOptString(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

function asNumber(value: unknown, fallback = 0): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function asKind(value: unknown): SendGuardRecipientKind {
  return value === "person" || value === "group" ? value : "unknown";
}

type Raw = Record<string, unknown>;

function normalizeLedgerEntry(raw: Raw): SendGuardLedgerEntry {
  const status = raw.status;
  return {
    id: asString(raw.id),
    at: asString(raw.at),
    source: raw.source === "qc" ? "qc" : "agent",
    source_name: asOptString(raw.source_name),
    account_id: asString(raw.account_id),
    action: asString(raw.action),
    recipient_id: asString(raw.recipient_id),
    recipient_kind: asKind(raw.recipient_kind),
    recipient_name: asOptString(raw.recipient_name),
    status:
      status === "sent" || status === "refused" || status === "failed" || status === "drafted"
        ? status
        : "failed",
    reason: asOptString(raw.reason),
    text_chars: asNumber(raw.text_chars),
  };
}

function normalizeTotal(raw: Raw): SendGuardTotal {
  return {
    account_id: asString(raw.account_id),
    recipient_id: asString(raw.recipient_id),
    recipient_name: asOptString(raw.recipient_name),
    recipient_kind: asKind(raw.recipient_kind),
    sent: asNumber(raw.sent),
    limit: asNumber(raw.limit),
  };
}

function normalizeDraft(raw: Raw): SendGuardDraft {
  const status = raw.status;
  const text = typeof raw.text === "string" ? raw.text : null;
  return {
    id: asString(raw.id),
    created_at: asString(raw.created_at),
    expires_at: asString(raw.expires_at),
    decided_at: asOptString(raw.decided_at),
    session_id: asOptString(raw.session_id),
    source_name: asOptString(raw.source_name),
    account_id: asString(raw.account_id),
    action: asString(raw.action),
    recipient_id: asString(raw.recipient_id),
    recipient_kind: asKind(raw.recipient_kind),
    recipient_name: asOptString(raw.recipient_name),
    text,
    text_chars: asNumber(raw.text_chars, text === null ? 0 : [...text].length),
    attachments: asNumber(raw.attachments),
    reason: asOptString(raw.reason),
    status:
      status === "pending" ||
      status === "approving" ||
      status === "sent" ||
      status === "rejected" ||
      status === "expired" ||
      status === "failed"
        ? status
        : "pending",
  };
}

function rawList(value: unknown): Raw[] {
  return Array.isArray(value)
    ? value.filter((item): item is Raw => typeof item === "object" && item !== null)
    : [];
}

function normalizeSettings(raw: Raw): SendGuardSettings {
  return {
    per_person_daily: asNumber(raw.per_person_daily, 5),
    per_group_daily: asNumber(raw.per_group_daily, 20),
    agent_requires_approval: raw.agent_requires_approval !== false,
  };
}

export async function getSendGuardSettings(): Promise<SendGuardSettings> {
  return normalizeSettings(await agentApi.get<Raw>(`${SEND_GUARD_BASE}/settings`));
}

export async function saveSendGuardSettings(input: SendGuardSettings): Promise<SendGuardSettings> {
  const raw = await agentApi.put<Raw>(`${SEND_GUARD_BASE}/settings`, {
    per_person_daily: input.per_person_daily,
    per_group_daily: input.per_group_daily,
    agent_requires_approval: input.agent_requires_approval,
  });
  return normalizeSettings(raw);
}

export async function getSendGuardLedger(day: string, limit = 200): Promise<SendGuardLedger> {
  const params = new URLSearchParams({ day, limit: String(limit) });
  const raw = await agentApi.get<Raw>(`${SEND_GUARD_BASE}/ledger?${params.toString()}`);
  return {
    day: typeof raw.day === "string" ? raw.day : day,
    entries: rawList(raw.entries).map(normalizeLedgerEntry),
    totals: rawList(raw.totals).map(normalizeTotal),
    dropped: asNumber(raw.dropped),
  };
}

/** Nháp theo trạng thái; không truyền `status` thì lấy mọi nháp còn trong kho (cả nháp đã xử lý gần đây). */
export async function listSendGuardDrafts(status?: SendGuardDraftStatus): Promise<SendGuardDraft[]> {
  const query = status ? `?status=${encodeURIComponent(status)}` : "";
  const raw = await agentApi.get<Raw>(`${SEND_GUARD_BASE}/drafts${query}`);
  return rawList(raw.drafts).map(normalizeDraft);
}

/** Gửi thật một nháp. Lỗi 409 (nháp không còn chờ) và 429 (vượt trần) ném `ApiError` kèm câu của máy chủ. */
export async function approveSendGuardDraft(draftId: string): Promise<SendGuardApproveResult> {
  const raw = await agentApi.post<Raw>(
    `${SEND_GUARD_BASE}/drafts/${encodeURIComponent(draftId)}/approve`,
  );
  const draft = typeof raw.draft === "object" && raw.draft !== null ? (raw.draft as Raw) : {};
  return { ok: raw.ok === true, draft: normalizeDraft(draft), result: raw.result };
}

export async function rejectSendGuardDraft(draftId: string): Promise<SendGuardRejectResult> {
  const raw = await agentApi.post<Raw>(
    `${SEND_GUARD_BASE}/drafts/${encodeURIComponent(draftId)}/reject`,
  );
  const draft = typeof raw.draft === "object" && raw.draft !== null ? normalizeDraft(raw.draft as Raw) : null;
  return { ok: raw.ok === true, draft };
}

/** Tên người nhận để hiện: tên nếu biết, không thì mã. */
export function recipientLabel(item: { recipient_id: string; recipient_name: string | null }): string {
  return item.recipient_name ?? item.recipient_id;
}
