/** What the plugin's admin routes send and take (`/v1/plugins/conversations`). */
export type Role = "customer" | "staff" | "agent";

export interface Conversation {
  id: string;
  channel: string;
  external_id: string;
  is_group: boolean;
  title: string;
  excluded: boolean;
  message_count: number;
  first_at: string;
  last_at: string;
  /** Agent replies in the conversation, and the tokens they took in and put out (0 before the first reply). */
  turns: number;
  input_tokens: number;
  output_tokens: number;
}

export interface ConversationList {
  conversations: Conversation[];
  total: number;
}

export interface Message {
  seq: number;
  message_id: string;
  sender_id: string;
  sender_name: string;
  role: Role;
  at: string;
  text: string;
  answered: boolean;
}

export interface Opened {
  conversation: Conversation;
  messages: Message[];
}

export interface Person {
  sender_id: string;
  name: string;
  messages: number;
  role: Role;
}

export interface ChannelSetting {
  enabled: boolean;
  /** Ids of the people of the channel who are staff. */
  staff: string[];
  /** Show the agent scenarios when it answers on this channel. */
  use_scenarios: boolean;
}

export type ScenarioScope = "channel" | "plugin" | "agent";

export interface ScenarioSettings {
  enabled: boolean;
  scope: ScenarioScope;
  results: number;
  min_similarity: number;
}

export interface Settings {
  channels: Record<string, ChannelSetting>;
  /** Messages older than this many days are deleted; 0 keeps them for ever. */
  retention_days: number;
  scenarios: ScenarioSettings;
}

export interface TranscriptLine {
  role: "customer" | "staff";
  text: string;
}

/** What a customer asked and how the staff reacted, with personal details hidden. */
export interface Scenario {
  id: string;
  channel: string;
  ask: string;
  transcript: TranscriptLine[];
  repeats: number;
  enabled: boolean;
  started_at: string;
  ended_at: string;
  updated_at: string;
}

export interface ScenarioList {
  scenarios: Scenario[];
  total: number;
}

export interface ScenarioHit extends Scenario {
  score: number;
  /** Found by meaning (vectors) or by shared words. */
  how: "meaning" | "words";
}

export interface ScenarioStatus {
  scenarios: number;
  without_vector: number;
  embedding_connected: boolean;
  embedding_error: string | null;
}
