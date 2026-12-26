// Khu vực quản trị Zalo Agent (`/admin/agent/*`): chỉ tải plugin SDK trong phân hệ này và vẽ thanh tab ngang
// kèm liên kết quay lại giao diện CRM, giữ nguyên sidebar CRM 100%.
import { createFileRoute, Outlet } from "@tanstack/react-router";
import { useMemo } from "react";

import {
  AgentPluginsProvider,
  pluginPageHref,
  useAgentPlugins,
} from "@/components/agent/agent-plugins";
import { SubNav, type SubNavItem } from "@/components/agent/sub-nav";
import { pluginHref, PLUGINS_HREF } from "@/lib/agent/plugins";
import { Link } from "@/lib/link";

const BEFORE_PLUGINS: readonly SubNavItem[] = [
  { href: "/admin/agent/overview", label: "Tổng quan" },
  { href: "/admin/agent/chat", label: "Chat thử" },
  { href: "/admin/agent/sessions", label: "Phiên chat" },
  { href: "/admin/agent/traces", label: "Trace" },
  { href: "/admin/agent/cases", label: "Ca" },
  { href: "/admin/agent/tokens", label: "Token" },
];

const AFTER_PLUGINS: readonly SubNavItem[] = [
  { href: "/admin/agent/connect", label: "Kết nối nhanh" },
  { href: "/admin/agent/send-log", label: "Sổ gửi tin" },
  { href: "/admin/agent/model", label: "Model" },
  { href: "/admin/agent/settings", label: "Cài đặt" },
  { href: "/admin/agent/tools", label: "Công cụ" },
];

function AgentChrome() {
  const { registered } = useAgentPlugins();

  const items = useMemo<SubNavItem[]>(() => {
    const pluginTabs = [...registered].flatMap(([plugin, contribution]) =>
      contribution.section
        ? [
            {
              href: pluginPageHref(plugin, contribution.section.page),
              label: contribution.section.title,
              within: pluginHref(plugin),
            },
          ]
        : [],
    );

    return [
      ...BEFORE_PLUGINS,
      ...pluginTabs,
      ...AFTER_PLUGINS,
      {
        href: PLUGINS_HREF,
        label: "Plugins",
        except: pluginTabs.map((tab) => tab.within),
      },
    ];
  }, [registered]);

  return (
    <div>
      <div className="mb-2">
        <Link
          href="/today"
          className="inline-flex min-h-9 items-center text-small font-medium text-link hover:underline"
        >
          ← Về giao diện CRM
        </Link>
      </div>
      <SubNav label="Điều hướng Zalo Agent" items={items} />
      <Outlet />
    </div>
  );
}

function AgentLayout() {
  return (
    <AgentPluginsProvider>
      <AgentChrome />
    </AgentPluginsProvider>
  );
}

export const Route = createFileRoute("/_admin/admin/agent")({
  component: AgentLayout,
});
