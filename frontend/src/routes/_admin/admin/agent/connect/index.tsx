import { createFileRoute } from "@tanstack/react-router";
import { ConnectPage } from "@/components/agent/pages/connect-page";

export const Route = createFileRoute("/_admin/admin/agent/connect/")({ component: ConnectPage });
