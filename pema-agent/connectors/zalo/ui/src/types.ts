/** What the connector's admin routes (`/v1/plugins/zalo`) take and give; mirrors `zalo-domain` / `zalo-server` models. */

export type ChannelKind = "zalo_bot" | "zalo_personal" | "zalo_oa";
export type AllowlistMode = "all" | "list";

export interface Account {
  id: string;
  label: string;
  channel: ChannelKind;
  enabled: boolean;
  /** The people answered in a one-to-one chat. */
  allowlist: { mode: AllowlistMode; user_ids: string[] };
  /** The groups answered in; independent of `allowlist` (anyone in an allowed group may ask). */
  group_allowlist: { mode: AllowlistMode; group_ids: string[] };
  group_require_mention: boolean;
  respond_to_groups: boolean;
  /** The groups whose messages are kept; a group not here is not. */
  listen_group_ids: string[];
  auto_react_enabled: boolean;
  auto_react_icon: string;
  typing_indicator_enabled: boolean;
  disabled_tools: string[];
  auto_accept_friends: boolean;
  auto_accept_friend_delay_minutes: number;
  running: boolean;
  has_credentials: boolean;
  warning: string | null;
}

export type AccountUpdate = Partial<Omit<Account, "id" | "channel" | "running" | "has_credentials" | "warning">>;

/** What a channel does with a message, from its role: answer customers, obey the listed people only, or stay silent. */
export type ChannelMode = "customers" | "owners_only" | "silent";

/** The role given to one channel (`/v1/plugins/connectors/assignments/:channel`, the agent's route). */
export interface Assignment {
  channel: string;
  registered: boolean;
  role: string | null;
  proactive: boolean;
  mode: ChannelMode;
  /** Why the role cannot work, in the words the person reads. */
  problem: string | null;
  /** Empty when the channel takes no role (a bot, an OA). */
  options: { role: string; title: string; mode: ChannelMode }[];
  /** Null when no role writes first: there is nothing to switch. */
  proactive_title: string | null;
  /** How many people may give orders on the channel. */
  owners: number;
}

export interface OaKeys {
  app_id: string;
  app_secret: string;
  oa_secret_key: string;
  refresh_token: string;
}

export interface ReactionIcon {
  key: string;
  emoji: string;
  label: string;
}

export type QrState = "idle" | "waiting_scan" | "scanned" | "success" | "expired" | "error";

export interface QrStatus {
  state: QrState;
  qr_png_base64: string | null;
  detail: string | null;
}

export interface Bridge {
  installed: boolean;
  /** Ready in the connector's image: nothing to install or remove. */
  bundled: boolean;
  installing: boolean;
  version: string | null;
  running: boolean;
  error: string | null;
  log: string[];
}

export interface Contact {
  account_id: string;
  user_id: string;
  display_name: string;
  first_seen: string;
  last_seen: string;
  message_count: number;
}

export interface Group {
  account_id: string;
  thread_id: string;
  name: string;
  description?: string;
  report_enabled?: boolean;
}

export interface GroupMetaUpdate {
  description?: string;
  report_enabled?: boolean;
}

export interface FriendRequest {
  from_uid: string;
  message: string;
  sender_name: string | null;
  avatar_url: string | null;
  received_at: string;
}

export interface Friend {
  user_id: string;
  display_name: string;
  avatar_url: string | null;
}

/** An item of the skills plugin (a skill, a set of rules or a persona), as far as one account's page needs it. */
export interface SkillItem {
  id: string;
  kind: "skill" | "rules" | "persona";
  name: string;
  description: string;
  status: "draft" | "active" | "archived";
  /** `agent`, `plugin:<name>` or `channel:<name>`; none means the whole agent. */
  scopes: string[];
}

/** What a question on one channel carries: the items that apply (rank 0 agent, 1 plugin, 2 channel) and their text. */
export interface SkillEffective {
  items: { id: string; kind: SkillItem["kind"]; name: string; rank: number; scopes: string[] }[];
  text: string | null;
}

export interface MediaItem {
  id: string;
  account_id: string;
  thread_id: string;
  is_group: boolean;
  sender_id: string;
  sender_name: string;
  message_id: string;
  filename: string;
  mime_type: string;
  size_bytes: number;
  sha256: string;
  kind: "image" | "file" | "video" | "audio" | string;
  created_at: string;
}

export interface MediaContent extends MediaItem {
  data_base64: string;
}

export interface MediaStats {
  total_items: number;
  unique_files: number;
  total_bytes: number;
}

export type ZcaActionCategory =
  | "messaging"
  | "reminders_notes_polls"
  | "friends_contacts"
  | "groups"
  | "conversations_labels"
  | "business_autoreply"
  | "profile_settings"
  | "stickers";

export type ZcaActionKind = "read" | "write" | "send";

export interface ZcaActionSpec {
  action: string;
  category: ZcaActionCategory;
  kind: ZcaActionKind;
  summary: string;
  args_hint: string;
  sample_args: unknown[];
}

export interface ZcaRunningAccount {
  account_id: string;
  channel: string;
  label: string;
  own_id: string;
}

export interface ZcaActionCatalogResponse {
  ok: boolean;
  total: number;
  categories: ZcaActionCategory[];
  actions: ZcaActionSpec[];
  running_accounts: ZcaRunningAccount[];
}

export interface ZcaActionRunResponse {
  ok: boolean;
  account_id: string;
  channel: string;
  action: string;
  category: ZcaActionCategory | null;
  kind: ZcaActionKind | null;
  data: unknown;
}

export interface ZcaRealtimeEvent {
  seq?: number;
  kind: string;
  ts_ms: number;
  thread_id?: string;
  is_group?: boolean;
  sender_id?: string;
  data?: unknown;
}

export interface ZcaEventsResponse {
  ok: boolean;
  account_id: string;
  channel: string;
  total: number;
  events: ZcaRealtimeEvent[];
}
