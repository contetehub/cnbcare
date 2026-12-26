import { createFileRoute } from "@tanstack/react-router";
import { SendLogPage } from "@/components/agent/pages/send-log-page";

export const Route = createFileRoute("/_admin/admin/agent/send-log/")({ component: SendLogPage });
