/** The plugin's admin routes, signed by the dashboard's session. */
import { api } from "./sdk";
import type {
  ChatReply,
  Choices,
  ContactPersona,
  ContactPersonaPatch,
  Effective,
  Item,
  ItemBody,
  ItemList,
  ItemPatch,
  Kind,
  PersonaDraft,
  RolePolicy,
  Saved,
  Status,
  Version,
} from "./types";

const BASE = "/v1/plugins/skills";
const id = encodeURIComponent;

function query(params: Record<string, string | undefined>): string {
  const search = new URLSearchParams();
  Object.entries(params)
    .filter(([, value]) => value !== undefined && value !== "")
    .forEach(([key, value]) => search.set(key, String(value)));
  const text = search.toString();
  return text ? `?${text}` : "";
}

export const skills = {
  items: (params: { kind?: Kind; item_status?: Status } = {}) =>
    api.get<ItemList>(`${BASE}/items${query({ ...params })}`),
  item: (item: string) => api.get<Item>(`${BASE}/items/${id(item)}`),
  create: (body: ItemBody) => api.post<Saved>(`${BASE}/items`, body),
  update: (item: string, body: ItemPatch) => api.patch<Saved>(`${BASE}/items/${id(item)}`, body),
  versions: (item: string) => api.get<{ versions: Version[] }>(`${BASE}/items/${id(item)}/versions`),
  restore: (item: string, version: number) =>
    api.post<Saved>(`${BASE}/items/${id(item)}/restore`, { version }),
  /** One turn of the chat with the agent's model that writes drafts for staff. */
  chat: (conversationId: string, text: string, known: Choices) =>
    api.post<ChatReply>(`${BASE}/author/chat`, {
      conversation_id: conversationId,
      text,
      channels: known.channels,
      plugins: known.plugins,
    }),
  effective: (
    params:
      | string
      | { channel?: string; group_role?: string; user_id?: string; conversation_id?: string } = {},
  ) => {
    const q = typeof params === "string" ? { channel: params } : params;
    return api.get<Effective>(`${BASE}/effective${query({ ...q })}`);
  },
  personas: (params: { channel?: string; group_role?: string; q?: string } = {}) =>
    api.get<{ total: number; personas: ContactPersona[] }>(`${BASE}/personas${query({ ...params })}`),
  savePersona: (channel: string, peerId: string, body: ContactPersonaPatch) =>
    api.put<{ persona: ContactPersona }>(`${BASE}/personas/${id(channel)}/${id(peerId)}`, body),
  deletePersona: (channel: string, peerId: string) =>
    api.del<{ deleted: boolean }>(`${BASE}/personas/${id(channel)}/${id(peerId)}`),
  clonePersona: (body: { channel?: string; peer_id?: string; force?: boolean } = {}) =>
    api.post<{ cloned?: number; persona?: ContactPersona | null }>(`${BASE}/personas/clone`, body),
  policies: () => api.get<{ policies: RolePolicy[] }>(`${BASE}/policies`),
  savePolicy: (groupRole: string, body: Partial<RolePolicy>) =>
    api.put<{ policy: RolePolicy }>(`${BASE}/policies/${id(groupRole)}`, body),
  drafts: (status: "pending" | "approved" | "dismissed" | "" = "pending") =>
    api.get<{ total: number; drafts: PersonaDraft[] }>(`${BASE}/drafts${query({ status })}`),
  approveDraft: (draftId: string, text?: string) =>
    api.post<{ draft: PersonaDraft }>(
      `${BASE}/drafts/${id(draftId)}/approve`,
      text === undefined ? {} : { text },
    ),
  dismissDraft: (draftId: string) =>
    api.post<{ draft: PersonaDraft }>(`${BASE}/drafts/${id(draftId)}/dismiss`, {}),
};

/** The chat channels the agent runs and the plugins that are on, for choosing where an item applies. */
export async function choices(): Promise<Choices> {
  const [channels, plugins] = await Promise.all([
    api.get<{ channels: { name: string }[] }>("/v1/admin/channels").catch(() => ({ channels: [] })),
    api.get<{ plugins: { name: string; enabled: boolean }[] }>("/v1/admin/plugins").catch(() => ({ plugins: [] })),
  ]);
  return {
    channels: channels.channels.map((channel) => channel.name),
    plugins: plugins.plugins.filter((plugin) => plugin.enabled).map((plugin) => plugin.name),
  };
}

export function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : "Có lỗi, thử lại sau";
}
