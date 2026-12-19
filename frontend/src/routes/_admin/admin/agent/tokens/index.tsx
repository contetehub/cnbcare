import { createFileRoute } from "@tanstack/react-router";
import { TokensPage } from "@/components/agent/pages/tokens-page";

export const Route = createFileRoute("/_admin/admin/agent/tokens/")({ component: TokensPage });
