import { createFileRoute } from "@tanstack/react-router";

import { HubInboxView } from "@/components/pemahub/hub-inbox-view";

export const Route = createFileRoute("/_admin/hub/inbox/")({ component: HubInboxView });
