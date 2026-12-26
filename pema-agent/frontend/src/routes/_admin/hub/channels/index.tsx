import { createFileRoute } from "@tanstack/react-router";

import { HubChannelsView } from "@/components/pemahub/hub-channels-view";

export const Route = createFileRoute("/_admin/hub/channels/")({ component: HubChannelsView });
