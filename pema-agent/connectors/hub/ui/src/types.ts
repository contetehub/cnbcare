/** What the connector's admin routes (`/v1/plugins/<pancake|tiktok>`) and the agent's channel routes take and give. */

export type Plugin = "pancake" | "tiktok";

export interface Account {
  /** `a-z0-9_-`, at most 52 characters: the agent's channel is `<plugin>-<id>`, its owner channel `ops-<plugin>-<id>`. */
  id: string;
  /** The page's id on the platform, any characters. */
  page_id: string;
  label: string;
  /** The CRM's key of the channel, `facebook:fb-sandbox-pema`. Never an agent channel name: those take no colon. */
  channel: string;
  /** Made by the connector itself (the sandbox): it has no token and cannot be deleted. */
  builtin: boolean;
  enabled: boolean;
  running: boolean;
  has_credentials: boolean;
  warning: string | null;
}

/** Sent once and never given back: an account only says `has_credentials`. */
export interface Credentials {
  access_token: string;
  /** TikTok only. */
  refresh_token?: string;
}

export interface NewAccount extends Credentials {
  page_id: string;
  label: string;
}

export interface SandboxMessage {
  user_id: string;
  user_name: string;
  text: string;
}

export type OutboxStatus = "pending" | "sent" | "failed";

export interface OutboxItem {
  id: string;
  account_id: string;
  conversation_id: string;
  user_name: string | null;
  text: string;
  status: OutboxStatus;
  attempts: number;
  last_error: string | null;
  created_at: string;
  /** When a waiting message is tried again; null when it is next in line. */
  next_attempt_at: string | null;
  sent_at: string | null;
}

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
  /** Empty when the channel takes no role. */
  options: { role: string; title: string; mode: ChannelMode }[];
  /** Null when no role writes first: there is nothing to switch. */
  proactive_title: string | null;
  /** How many people may give orders on the channel. */
  owners: number;
}

export type Choice = Pick<Assignment, "role" | "proactive">;

/** One person who may give orders in a private chat (`/v1/plugins/connectors/ops-owners`, the agent's route). */
export interface OpsOwner {
  channel: string;
  user_id: string;
  label: string;
}
