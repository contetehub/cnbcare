/** The connector's admin routes: the host's `api` puts `/connectors/zalo` in front and signs them with the session. */
import { agentApi, api } from "./sdk";
import type {
  Account,
  AccountUpdate,
  Assignment,
  Bridge,
  ChannelKind,
  Contact,
  Friend,
  FriendRequest,
  Group,
  GroupMetaUpdate,
  MediaContent,
  MediaItem,
  MediaStats,
  OaKeys,
  QrStatus,
  ReactionIcon,
  SkillEffective,
  SkillItem,
  ZcaActionCatalogResponse,
  ZcaActionRunResponse,
  ZcaEventsResponse,
} from "./types";

const BASE = "/v1/plugins/zalo";
const id = encodeURIComponent;

function query(params: Record<string, string | number | undefined>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== "") search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : "";
}

export const zalo = {
  accounts: () => api.get<Account[]>(`${BASE}/accounts`),
  create: (body: { id: string; label: string; channel: ChannelKind }) =>
    api.post<Account>(`${BASE}/accounts`, body),
  update: (account: string, body: AccountUpdate) => api.patch<Account>(`${BASE}/accounts/${id(account)}`, body),
  remove: (account: string) => api.del<void>(`${BASE}/accounts/${id(account)}`),
  setBotToken: (account: string, token: string) =>
    api.put<Account>(`${BASE}/accounts/${id(account)}/bot-token`, { token }),
  setOaKeys: (account: string, keys: OaKeys) => api.put<Account>(`${BASE}/accounts/${id(account)}/oa-keys`, keys),
  reactionIcons: () => api.get<ReactionIcon[]>(`${BASE}/accounts/reaction-icons`),
  startLogin: (account: string) => api.post<QrStatus>(`${BASE}/accounts/${id(account)}/login`),
  loginStatus: (account: string) => api.get<QrStatus>(`${BASE}/accounts/${id(account)}/login/status`),
  bridge: () => api.get<Bridge>(`${BASE}/bridge`),
  friendRequests: (account: string) => api.get<FriendRequest[]>(`${BASE}/friends/${id(account)}/requests`),
  friends: (account: string) => api.get<Friend[]>(`${BASE}/friends/${id(account)}/list`),
  decide: (account: string, uid: string, accept: boolean) =>
    api.post<void>(`${BASE}/friends/${id(account)}/${accept ? "accept" : "reject"}`, { uid }),
  contacts: (params: { account_id?: string; q?: string; limit: number; offset: number }) =>
    api.get<Contact[]>(`${BASE}/contacts${query(params)}`),
  /** Display names of these people on one account: `{ <zalo id>: <name> }`, only the known ones. */
  names: (account: string, ids: readonly string[]) =>
    api.get<Record<string, string>>(`${BASE}/contacts/names${query({ account_id: account, ids: ids.join(",") })}`),
  deleteContact: (account: string, user: string) => api.del<void>(`${BASE}/contacts/${id(account)}/${id(user)}`),
  groups: (account?: string) => api.get<Group[]>(`${BASE}/groups${query({ account_id: account })}`),
  syncGroups: (account?: string) => api.post<Group[]>(`${BASE}/groups/sync${query({ account_id: account })}`),
  updateGroup: (account: string, threadId: string, body: GroupMetaUpdate) =>
    api.patch<Group>(`${BASE}/groups/${id(account)}/${id(threadId)}`, body),
  mediaStats: () => api.get<MediaStats>(`${BASE}/media/stats`),
  media: (params: { account_id?: string; thread_id?: string; q?: string; limit: number; offset: number }) =>
    api.get<MediaItem[]>(`${BASE}/media${query(params)}`),
  mediaContent: (mediaId: string) => api.get<MediaContent>(`${BASE}/media/${id(mediaId)}/content`),
  deleteMedia: (mediaId: string) => api.del<void>(`${BASE}/media/${id(mediaId)}`),
  actionCatalog: () => api.get<ZcaActionCatalogResponse>(`${BASE}/actions/catalog`),
  runAction: (account: string, body: { action: string; args?: unknown[]; proactive?: boolean }) =>
    api.post<ZcaActionRunResponse>(`${BASE}/accounts/${id(account)}/actions`, body),
  events: (params: { account_id?: string; kind?: string; limit?: number }) =>
    api.get<ZcaEventsResponse>(`${BASE}/events${query(params)}`),
};

const SKILLS = "/v1/plugins/skills";

/** The skills plugin's routes, as far as one account needs them: its items, what a question on it carries, the scopes.
 * They are the agent's, not the connector's, so they go through the host's `agentApi`; when they fail the pages hide
 * what depends on them (`skillsPluginOn`, `agentTools`). */
export const skills = {
  items: () => agentApi.get<{ items: SkillItem[] }>(`${SKILLS}/items`),
  effective: (channel: string) => agentApi.get<SkillEffective>(`${SKILLS}/effective${query({ channel })}`),
  setScopes: (item: string, scopes: string[], reason: string) =>
    agentApi.patch<{ item: SkillItem }>(`${SKILLS}/items/${id(item)}`, { scopes, reason }),
};

/** The role of one account's channel (`zalo-<account id>`); the agent keeps it, so it goes through `agentApi`. */
export const assignments = {
  get: (channel: string) => agentApi.get<Assignment>(`/v1/plugins/connectors/assignments/${id(channel)}`),
  save: (channel: string, body: { role: string | null; proactive: boolean }) =>
    agentApi.put<Assignment>(`/v1/plugins/connectors/assignments/${id(channel)}`, body),
};

/** Whether the skills plugin is on; without it an account has no skills tab. */
export async function skillsPluginOn(): Promise<boolean> {
  const listing = await agentApi.get<{ plugins: { name: string; enabled: boolean }[] }>("/v1/admin/plugins");
  return listing.plugins.some((plugin) => plugin.name === "skills" && plugin.enabled);
}

/** The tools of the enabled plugins, which an account may switch off. */
export async function agentTools(): Promise<string[]> {
  const listing = await agentApi.get<{ plugins: { enabled: boolean; tools: string[] }[] }>("/v1/admin/plugins");
  const names = listing.plugins.filter((p) => p.enabled).flatMap((p) => p.tools);
  return [...new Set(names)].sort();
}

export function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : "Có lỗi, thử lại sau";
}
