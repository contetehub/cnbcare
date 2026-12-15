// ported from: web/src/app.tsx (route tree and DashboardShell)
import { createFileRoute, Outlet } from "@tanstack/react-router";

import { AppShell } from "@/components/admin/layout/app-shell";
import { ToastProvider } from "@/components/ops/toast";

/** Shared layout for the signed-in account, agent, plugin and connector pages. */
export const Route = createFileRoute("/_admin")({
  component: () => (
    <ToastProvider>
      <AppShell>
        <Outlet />
      </AppShell>
    </ToastProvider>
  ),
});
