import { createFileRoute } from "@tanstack/react-router";
import { ChatPage } from "@/components/agent/pages/chat-page";

export const Route = createFileRoute("/_admin/admin/agent/chat/")({ component: ChatPage });
