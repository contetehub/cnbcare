// The pages of the agent: the navigation and the plugins' provider live in the signed-in frame (`AppShell`).
import { createFileRoute, Outlet } from "@tanstack/react-router";

export const Route = createFileRoute("/_admin/admin/agent")({
  component: Outlet,
});
