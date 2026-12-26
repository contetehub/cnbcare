/** Adds the hub's pages to the dashboard. The same script is loaded once per channel, from
 * `/connectors/pancake/ui/client.js` and `/connectors/tiktok/ui/client.js`: each run registers its own channel only,
 * because the `api` it was given reaches that connector alone. */
import { QueryClientProvider } from "@tanstack/react-query";
import type { ComponentType } from "react";

import { createHub, HubContext } from "./client";
import { AccountsPage } from "./pages/accounts";
import { OutboxPage } from "./pages/outbox";
import { type Contribution, sdk } from "./sdk";

// Only set while the script itself runs: never read it later, from a callback or a component.
const src = document.currentScript?.getAttribute("src") ?? "";
const hub = createHub(src.includes("/connectors/tiktok/") ? "tiktok" : "pancake");

const MAX_IDS = 60;

function page(Page: ComponentType): ComponentType {
  return function HubPage() {
    return (
      <HubContext.Provider value={hub}>
        <QueryClientProvider client={hub.queries}>
          <Page />
        </QueryClientProvider>
      </HubContext.Provider>
    );
  };
}

const pages = [
  { id: "accounts", title: "Tài khoản", component: page(AccountsPage) },
  { id: "outbox", title: "Hàng đợi gửi", component: page(OutboxPage) },
];

const personNames: Contribution["personNames"] = async (channel, userIds) => {
  const prefix = hub.channelOf("");
  if (!channel.startsWith(prefix) || userIds.length === 0) return {};
  return hub.names(channel.slice(prefix.length), userIds.slice(0, MAX_IDS));
};

if (hub.plugin === "tiktok") sdk.register("tiktok", { pages, personNames });
else sdk.register("pancake", { pages, personNames });
