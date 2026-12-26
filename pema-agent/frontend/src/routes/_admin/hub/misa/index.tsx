import { createFileRoute } from "@tanstack/react-router";

import { HubMisaView } from "@/components/pemahub/hub-misa-view";

export const Route = createFileRoute("/_admin/hub/misa/")({ component: HubMisaView });
