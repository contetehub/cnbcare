/** Pure helpers of the skills pages: labels, the checks a file must pass, scopes, the list filter. */
import type { AutonomyMode, Item, Kind, MemoryAccess, PersonaMode, Status } from "./types";

export type Tone = "neutral" | "info" | "success" | "warning" | "danger";

export const KINDS: readonly { id: Kind; label: string }[] = [
  { id: "skill", label: "Kỹ năng" },
  { id: "rules", label: "Quy tắc" },
  { id: "persona", label: "Giọng điệu" },
];

export const KIND_LABEL: Record<Kind, string> = { skill: "Kỹ năng", rules: "Quy tắc", persona: "Giọng điệu" };

export const STATUSES: readonly { id: Status; label: string }[] = [
  { id: "active", label: "Đang dùng" },
  { id: "draft", label: "Nháp" },
  { id: "archived", label: "Đã cất" },
];

export const STATUS_LABEL: Record<Status, string> = { active: "Đang dùng", draft: "Nháp", archived: "Đã cất" };
export const STATUS_TONE: Record<Status, Tone> = { active: "success", draft: "warning", archived: "neutral" };
export const ORIGIN_LABEL = { admin: "Quản trị", plugin: "Plugin", agent: "Trợ lý soạn" } as const;

export const ROLE_OPTIONS = [
  { value: "stranger", label: "Người lạ" },
  { value: "customer", label: "Khách hàng" },
  { value: "partner", label: "Đối tác" },
  { value: "staff", label: "Nhân sự" },
  { value: "friend", label: "Bạn bè" },
  { value: "family", label: "Người thân" },
] as const;

export function roleLabel(role: string): string {
  return ROLE_OPTIONS.find((item) => item.value === role)?.label ?? role;
}

export const AUTONOMY_LABEL: Record<AutonomyMode, string> = {
  inherit: "Kế thừa từ nhóm",
  auto: "Tự động trả lời",
  draft_sensitive: "Nháp khi nhạy cảm",
  draft_all: "Luôn tạo nháp chờ duyệt",
};

export const MEMORY_ACCESS_LABEL: Record<MemoryAccess, string> = {
  inherit: "Kế thừa từ nhóm",
  full: "Đầy đủ (trí nhớ + tri thức)",
  kb_only: "Chỉ tri thức (KB)",
  social_only: "Chỉ xã giao",
  none: "Không dùng trí nhớ",
};

export const PERSONA_MODE_LABEL: Record<PersonaMode, string> = {
  auto: "Tự học từ lịch sử",
  manual: "Thủ công",
  default: "Theo mặc định nhóm",
  off: "Tắt bản thể riêng",
};

export const NAME_PATTERN = /^[a-z0-9][a-z0-9._-]{0,63}$/;
export const MAX_DESCRIPTION = 300;
const MAX_SKILL = 20_000;
const MAX_TEXT = 6_000;

export function bodyLimit(kind: Kind): number {
  return kind === "skill" ? MAX_SKILL : MAX_TEXT;
}

export interface Writing {
  kind: Kind;
  name: string;
  description: string;
  body: string;
}

/** What stops an item from being stored, in the order a person would fix it; the server checks the same and more. */
export function problems(item: Writing): string[] {
  const found: string[] = [];
  if (!NAME_PATTERN.test(item.name)) {
    found.push("Tên gồm 1 đến 64 ký tự a-z, 0-9, dấu chấm, gạch dưới hoặc gạch ngang, bắt đầu bằng chữ hoặc số.");
  }
  const description = item.description.trim();
  if (!description || description.includes("\n")) found.push("Mô tả là một dòng, không để trống.");
  if (description.length > MAX_DESCRIPTION) found.push(`Mô tả dài tối đa ${MAX_DESCRIPTION} ký tự.`);
  if (!item.body.trim()) found.push("Nội dung đang trống.");
  if (item.body.length > bodyLimit(item.kind)) {
    found.push(`Nội dung dài tối đa ${bodyLimit(item.kind)} ký tự.`);
  }
  return found;
}

export const AGENT_SCOPE = "agent";
const SCOPE_WORD: Record<string, string> = {
  plugin: "Plugin",
  channel: "Kênh",
  group_role: "Nhóm",
  peer: "Người/Nhóm",
};

export function scopeOf(kind: "plugin" | "channel" | "group_role" | "peer", key: string): string {
  return `${kind}:${key.trim()}`;
}

export function scopeLabel(scope: string): string {
  if (scope === AGENT_SCOPE) return "Cả agent";
  const [kind = "", ...rest] = scope.split(":");
  const key = rest.join(":");
  const display = kind === "group_role" ? roleLabel(key) : key;
  return `${SCOPE_WORD[kind] ?? kind} ${display}`;
}

const NAMED_SCOPE_PATTERN = /^(plugin|channel|group_role):[a-z0-9][a-z0-9_-]{0,63}$/;
const PEER_KEY_PATTERN = /^[A-Za-z0-9._:@/-]{1,160}$/;

/** A scope the server accepts: agent, plugin, channel, group_role or peer. */
export function validScope(scope: string): boolean {
  if (scope === AGENT_SCOPE) return true;
  if (NAMED_SCOPE_PATTERN.test(scope)) return true;
  if (scope.startsWith("peer:")) {
    const key = scope.slice(5);
    return PEER_KEY_PATTERN.test(key) && !key.startsWith("/") && !key.endsWith("/");
  }
  return false;
}

export function scopesSummary(scopes: readonly string[]): string {
  return scopes.length === 0 ? "Cả agent" : scopes.map(scopeLabel).join(", ");
}

export const RANK_LABEL = [
  "0 · Cả agent",
  "1 · Plugin",
  "2 · Kênh",
  "3 · Nhóm quan hệ",
  "4 · Cá nhân / Hội thoại",
] as const;

export function rankLabel(rank: number): string {
  return RANK_LABEL[rank] ?? String(rank);
}

/** Lower case without diacritics, so "tu van" finds "tư vấn". */
export function fold(text: string): string {
  return text
    .normalize("NFD")
    .replace(/\p{Mn}/gu, "")
    .replace(/đ/g, "d")
    .replace(/Đ/g, "D")
    .toLowerCase();
}

export function filterItems(items: readonly Item[], q: string, kind: Kind | "", status: Status | ""): Item[] {
  const needle = fold(q.trim());
  return items.filter(
    (item) =>
      (kind === "" || item.kind === kind) &&
      (status === "" || item.status === status) &&
      (needle === "" || fold(`${item.name} ${item.description}`).includes(needle)),
  );
}

export function formatTime(iso: string | null): string {
  return iso ? new Date(iso).toLocaleString("vi-VN") : "";
}
