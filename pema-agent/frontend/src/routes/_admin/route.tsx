// ported from: web/src/app.tsx (route tree and DashboardShell)
import { createFileRoute, Outlet } from "@tanstack/react-router";

import { AppShell } from "@/components/admin/layout/app-shell";
import { ToastProvider } from "@/components/ops/toast";

/**
 * Everything behind sign-in. Route tree (the original react-router tree, plus the clinic screens):
 *   /today /patients /patients/$id                                      clinic operations
 *   /admin/auth                                                         the signed-in account
 */
export const Route = createFileRoute("/_admin")({
  component: () => (
    <ToastProvider>
      <AppShell>
        <Outlet />
      </AppShell>
    </ToastProvider>
  ),
});
