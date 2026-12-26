/** The connector's admin routes and the agent's channel routes, for the one plugin this run of the script serves. */
import { QueryClient } from "@tanstack/react-query";
import { createContext, useContext } from "react";

import { agentApi, api } from "./sdk";
import type {
  Account,
  Assignment,
  Choice,
  Credentials,
  NewAccount,
  OpsOwner,
  OutboxItem,
  OutboxStatus,
  Plugin,
  SandboxMessage,
} from "./types";

const AGENT = "/v1/plugins/connectors";
const id = encodeURIComponent;

function query(params: Record<string, string | number | undefined>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== "") search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : "";
}

/** Called once per run of the script, so Pancake and TikTok share neither `api` nor cache. */
export function createHub(plugin: Plugin) {
  const base = `/v1/plugins/${plugin}`;
  return {
    plugin,
    queries: new QueryClient({
      defaultOptions: {
        queries: { retry: false, refetchOnWindowFocus: false, networkMode: "always" },
        mutations: { networkMode: "always" },
      },
    }),
    keys: {
      all: [plugin] as const,
      accounts: [plugin, "accounts"] as const,
      outbox: [plugin, "outbox"] as const,
      owners: [plugin, "owners"] as const,
      role: (channel: string) => [plugin, "role", channel] as const,
    },
    /** The agent's channel of an account: a connector may only own `<its name>` and `<its name>-...`. */
    channelOf: (account: string) => `${plugin}-${account}`,

    accounts: () => api.get<Account[]>(`${base}/accounts`),
    create: (body: NewAccount) => api.post<Account>(`${base}/accounts`, body),
    update: (account: string, body: { label?: string; enabled?: boolean }) =>
      api.patch<Account>(`${base}/accounts/${id(account)}`, body),
    setToken: (account: string, body: Credentials) => api.put<Account>(`${base}/accounts/${id(account)}/token`, body),
    remove: (account: string) => api.del<void>(`${base}/accounts/${id(account)}`),
    /** Display names of these people on one account: `{ <user id>: <name> }`, only the known ones. */
    names: (account: string, ids: readonly string[]) =>
      api.get<Record<string, string>>(`${base}/contacts/names${query({ account_id: account, ids: ids.join(",") })}`),
    outbox: (params: { account_id?: string; status?: OutboxStatus; limit: number; offset: number }) =>
      api.get<OutboxItem[]>(`${base}/outbox${query(params)}`),
    /** Pancake only: a customer's message to the sandbox page, taken in like a real one. */
    sandboxMessage: (body: SandboxMessage) => api.post<{ message_id: string }>(`${base}/sandbox/inbound`, body),

    role: (channel: string) => agentApi.get<Assignment>(`${AGENT}/assignments/${id(channel)}`),
    saveRole: (channel: string, body: Choice) => agentApi.put<Assignment>(`${AGENT}/assignments/${id(channel)}`, body),
    owners: async () => (await agentApi.get<{ owners: OpsOwner[] }>(`${AGENT}/ops-owners`)).owners,
    /** Replaces the list of every channel, other connectors' too. */
    saveOwners: async (owners: OpsOwner[]) =>
      (await agentApi.put<{ owners: OpsOwner[] }>(`${AGENT}/ops-owners`, { owners })).owners,
  };
}

export type Hub = ReturnType<typeof createHub>;

export const HubContext = createContext<Hub | null>(null);

export function useHub(): Hub {
  const hub = useContext(HubContext);
  if (!hub) throw new Error("useHub outside HubContext");
  return hub;
}

export function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : "Có lỗi, thử lại sau";
}
