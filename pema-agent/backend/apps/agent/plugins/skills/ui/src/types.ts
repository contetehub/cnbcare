/** What the plugin's admin routes send and take (`/v1/plugins/skills`). */
export type Kind = "skill" | "rules" | "persona";
export type Status = "draft" | "active" | "archived";
export type Origin = "admin" | "plugin" | "agent";

export interface Item {
  id: string;
  kind: Kind;
  name: string;
  description: string;
  body: string;
  status: Status;
  origin: Origin;
  /** `agent`, `plugin:<name>`, `channel:<name>`, `group_role:<role>`, hoặc `peer:<id>`; none means the whole agent. */
  scopes: string[];
  meta: Record<string, unknown>;
  usage: Record<string, unknown>;
  version: number;
  updated_by: string;
  created_at: string | null;
  updated_at: string | null;
}

export interface ItemList {
  items: Item[];
  total: number;
}

export interface ItemBody {
  kind: Kind;
  name: string;
  description: string;
  body: string;
  status: Status;
  scopes: string[];
}

export interface ItemPatch {
  name?: string;
  description?: string;
  body?: string;
  status?: Status;
  scopes?: string[];
  reason?: string;
}

export interface Saved {
  item: Item;
  warnings: string[];
}

export interface Version {
  version: number;
  snapshot: Pick<Item, "name" | "description" | "body" | "status" | "scopes">;
  changed_by: string;
  reason: string;
  created_at: string;
}

export type PersonaMode = "auto" | "manual" | "default" | "off";
export type AutonomyMode = "inherit" | "auto" | "draft_sensitive" | "draft_all";
export type MemoryAccess = "inherit" | "full" | "kb_only" | "social_only" | "none";

export interface ContactPersona {
  channel: string;
  peer_id: string;
  user_id: string;
  is_group: boolean;
  display_name: string;
  group_role: string;
  role_locked: boolean;
  persona_mode: PersonaMode;
  self_pronoun: string;
  peer_pronoun: string;
  persona_summary: string;
  autonomy: AutonomyMode;
  memory_access: MemoryAccess;
  own_msg_count: number;
  inbound_msg_count: number;
  last_cloned_own_count: number;
  dirty: boolean;
  last_own_at: string | null;
  last_inbound_at: string | null;
  updated_at: string | null;
}

export interface ContactPersonaPatch {
  user_id?: string;
  is_group?: boolean;
  display_name?: string;
  group_role?: string;
  role_locked?: boolean;
  persona_mode?: PersonaMode;
  self_pronoun?: string;
  peer_pronoun?: string;
  persona_summary?: string;
  autonomy?: AutonomyMode;
  memory_access?: MemoryAccess;
}

export interface RolePolicy {
  group_role: string;
  label: string;
  default_persona: string;
  memory_access: Exclude<MemoryAccess, "inherit">;
  allow_agent_memory: boolean;
  allow_user_memory: boolean;
  allow_kb: boolean;
  kb_doc_prefixes: string[];
  allow_scenarios: boolean;
  autonomy: Exclude<AutonomyMode, "inherit">;
  sensitive_keywords: string[];
  updated_at: string | null;
}

export interface PersonaDraft {
  id: string;
  ingress_id: number | null;
  channel: string;
  conversation_id: string;
  user_id: string;
  sender_name: string;
  group_role: string;
  inbound_text: string;
  draft_reply: string;
  reason: string;
  status: "pending" | "approved" | "dismissed";
  created_at: string;
  resolved_at: string | null;
}

export interface Effective {
  channel: string | null;
  plugin: string | null;
  group_role?: string | null;
  peer_id?: string | null;
  policy?: {
    group_role: string;
    allow_agent_memory: boolean;
    allow_user_memory: boolean;
    allow_kb: boolean;
    kb_doc_prefixes: string[];
    allow_scenarios: boolean;
    autonomy: string;
  } | null;
  contact_persona?: ContactPersona | null;
  items: { id: string; kind: Kind; name: string; rank: number; scopes: string[] }[];
  text: string | null;
}

/** One turn of the chat that helps write items: the answer, and the items it saved or changed. */
export interface ChatReply {
  reply: string;
  stop: string;
  items: { item: Item; before_version: number | null }[];
}

/** What the dashboard knows of the agent: the chat channels it runs and the plugins that are on. */
export interface Choices {
  channels: string[];
  plugins: string[];
}
