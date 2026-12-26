import { createFileRoute, Outlet } from "@tanstack/react-router";

import { HubLayout } from "@/components/pemahub/hub-shell";

export const Route = createFileRoute("/_admin/hub")({
  component: () => (
    <HubLayout>
      <Outlet />
    </HubLayout>
  ),
});
