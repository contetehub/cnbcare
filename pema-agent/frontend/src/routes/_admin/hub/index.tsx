import { createFileRoute, redirect } from "@tanstack/react-router";

export const Route = createFileRoute("/_admin/hub/")({
  beforeLoad: () => {
    throw redirect({ to: "/hub/inbox" });
  },
});
