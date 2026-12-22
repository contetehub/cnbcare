// Navigation of the agent dashboard: one group "Agent" with a flat list. Every page of the agent is an entry of its
// own, and so is every plugin that declares a `section` (knowledge store, connectors...); those entries come from the
// loaded plugins, so the list is built by `agentSections`.
//
// `needs` is "any of": an entry is SHOWN when the permission list of the signed-in account contains one of them
// (an agent login has them all). This is a convenience only; every request is authorized by the agent.
import type { ReactNode, SVGProps } from "react";

import type { Permission } from "@/lib/session/session-context";
import {
  IconCase,
  IconChat,
  IconConnectors,
  IconConversations,
  IconKnowledge,
  IconModel,
  IconOverview,
  IconPuzzle,
  IconQuickConnect,
  IconSendLog,
  IconSettings,
  IconSkills,
  IconToken,
  IconTools,
  IconTrace,
} from "@/ui/icons";

export type IconFn = (p: SVGProps<SVGSVGElement> & { size?: number }) => ReactNode;

export type NavItem = {
  to: string;
  label: string;
  icon: IconFn;
  needs: readonly Permission[];
  /** Shown in the bottom tab bar on phones (primary quick navigation). */
  tab?: boolean;
  /** Short label for the bottom tab bar. */
  tabLabel?: string;
  /** Old screen whose page is not built yet: shown in place, not clickable. */
  planned?: boolean;
  /** Other paths that belong to this entry. */
  aliases?: readonly string[];
  /** Active on every address under this path, whatever `to` is (an entry that opens one page of an area). */
  within?: string;
  /** Paths under `to` that belong to another entry: this one is not active there. */
  except?: readonly string[];
};

export type NavSection = { title: string; items: NavItem[] };

/** A plugin that declares a `section`: its entry opens `to` and is active everywhere under `within`. */
export type PluginNavEntry = { plugin: string; title: string; to: string; within: string };

const AGENT = ["admin.agents"] as const;
const AGENT_HREF = "/admin/agent";
const PLUGINS_HREF = `${AGENT_HREF}/plugins`;

const BEFORE_PLUGINS: readonly NavItem[] = [
  { to: `${AGENT_HREF}/overview`, label: "Tổng quan", icon: IconOverview, needs: AGENT },
  { to: `${AGENT_HREF}/chat`, label: "Chat thử", icon: IconChat, needs: AGENT },
  { to: `${AGENT_HREF}/sessions`, label: "Phiên chat", icon: IconChat, needs: AGENT },
  { to: `${AGENT_HREF}/traces`, label: "Trace", icon: IconTrace, needs: AGENT },
  { to: `${AGENT_HREF}/cases`, label: "Ca", icon: IconCase, needs: AGENT },
  { to: `${AGENT_HREF}/tokens`, label: "Token", icon: IconToken, needs: AGENT },
];

const AFTER_PLUGINS: readonly NavItem[] = [
  { to: `${AGENT_HREF}/connect`, label: "Kết nối nhanh", icon: IconQuickConnect, needs: AGENT },
  { to: `${AGENT_HREF}/send-log`, label: "Sổ gửi tin", icon: IconSendLog, needs: AGENT },
  { to: `${AGENT_HREF}/model`, label: "Model", icon: IconModel, needs: AGENT },
  { to: `${AGENT_HREF}/settings`, label: "Cài đặt", icon: IconSettings, needs: AGENT },
  { to: `${AGENT_HREF}/tools`, label: "Công cụ", icon: IconTools, needs: AGENT },
];

/** Icon of a plugin entry by the plugin's name; a plugin the dashboard does not know gets the puzzle. */
const PLUGIN_ICONS: Readonly<Record<string, IconFn>> = {
  connectors: IconConnectors,
  conversations: IconConversations,
  skills: IconSkills,
  knowledge: IconKnowledge,
};

/** The one group of the dashboard: the static pages with the plugins' entries between "Token" and "Kết nối nhanh". */
export function agentSections(plugins: readonly PluginNavEntry[]): NavSection[] {
  const fromPlugins: NavItem[] = plugins.map((p) => ({
    to: p.to,
    label: p.title,
    icon: PLUGIN_ICONS[p.plugin] ?? IconPuzzle,
    needs: AGENT,
    within: p.within,
  }));
  const pluginsList: NavItem = {
    to: PLUGINS_HREF,
    label: "Plugins",
    icon: IconPuzzle,
    needs: AGENT,
    except: plugins.map((p) => p.within),
  };
  return [
    {
      title: "Agent",
      items: [...BEFORE_PLUGINS, ...fromPlugins, ...AFTER_PLUGINS, pluginsList],
    },
  ];
}

/** Sections filtered by the permissions the BE granted; empty sections disappear. */
export function visibleSections(
  sections: readonly NavSection[],
  can: (needs: readonly Permission[]) => boolean,
): NavSection[] {
  return sections
    .map((s) => ({ ...s, items: s.items.filter((i) => can(i.needs)) }))
    .filter((s) => s.items.length > 0);
}

/** First screen after sign-in and for `/`. */
export function homeFor(can: (needs: readonly Permission[]) => boolean): string {
  const first = agentSections([])
    .flatMap((s) => s.items)
    .find((i) => !i.planned && can(i.needs));
  return first?.to ?? "/login";
}

export function isActivePath(pathname: string, to: string): boolean {
  return pathname === to || pathname.startsWith(`${to}/`);
}

/**
 * The entry is the page itself, a page below it, or one of its aliases; an entry with `within` is active under that
 * path instead, and one with `except` is not active under the paths that belong to another entry.
 */
export function isItemActive(pathname: string, item: NavItem): boolean {
  if (item.within) return isActivePath(pathname, item.within);
  return (
    [item.to, ...(item.aliases ?? [])].some((to) => isActivePath(pathname, to)) &&
    !item.except?.some((path) => isActivePath(pathname, path))
  );
}

/** The most specific item whose path contains `pathname`: gives the page its title in the top bar. */
export function currentNavItem(
  sections: readonly NavSection[],
  pathname: string,
): NavItem | undefined {
  return sections
    .flatMap((s) => s.items)
    .filter((i) => isItemActive(pathname, i))
    .toSorted((a, b) => b.to.length - a.to.length)[0];
}
